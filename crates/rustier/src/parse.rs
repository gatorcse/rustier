use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use rustier_core::{
    Authentication, Configuration, Dependency, MavenRepository, Module, ModuleName, Organization,
    Repository,
};
use rustier_versions::{
    ConstraintReconciliation, ModuleMatcher, ModuleMatchers, VersionConstraint,
};
use url::Url;

pub use rustier_core::parse::{JavaOrScalaDependency, JavaOrScalaModule, scala_binary_version};

/// Parses a module coordinate (`org:name`, `org::name`, or `org:::name`, optionally
/// with `;k=v` attributes).
pub fn parse_java_or_scala_module(s: &str) -> Result<JavaOrScalaModule, ParseError> {
    Ok(rustier_core::parse::parse_java_or_scala_module(s)?)
}

/// Parses a module coordinate and resolves any Scala cross-version suffix against
/// `default_scala_version`.
pub fn parse_module(s: &str, default_scala_version: &str) -> Result<Module, ParseError> {
    Ok(rustier_core::parse::parse_module(s, default_scala_version)?)
}

/// Parses `org:name:version` or `org::name:version` into `(Module, VersionConstraint)`.
pub fn parse_module_version(
    input: &str,
    default_scala_version: &str,
) -> Result<(Module, VersionConstraint), ParseError> {
    Ok(rustier_core::parse::parse_module_version(
        input,
        default_scala_version,
    )?)
}

/// Parses a dependency coordinate and its comma-separated parameters without resolving
/// Scala cross-version suffixes.
pub fn parse_java_or_scala_dependency_params(
    input: &str,
    default_configuration: Configuration,
) -> Result<(JavaOrScalaDependency, BTreeMap<String, String>), ParseError> {
    Ok(rustier_core::parse::parse_java_or_scala_dependency_params(
        input,
        default_configuration,
    )?)
}

/// Parses a dependency coordinate and its comma-separated parameters, resolving Scala
/// cross-version suffixes against `default_scala_version`.
pub fn parse_dependency_params(
    input: &str,
    default_scala_version: &str,
    default_configuration: Configuration,
) -> Result<(Dependency, BTreeMap<String, String>), ParseError> {
    Ok(rustier_core::parse::parse_dependency_params(
        input,
        default_scala_version,
        default_configuration,
    )?)
}

/// Parses a dependency coordinate (rejecting trailing extra parameters such as `url=...`).
pub fn parse_dependency(
    input: &str,
    default_scala_version: &str,
) -> Result<Dependency, ParseError> {
    Ok(rustier_core::parse::parse_dependency(
        input,
        default_scala_version,
    )?)
}

/// Parses a dependency coordinate with an explicit `default_configuration` (rejecting
/// trailing extra parameters such as `url=...`).
pub fn parse_dependency_with_config(
    input: &str,
    default_scala_version: &str,
    default_configuration: Configuration,
) -> Result<Dependency, ParseError> {
    Ok(rustier_core::parse::parse_dependency_with_config(
        input,
        default_scala_version,
        default_configuration,
    )?)
}

use crate::error::ParseError;
use crate::repositories::{LocalRepositories, Repositories};
use crate::rule::{
    AlwaysFail, DontBumpRootDependencies, Rule, RuleResolution, SameVersion, Strict,
};

