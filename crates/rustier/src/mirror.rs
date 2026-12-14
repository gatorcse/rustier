use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use rustier_core::maven::{XmlNode, parse_xml};
use rustier_core::{ArtifactSourceRef, Authentication, Repository};
use url::Url;

use crate::error::MirrorError;

/// Minimal Maven `settings.xml` model for mirror/server parsing (`coursier.maven.MavenSettings`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MavenSettings {
    pub mirrors: Vec<MavenSettingsMirrorEntry>,
    pub servers: Vec<MavenSettingsServer>,
}

/// `<mirror>` entry parsed from a Maven `settings.xml` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MavenSettingsMirrorEntry {
    pub id: String,
    pub url: String,
    pub mirror_of: String,
    pub mirror_of_layouts: String,
    pub blocked: bool,
}

/// `<server>` entry parsed from a Maven `settings.xml` file.
#[derive(Clone, PartialEq, Eq)]
pub struct MavenSettingsServer {
    pub id: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl fmt::Debug for MavenSettingsServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MavenSettingsServer")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl MavenSettings {
    #[must_use]
    pub fn server(&self, id: &str) -> Option<&MavenSettingsServer> {
        self.servers.iter().find(|s| s.id == id)
    }

    pub fn parse(content: &str) -> Result<Self, MirrorError> {
        let root = parse_xml(content).map_err(|e| MirrorError::InvalidMavenSettings {
            reason: e.to_string(),
        })?;
        if root.label() != "settings" {
            return Err(MirrorError::InvalidMavenSettings {
                reason: format!(
                    "expected a settings element at the root, got '{}'",
                    root.label()
                ),
            });
        }

        let mut mirrors = Vec::new();
        for node in section_elements(&root, "mirrors", "mirror") {
            let id_opt = text_opt(node, "id");
            let descr = id_opt
                .as_deref()
                .map_or_else(|| "mirror".to_owned(), |id| format!("mirror '{id}'"));
            let blocked = text_opt(node, "blocked").is_some_and(|v| v.eq_ignore_ascii_case("true"));
            let url = text_opt(node, "url").ok_or_else(|| MirrorError::InvalidMavenSettings {
                reason: format!("no url found in {descr}"),
            })?;
            let mirror_of =
                text_opt(node, "mirrorOf").ok_or_else(|| MirrorError::InvalidMavenSettings {
                    reason: format!("no mirrorOf found in {descr}"),
                })?;
            mirrors.push(MavenSettingsMirrorEntry {
                id: id_opt.unwrap_or_default(),
                url,
                mirror_of,
                mirror_of_layouts: text_opt(node, "mirrorOfLayouts").unwrap_or_default(),
                blocked,
            });
        }

        let mut servers = Vec::new();
        for node in section_elements(&root, "servers", "server") {
            let id = text_opt(node, "id").ok_or_else(|| MirrorError::InvalidMavenSettings {
                reason: "no id found in server".to_owned(),
            })?;
            servers.push(MavenSettingsServer {
                id,
                username: text_opt(node, "username"),
                password: text_opt(node, "password"),
            });
        }

        Ok(Self { mirrors, servers })
    }
}

impl FromStr for MavenSettings {
    type Err = MirrorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

fn elements<'a>(node: &'a XmlNode, label: &str) -> Vec<&'a XmlNode> {
    node.children()
        .iter()
        .filter(|child| child.is_element() && child.label() == label)
        .collect()
}

fn section_elements<'a>(node: &'a XmlNode, section: &str, label: &str) -> Vec<&'a XmlNode> {
    elements(node, section)
        .into_iter()
        .flat_map(|s| elements(s, label))
        .collect()
}

fn text_opt(node: &XmlNode, label: &str) -> Option<String> {
    elements(node, label)
        .into_iter()
        .next()
        .map(|n| n.text_content().trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Rewrites Maven repository roots listed in `from` to `to`.
///
/// If `from` contains `"*"`, all Maven repositories match.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MavenMirror {
    pub from: Vec<String>,
    pub to: String,
}

impl MavenMirror {
    #[must_use]
    pub fn new<I, S>(to: impl Into<String>, from: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let from_vec: Vec<String> = from.into_iter().map(Into::into).collect();
        let from0 = if from_vec.iter().any(|s| s == "*") {
            vec!["*".to_owned()]
        } else {
            from_vec
                .into_iter()
                .map(|s| s.trim_end_matches('/').to_owned())
                .collect()
        };
        Self {
            from: from0,
            to: to.into().trim_end_matches('/').to_owned(),
        }
    }

    #[must_use]
    pub fn matches(&self, repo: &dyn Repository) -> Option<Arc<dyn Repository>> {
        let maven = repo.as_maven()?;
        let url = maven.root_url();
        let matches = self.from.iter().any(|f| f == "*") || self.from.iter().any(|f| f == url);
        if matches {
            Some(Arc::new(
                maven.clone().with_root(&self.to).with_authentication(None),
            ))
        } else {
            None
        }
    }
}

/// Rewrites any Maven repository tree rooted under a prefix in `from` to `to`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TreeMirror {
    pub from: Vec<String>,
    pub to: String,
}