fn is_windows_drive_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Parses a repository shorthand or URL into a [`MavenRepository`]
/// (`coursier.parse.RepositoryParser.repository`).
pub fn parse_repository(input: &str) -> Result<MavenRepository, ParseError> {
    if input == "m2Local" || input == "m2local" {
        return Ok(LocalRepositories::maven2_local());
    }
    if input == "ivy2local"
        || input == "ivy2Local"
        || input == "ivy2cache"
        || input == "ivy2Cache"
        || input.starts_with("ivy:")
        || input.starts_with("bintray-ivy:")
        || input.starts_with("typesafe:ivy-")
        || input.starts_with("sbt-plugin:")
    {
        return Err(ParseError::UnsupportedRepository {
            input: input.to_owned(),
        });
    }

    let mut repo = if input == "central" {
        Repositories::central()
    } else if let Some(rest) = input.strip_prefix("central:") {
        Repositories::central_repository(rest)
    } else if let Some(rest) = input.strip_prefix("sonatype:") {
        Repositories::sonatype(rest)
    } else if let Some(rest) = input.strip_prefix("sonatype-s01:") {
        Repositories::sonatype_s01(rest)
    } else if let Some(rest) = input.strip_prefix("bintray:") {
        let id = if rest.contains('/') {
            rest.to_owned()
        } else {
            format!("{rest}/maven")
        };
        Repositories::bintray(&id)
    } else if let Some(rest) = input.strip_prefix("typesafe:") {
        Repositories::typesafe(rest)
    } else if let Some(rest) = input.strip_prefix("sbt-maven:") {
        Repositories::sbt_maven(rest)
    } else if input == "scala-integration" || input == "scala-nightlies" {
        Repositories::scala_integration()
    } else if input == "jitpack" {
        Repositories::jitpack()
    } else if input == "clojars" {
        Repositories::clojars()
    } else if input == "jcenter" {
        Repositories::jcenter()
    } else if input == "google" {
        Repositories::google()
    } else if input == "gcs" {
        Repositories::central_gcs()
    } else if input == "gcs-eu" {
        Repositories::central_gcs_eu()
    } else if input == "gcs-asia" {
        Repositories::central_gcs_asia()
    } else if let Some(rest) = input.strip_prefix("apache:") {
        Repositories::apache(rest)
    } else {
        MavenRepository::new(input)
    };

    let raw_url = repo.root_url().to_owned();
    let invalid_repo = |reason: String| ParseError::InvalidRepository {
        input: input.to_owned(),
        reason,
    };
    let parsed_url = match Url::parse(&raw_url) {
        Ok(u) if !is_windows_drive_path(&raw_url) => u,
        other => {
            let msg = match other {
                Err(err) => format!("error parsing URL {raw_url} ({err})"),
                Ok(_) => format!("error parsing URL {raw_url} (local Windows path)"),
            };
            if raw_url.contains(std::path::MAIN_SEPARATOR) || raw_url.contains('/') {
                let p = Path::new(&raw_url);
                if p.exists() && !p.is_dir() {
                    return Err(invalid_repo(format!(
                        "{msg}, and {raw_url} not a directory"
                    )));
                }
                let abs = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    std::env::current_dir()
                        .map_err(|_| invalid_repo(msg.clone()))?
                        .join(p)
                };
                let file_url = Url::from_directory_path(&abs).map_err(|()| invalid_repo(msg))?;
                repo = repo.with_root(file_url.as_str());
                file_url
            } else {
                return Err(invalid_repo(msg));
            }
        }
    };

    let user = parsed_url.username();
    let pass = parsed_url.password();
    if user.is_empty() && pass.is_none() {
        Ok(repo)
    } else {
        let mut auth = match pass {
            Some(p) => Authentication::from_user_pass(user.to_owned(), p.to_owned()),
            None => Authentication::from_user(user.to_owned()),
        };
        auth.https_only = parsed_url.scheme() != "http";

        let mut clean = parsed_url;
        let _ = clean.set_username("");
        let _ = clean.set_password(None);
        Ok(repo
            .with_root(clean.as_str())
            .with_authentication(Some(auth)))
    }
}

/// Parses a sequence of repository specifications (`coursier.parse.RepositoryParser.repositories`).
///
/// When `default_repositories` is `Some(...)`, `"default"` expands to those repositories.
pub fn parse_repositories(
    inputs: &[&str],
    default_repositories: Option<&[Arc<dyn Repository>]>,
) -> Result<Vec<Arc<dyn Repository>>, ParseError> {
    let mut repos: Vec<Arc<dyn Repository>> = Vec::new();
    let mut errors: Vec<ParseError> = Vec::new();

    for input in inputs {
        if *input == "default"
            && let Some(defaults) = default_repositories
        {
            repos.extend(defaults.iter().cloned());
            continue;
        }
        match parse_repository(input) {
            Ok(repo) => repos.push(Arc::new(repo)),
            Err(err) => errors.push(err),
        }
    }

    if errors.is_empty() {
        Ok(repos)
    } else {
        Err(ParseError::from_errors(errors))
    }
}