impl TreeMirror {
    #[must_use]
    pub fn new<I, S>(to: impl Into<String>, from: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            from: from
                .into_iter()
                .map(|s| s.into().trim_end_matches('/').to_owned())
                .collect(),
            to: to.into().trim_end_matches('/').to_owned(),
        }
    }

    #[must_use]
    pub fn matches(&self, repo: &dyn Repository) -> Option<Arc<dyn Repository>> {
        let maven = repo.as_maven()?;
        let url = maven.root_url();
        let matched = self
            .from
            .iter()
            .find(|f| url == f.as_str() || url.starts_with(&format!("{f}/")))?;
        let suffix = url.strip_prefix(matched.as_str()).unwrap_or("");
        let new_root = format!("{}{}", self.to, suffix);
        Some(Arc::new(
            maven.clone().with_root(new_root).with_authentication(None),
        ))
    }
}

/// Mirror declared in a Maven `settings.xml` file (`coursier.params.MavenSettingsMirror`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MavenSettingsMirror {
    pub mirror_of: String,
    pub to: String,
    pub authentication: Option<Authentication>,
}

impl MavenSettingsMirror {
    const WELL_KNOWN_CENTRAL: [&'static str; 4] = [
        "https://repo1.maven.org/maven2",
        "http://repo1.maven.org/maven2",
        "https://repo.maven.apache.org/maven2",
        "http://repo.maven.apache.org/maven2",
    ];

    #[must_use]
    pub fn new(
        mirror_of: impl Into<String>,
        to: impl Into<String>,
        authentication: Option<Authentication>,
    ) -> Self {
        Self {
            mirror_of: mirror_of.into(),
            to: to.into().trim_end_matches('/').to_owned(),
            authentication,
        }
    }

    #[must_use]
    pub fn from_settings(settings: &MavenSettings) -> Vec<Self> {
        settings
            .mirrors
            .iter()
            .filter(|m| !m.blocked && Self::matches_default_layout(&m.mirror_of_layouts))
            .map(|m| {
                let auth = settings
                    .server(&m.id)
                    .and_then(|s| match (&s.username, &s.password) {
                        (Some(user), Some(pass)) => {
                            Some(Authentication::from_user_pass(user.clone(), pass.clone()))
                        }
                        _ => None,
                    });
                Self::new(m.mirror_of.clone(), m.url.clone(), auth)
            })
            .collect()
    }

    #[must_use]
    pub fn matches(&self, repo: &dyn Repository) -> Option<Arc<dyn Repository>> {
        let maven = repo.as_maven()?;
        let root = maven.root_url();
        if self.matches_root(root) {
            Some(Arc::new(
                maven
                    .clone()
                    .with_root(&self.to)
                    .with_authentication(self.authentication.clone()),
            ))
        } else {
            None
        }
    }

    fn matches_root(&self, root: &str) -> bool {
        let mirror_of_norm = Self::normalize(&self.mirror_of);
        let patterns = Self::split(&self.mirror_of);
        let ids = Self::identifiers(root);
        Self::matches_pattern(&mirror_of_norm, &patterns, &ids, |pat| match pat {
            "external:*" => Self::is_external(root),
            "external:http:*" => Self::is_external_http(root),
            _ => false,
        })
    }

    fn normalize(pattern: &str) -> String {
        let trimmed = pattern.trim();
        if let Some(rest) = trimmed.strip_prefix('!')
            && !rest.is_empty()
        {
            format!("!{}", rest.trim_end_matches('/'))
        } else {
            trimmed.trim_end_matches('/').to_owned()
        }
    }