/// Parses reconciliation entries (`org:name:strategy`, `coursier.parse.ReconciliationParser`).
pub fn parse_reconciliation(
    inputs: &[&str],
    default_scala_version: &str,
) -> Result<Vec<(ModuleMatchers, ConstraintReconciliation)>, ParseError> {
    let mut out = Vec::new();
    let mut errors = Vec::new();

    for input in inputs {
        match parse_module_version(input, default_scala_version) {
            Err(err) => errors.push(ParseError::InvalidReconciliation {
                input: (*input).to_owned(),
                reason: err.to_string(),
            }),
            Ok((module, ver)) => {
                let matchers = if module.organization.as_str() == "*"
                    && module.name.as_str() == "*"
                    && module.attributes.is_empty()
                {
                    ModuleMatchers::all()
                } else {
                    ModuleMatchers::only_with_attributes(
                        module.organization.0,
                        module.name.0,
                        module.attributes,
                    )
                };
                match ConstraintReconciliation::parse(ver.as_str()) {
                    Some(rec) => out.push((matchers, rec)),
                    None => errors.push(ParseError::InvalidReconciliation {
                        input: (*input).to_owned(),
                        reason: format!("unknown reconciliation '{}'", ver.as_str()),
                    }),
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(out)
    } else {
        Err(ParseError::from_errors(errors))
    }
}

/// Parses a single rule string (`coursier.parse.RuleParser.rule`).
pub fn parse_rule(
    input: &str,
    default_resolution: RuleResolution,
) -> Result<(Rule, RuleResolution), ParseError> {
    let mut parser = RuleScanner::new(input);
    let rule = parser.parse_rule(default_resolution)?;
    if !parser.is_eof() {
        return Err(parser.err(format!(
            "unexpected characters at end of rule: '{}'",
            parser.rest()
        )));
    }
    Ok(rule)
}

/// Parses a comma-separated list of rule strings (`coursier.parse.RuleParser.rules`).
pub fn parse_rules(
    input: &str,
    default_resolution: RuleResolution,
) -> Result<Vec<(Rule, RuleResolution)>, ParseError> {
    let mut parser = RuleScanner::new(input);
    let mut rules = vec![parser.parse_rule(default_resolution)?];
    while parser.eat_char(',') {
        parser.skip_spaces();
        rules.push(parser.parse_rule(default_resolution)?);
    }
    if !parser.is_eof() {
        return Err(parser.err(format!(
            "unexpected characters at end of rules: '{}'",
            parser.rest()
        )));
    }
    Ok(rules)
}

struct RuleScanner<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> RuleScanner<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn err(&self, reason: String) -> ParseError {
        ParseError::InvalidRule {
            input: self.src.to_owned(),
            reason,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn skip_spaces(&mut self) {
        while self.rest().starts_with(' ') {
            self.pos += 1;
        }
    }

    fn eat_str(&mut self, pat: &str) -> bool {
        if self.rest().starts_with(pat) {
            self.pos += pat.len();
            true
        } else {
            false
        }
    }

    fn eat_char(&mut self, ch: char) -> bool {
        if self.rest().starts_with(ch) {
            self.pos += ch.len_utf8();
            true
        } else {
            false
        }
    }

    fn is_ident_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '*')
    }

    fn parse_identifier(&mut self) -> Result<&'a str, ParseError> {
        let start = self.pos;
        for (off, ch) in self.rest().char_indices() {
            if !Self::is_ident_char(ch) {
                if off == 0 {
                    return Err(self.err(format!("expected identifier at '{}'", self.rest())));
                }
                self.pos += off;
                return Ok(&self.src[start..self.pos]);
            }
        }
        if start == self.src.len() {
            return Err(self.err("unexpected end of input while reading identifier".to_owned()));
        }
        self.pos = self.src.len();
        Ok(&self.src[start..self.pos])
    }

    fn parse_module(&mut self) -> Result<Module, ParseError> {
        let org = self.parse_identifier()?;
        if !self.eat_char(':') {
            return Err(self.err(format!("expected ':' after '{org}' at '{}'", self.rest())));
        }
        let name = self.parse_identifier()?;
        Module::try_new(
            Organization::new(org),
            ModuleName::new(name),
            Default::default(),
        )
        .map_err(|reason| self.err(reason.to_string()))
    }

    fn parse_module_or_excluded(&mut self) -> Result<(bool, Module), ParseError> {
        let negated = self.eat_char('!');
        let m = self.parse_module()?;
        Ok((negated, m))
    }

    fn parse_matcher_list(&mut self) -> Result<BTreeSet<ModuleMatcher>, ParseError> {
        if !self.eat_char('[') {
            return Err(self.err(format!("expected '[' at '{}'", self.rest())));
        }
        self.skip_spaces();
        let mut set = BTreeSet::new();
        if !self.rest().starts_with(']') {
            let first = self.parse_module()?;
            set.insert(ModuleMatcher::new(first.organization.0, first.name.0));
            loop {
                let save = self.pos;
                self.skip_spaces();
                if self.eat_char(',') {
                    self.skip_spaces();
                    let next = self.parse_module()?;
                    set.insert(ModuleMatcher::new(next.organization.0, next.name.0));
                } else {
                    self.pos = save;
                    break;
                }
            }
        }
        self.skip_spaces();
        if !self.eat_char(']') {
            return Err(self.err(format!("expected ']' at '{}'", self.rest())));
        }
        Ok(set)
    }

    fn parse_resolution_prefix(&mut self, default_resolution: RuleResolution) -> RuleResolution {
        let save = self.pos;
        if self.eat_str("resolve:") {
            RuleResolution::TryResolve
        } else if self.eat_str("warn:") {
            RuleResolution::Warn
        } else if self.eat_str("fail:") {
            RuleResolution::Fail
        } else {
            self.pos = save;
            default_resolution
        }
    }

    fn parse_rule(
        &mut self,
        default_resolution: RuleResolution,
    ) -> Result<(Rule, RuleResolution), ParseError> {
        let resolution = self.parse_resolution_prefix(default_resolution);
        let rule = if self.eat_str("AlwaysFail") {
            Rule::AlwaysFail(AlwaysFail::default())
        } else if self.eat_str("SameVersion(") {
            let mut matchers = BTreeSet::new();
            let first = self.parse_module()?;
            matchers.insert(ModuleMatcher::new(first.organization.0, first.name.0));
            while self.eat_char(',') {
                self.skip_spaces();
                let m = self.parse_module()?;
                matchers.insert(ModuleMatcher::new(m.organization.0, m.name.0));
            }
            if !self.eat_char(')') {
                return Err(self.err(format!("expected ')' at '{}'", self.rest())));
            }
            Rule::SameVersion(SameVersion::new(matchers))
        } else if self.eat_str("DontBumpRootDependencies") {
            let matchers = if self.eat_char('(') {
                let mut exclude = BTreeSet::new();
                let mut include = BTreeSet::new();
                if !self.rest().starts_with(')') {
                    loop {
                        if self.eat_str("exclude") {
                            self.skip_spaces();
                            if !self.eat_char('=') {
                                return Err(self.err(format!("expected '=' at '{}'", self.rest())));
                            }
                            self.skip_spaces();
                            exclude.extend(self.parse_matcher_list()?);
                        } else if self.eat_str("include") {
                            self.skip_spaces();
                            if !self.eat_char('=') {
                                return Err(self.err(format!("expected '=' at '{}'", self.rest())));
                            }
                            self.skip_spaces();
                            include.extend(self.parse_matcher_list()?);
                        } else {
                            return Err(self.err(format!(
                                "expected 'exclude' or 'include' at '{}'",
                                self.rest()
                            )));
                        }
                        if self.eat_char(',') {
                            self.skip_spaces();
                        } else {
                            break;
                        }
                    }
                }
                if !self.eat_char(')') {
                    return Err(self.err(format!("expected ')' at '{}'", self.rest())));
                }
                ModuleMatchers::with_include_and_default(exclude, include, true)
            } else {
                ModuleMatchers::all()
            };
            Rule::DontBumpRootDependencies(DontBumpRootDependencies::new(matchers))
        } else if self.eat_str("Strict") {
            if self.eat_char('(') {
                let mut include = BTreeSet::new();
                let mut exclude = BTreeSet::new();
                if !self.rest().starts_with(')') {
                    let (neg, m) = self.parse_module_or_excluded()?;
                    let matcher = ModuleMatcher::new(m.organization.0, m.name.0);
                    if neg {
                        exclude.insert(matcher);
                    } else {
                        include.insert(matcher);
                    }
                    while self.eat_char(',') {
                        self.skip_spaces();
                        let (neg, m) = self.parse_module_or_excluded()?;
                        let matcher = ModuleMatcher::new(m.organization.0, m.name.0);
                        if neg {
                            exclude.insert(matcher);
                        } else {
                            include.insert(matcher);
                        }
                    }
                }
                if !self.eat_char(')') {
                    return Err(self.err(format!("expected ')' at '{}'", self.rest())));
                }
                if include.is_empty() {
                    include.insert(ModuleMatcher::all());
                }
                Rule::Strict(Strict::new(include, exclude))
            } else {
                Rule::Strict(Strict::default())
            }
        } else {
            return Err(self.err(format!("unrecognized rule at '{}'", self.rest())));
        };

        Ok((rule, resolution))
    }
}