    fn split(input: &str) -> Vec<String> {
        input
            .split(',')
            .map(Self::normalize)
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn identifiers(root: &str) -> HashSet<String> {
        let root0 = root.trim_end_matches('/');
        let mut set = HashSet::new();
        set.insert(root0.to_owned());
        if Self::WELL_KNOWN_CENTRAL.contains(&root0) {
            set.insert("central".to_owned());
        }
        set
    }

    fn matches_pattern<F>(
        input: &str,
        patterns: &[String],
        ids: &HashSet<String>,
        matches_wildcard: F,
    ) -> bool
    where
        F: Fn(&str) -> bool,
    {
        if input == "*" || ids.contains(input) {
            return true;
        }
        let mut result = false;
        for pattern in patterns {
            if let Some(neg) = pattern.strip_prefix('!')
                && !neg.is_empty()
            {
                if ids.contains(neg) {
                    return false;
                }
            } else if ids.contains(pattern.as_str()) {
                return true;
            } else if pattern == "*" || matches_wildcard(pattern) {
                result = true;
            }
        }
        result
    }

    fn is_local(host: &str) -> bool {
        host == "localhost" || host == "127.0.0.1"
    }

    fn is_external(url: &str) -> bool {
        Url::parse(url).ok().is_some_and(|u| {
            let host = u.host_str().unwrap_or("");
            u.scheme() != "file" && !Self::is_local(host)
        })
    }

    fn is_external_http(url: &str) -> bool {
        Url::parse(url).ok().is_some_and(|u| {
            let scheme = u.scheme();
            let host = u.host_str().unwrap_or("");
            (scheme == "http" || scheme == "dav" || scheme == "dav+http") && !Self::is_local(host)
        })
    }

    fn matches_default_layout(mirror_of_layouts: &str) -> bool {
        let input = Self::normalize(mirror_of_layouts);
        if input.is_empty() {
            return true;
        }
        let mut ids = HashSet::new();
        ids.insert("default".to_owned());
        let patterns = Self::split(&input);
        Self::matches_pattern(&input, &patterns, &ids, |_| false)
    }
}

/// Repository mirror rule (`coursier.params.Mirror`).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Mirror {
    Maven(MavenMirror),
    Tree(TreeMirror),
    MavenSettings(MavenSettingsMirror),
}

impl Mirror {
    /// Returns a rewritten repository if this mirror applies to `repo`.
    #[must_use]
    pub fn matches(&self, repo: &dyn Repository) -> Option<Arc<dyn Repository>> {
        match self {
            Self::Maven(m) => m.matches(repo),
            Self::Tree(m) => m.matches(repo),
            Self::MavenSettings(m) => m.matches(repo),
        }
    }

    /// Applies the first matching mirror to each repository, then keeps the first
    /// occurrence of each [`ArtifactSourceRef`] identity in input order.
    #[must_use]
    pub fn replace(
        repositories: &[Arc<dyn Repository>],
        mirrors: &[Self],
    ) -> Vec<Arc<dyn Repository>> {
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(repositories.len());
        for repo in repositories {
            let replaced = mirrors
                .iter()
                .find_map(|m| m.matches(&**repo))
                .unwrap_or_else(|| Arc::clone(repo));
            if seen.insert(ArtifactSourceRef(replaced.clone())) {
                out.push(replaced);
            }
        }
        out
    }

    /// Parses a mirror specification (`"[tree:|maven:]dest=source1;source2;..."`).
    pub fn parse(input: &str) -> Result<Self, MirrorError> {
        if let Some(rest) = input.strip_prefix("tree:") {
            let (dest, froms) = parse_mirror_string(input, rest)?;
            Ok(Self::Tree(TreeMirror::new(dest, froms)))
        } else if let Some(rest) = input.strip_prefix("maven:") {
            let (dest, froms) = parse_mirror_string(input, rest)?;
            Ok(Self::Maven(MavenMirror::new(dest, froms)))
        } else {
            let (dest, froms) = parse_mirror_string(input, input)?;
            Ok(Self::Maven(MavenMirror::new(dest, froms)))
        }
    }
}

impl FromStr for Mirror {
    type Err = MirrorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

fn parse_mirror_string(
    full_input: &str,
    input: &str,
) -> Result<(String, Vec<String>), MirrorError> {
    let Some((dest, froms)) = input.split_once('=') else {
        return Err(MirrorError::InvalidMirrorSpec {
            input: full_input.to_owned(),
            reason: "expected 'dest=source1;source2;...'".to_owned(),
        });
    };
    let sources: Vec<String> = froms
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    Ok((dest.trim().to_owned(), sources))
}

/// Mirror configuration file in Java `.properties` format (`coursier.params.MirrorConfFile`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MirrorConfFile {
    pub path: PathBuf,
    pub optional: bool,
}

impl MirrorConfFile {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, optional: bool) -> Self {
        Self {
            path: path.into(),
            optional,
        }
    }

    /// Reads and parses mirrors from [`Self::path`].
    pub fn mirrors(&self) -> Result<Vec<Mirror>, MirrorError> {
        if self.path.is_file() {
            let content = fs::read_to_string(&self.path).map_err(|e| MirrorError::Io {
                path: self.path.clone(),
                source: Arc::new(e),
            })?;
            parse_mirror_properties(&content).map_err(|err| match err {
                MirrorError::InvalidProperties { reason, .. } => MirrorError::InvalidProperties {
                    path: Some(self.path.clone()),
                    reason,
                },
                other => other,
            })
        } else if self.optional {
            Ok(Vec::new())
        } else {
            Err(MirrorError::Io {
                path: self.path.clone(),
                source: Arc::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "mirror file not found",
                )),
            })
        }
    }
}

/// Parses a Coursier `mirror.properties` file.
pub fn parse_mirror_properties(content: &str) -> Result<Vec<Mirror>, MirrorError> {
    let props = parse_java_properties(content);
    let mut prefixes: Vec<String> = props
        .keys()
        .filter_map(|k| k.strip_suffix(".to").map(ToOwned::to_owned))
        .collect();
    prefixes.sort();

    let mut mirrors = Vec::with_capacity(prefixes.len());
    for prefix in prefixes {
        let to_key = format!("{prefix}.to");
        let from_key = format!("{prefix}.from");
        let type_key = format!("{prefix}.type");

        let raw_from = props
            .get(&from_key)
            .ok_or_else(|| MirrorError::InvalidProperties {
                path: None,
                reason: format!("property {from_key} not found"),
            })?;
        let froms: Vec<String> = raw_from
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_owned())
            .collect();
        let to = props
            .get(&to_key)
            .expect("prefix came from .to key")
            .trim_end_matches('/')
            .to_owned();
        let mirror_type = props.get(&type_key).map_or("tree", String::as_str);

        match mirror_type {
            "maven" => mirrors.push(Mirror::Maven(MavenMirror::new(to, froms))),
            "tree" => mirrors.push(Mirror::Tree(TreeMirror::new(to, froms))),
            _ => {
                return Err(MirrorError::InvalidProperties {
                    path: None,
                    reason: format!("invalid value for property {type_key}"),
                });
            }
        }
    }

    Ok(mirrors)
}

fn parse_java_properties(content: &str) -> BTreeMap<String, String> {
    let mut logical_lines = Vec::new();
    let mut current = String::new();
    let mut continuing = false;

    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let effective = if continuing {
            line.trim_start_matches([' ', '\t', '\x0C'])
        } else {
            let trimmed = line.trim_start_matches([' ', '\t', '\x0C']);
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                continue;
            }
            trimmed
        };

        let trailing_backslashes = effective.chars().rev().take_while(|&c| c == '\\').count();
        if trailing_backslashes % 2 == 1 {
            current.push_str(&effective[..effective.len() - 1]);
            continuing = true;
        } else {
            current.push_str(effective);
            logical_lines.push(std::mem::take(&mut current));
            continuing = false;
        }
    }
    if continuing && !current.is_empty() {
        logical_lines.push(current);
    }

    let mut map = BTreeMap::new();
    for line in logical_lines {
        let chars = line.char_indices();
        let mut key = String::new();
        let mut sep_idx = None;
        let mut escaped = false;

        for (idx, ch) in chars {
            if escaped {
                key.push(unescape_prop_char(ch));
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '=' || ch == ':' || ch == ' ' || ch == '\t' || ch == '\x0C' {
                sep_idx = Some(idx);
                break;
            }
            key.push(ch);
        }

        let val_raw = match sep_idx {
            Some(idx) => {
                let mut rest = line[idx..].trim_start_matches([' ', '\t', '\x0C']);
                if let Some(after) = rest.strip_prefix(['=', ':']) {
                    rest = after.trim_start_matches([' ', '\t', '\x0C']);
                }
                rest
            }
            None => "",
        };

        let val = unescape_prop_value(val_raw);
        if !key.is_empty() {
            map.insert(key, val);
        }
    }
    map
}

fn unescape_prop_char(ch: char) -> char {
    match ch {
        't' => '\t',
        'n' => '\n',
        'r' => '\r',
        'f' => '\x0C',
        other => other,
    }
}

fn unescape_prop_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(unescape_prop_char(next));
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::MavenSettingsServer;

    #[test]
    fn maven_settings_server_debug_redacts_password() {
        let srv = MavenSettingsServer {
            id: "corp".to_owned(),
            username: Some("deploy".to_owned()),
            password: Some("secret-token-123".to_owned()),
        };
        let rendered = format!("{srv:?}");
        assert!(!rendered.contains("secret-token-123"));
        assert!(rendered.contains("deploy"));
        assert!(rendered.contains("<redacted>"));
    }
}
