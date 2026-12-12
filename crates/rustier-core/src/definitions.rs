use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use rustier_versions::{Version, VersionConstraint};

use crate::activation::Activation;
use crate::dependency::{Dependency, Overrides};
use crate::error::ParseError;
use crate::orders::all_configurations;
use crate::parse::scala::JavaOrScalaModule;
use crate::property::{PropertyValueLookup, apply_substitution};
use crate::validation::validate_coordinate;
use crate::versions::{DateTime, Versions};

macro_rules! string_newtype {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            #[must_use]
            pub fn is_empty(&self) -> bool {
                self.0.is_empty()
            }

            #[must_use]
            pub fn substitute<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> Self {
                let updated = apply_substitution(&self.0, lookup, trim);
                Self(updated)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                self.as_str()
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }
    };
}

string_newtype!(Organization, "Maven groupId / organization.");
string_newtype!(ModuleName, "Maven artifactId / module name.");
string_newtype!(Type, "Maven packaging / dependency type.");
string_newtype!(Classifier, "Maven artifact classifier.");
string_newtype!(Extension, "Artifact file extension.");
string_newtype!(Configuration, "Maven scope / configuration.");

impl Type {
    #[must_use]
    pub fn jar() -> Self {
        Self("jar".to_owned())
    }
    #[must_use]
    pub fn test_jar() -> Self {
        Self("test-jar".to_owned())
    }
    #[must_use]
    pub fn bundle() -> Self {
        Self("bundle".to_owned())
    }
    #[must_use]
    pub fn doc() -> Self {
        Self("doc".to_owned())
    }
    #[must_use]
    pub fn source() -> Self {
        Self("src".to_owned())
    }
    #[must_use]
    pub fn javadoc() -> Self {
        Self("javadoc".to_owned())
    }
    #[must_use]
    pub fn java_source() -> Self {
        Self("java-source".to_owned())
    }
    #[must_use]
    pub fn pom() -> Self {
        Self("pom".to_owned())
    }
    #[must_use]
    pub fn empty() -> Self {
        Self(String::new())
    }
    #[must_use]
    pub fn all() -> Self {
        Self("*".to_owned())
    }
    #[must_use]
    pub fn maven_plugin() -> Self {
        Self("maven-plugin".to_owned())
    }
    #[must_use]
    pub fn eclipse_plugin() -> Self {
        Self("eclipse-plugin".to_owned())
    }
    #[must_use]
    pub fn hk2() -> Self {
        Self("hk2-jar".to_owned())
    }
    #[must_use]
    pub fn orbit() -> Self {
        Self("orbit".to_owned())
    }
    #[must_use]
    pub fn scala_jar() -> Self {
        Self("scala-jar".to_owned())
    }
    #[must_use]
    pub fn klib() -> Self {
        Self("klib".to_owned())
    }
    #[must_use]
    pub fn aar() -> Self {
        Self("aar".to_owned())
    }

    /// Converts this dependency [`Type`] into an [`Extension`].
    #[must_use]
    pub fn to_extension(&self) -> Extension {
        Extension(self.0.clone())
    }
}

impl From<Type> for Extension {
    fn from(ty: Type) -> Self {
        Self(ty.0)
    }
}

impl From<&Type> for Extension {
    fn from(ty: &Type) -> Self {
        ty.to_extension()
    }
}

impl Classifier {
    #[must_use]
    pub fn empty() -> Self {
        Self(String::new())
    }
    #[must_use]
    pub fn tests() -> Self {
        Self("tests".to_owned())
    }
    #[must_use]
    pub fn javadoc() -> Self {
        Self("javadoc".to_owned())
    }
    #[must_use]
    pub fn sources() -> Self {
        Self("sources".to_owned())
    }
}

impl Extension {
    #[must_use]
    pub fn jar() -> Self {
        Self("jar".to_owned())
    }
    #[must_use]
    pub fn pom() -> Self {
        Self("pom".to_owned())
    }
    #[must_use]
    pub fn empty() -> Self {
        Self(String::new())
    }

    /// Converts this file [`Extension`] into a [`Type`].
    #[must_use]
    pub fn to_type(&self) -> Type {
        Type(self.0.clone())
    }
}

impl From<Extension> for Type {
    fn from(ext: Extension) -> Self {
        Self(ext.0)
    }
}

impl From<&Extension> for Type {
    fn from(ext: &Extension) -> Self {
        ext.to_type()
    }
}

impl Configuration {
    #[must_use]
    pub fn empty() -> Self {
        Self(String::new())
    }
    #[must_use]
    pub fn compile() -> Self {
        Self("compile".to_owned())
    }
    #[must_use]
    pub fn runtime() -> Self {
        Self("runtime".to_owned())
    }
    #[must_use]
    pub fn test() -> Self {
        Self("test".to_owned())
    }
    #[must_use]
    pub fn default_conf() -> Self {
        Self("default".to_owned())
    }
    #[must_use]
    pub fn default_compile() -> Self {
        Self("default(compile)".to_owned())
    }
    #[must_use]
    pub fn default_runtime() -> Self {
        Self("default(runtime)".to_owned())
    }
    #[must_use]
    pub fn provided() -> Self {
        Self("provided".to_owned())
    }
    #[must_use]
    pub fn import() -> Self {
        Self("import".to_owned())
    }
    #[must_use]
    pub fn optional() -> Self {
        Self("optional".to_owned())
    }
    #[must_use]
    pub fn all() -> Self {
        Self("*".to_owned())
    }

    #[must_use]
    pub fn join(confs: &[Self]) -> Self {
        let joined = confs.iter().map(Self::as_str).collect::<Vec<_>>().join(";");
        Self(joined)
    }
}

/// Identifies a Maven module (`organization:name` plus optional attributes).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Module {
    pub organization: Organization,
    pub name: ModuleName,
    pub attributes: BTreeMap<String, String>,
}

impl Module {
    /// Creates a [`Module`] with empty attributes, validating against `/` and `\`.
    pub fn try_new(
        organization: Organization,
        name: ModuleName,
        attributes: BTreeMap<String, String>,
    ) -> Result<Self, crate::error::ParseError> {
        validate_coordinate(&organization.0, "organization")?;
        validate_coordinate(&name.0, "module name")?;
        Ok(Self {
            organization,
            name,
            attributes,
        })
    }

    /// Creates a [`Module`] with empty attributes.
    ///
    /// # Panics
    /// Panics if `organization` or `name` contains `/` or `\`.
    #[must_use]
    pub fn new(organization: Organization, name: ModuleName) -> Self {
        Self::with_attributes(organization, name, BTreeMap::new())
    }

    /// Creates a [`Module`] with explicit attributes.
    ///
    /// # Panics
    /// Panics if `organization` or `name` contains `/` or `\`.
    #[must_use]
    pub fn with_attributes(
        organization: Organization,
        name: ModuleName,
        attributes: BTreeMap<String, String>,
    ) -> Self {
        Self::try_new(organization, name, attributes).expect("invalid module coordinate")
    }

    #[must_use]
    pub fn trim(&self) -> Self {
        Self {
            organization: Organization(self.organization.0.trim().to_owned()),
            name: ModuleName(self.name.0.trim().to_owned()),
            attributes: self.attributes.clone(),
        }
    }

    #[must_use]
    pub fn name_with_attributes(&self) -> String {
        if self.attributes.is_empty() {
            self.name.0.clone()
        } else {
            let attrs: Vec<String> = self
                .attributes
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            format!("{};{}", self.name.0, attrs.join(";"))
        }
    }

    #[must_use]
    pub fn repr(&self) -> String {
        format!("{}:{}", self.organization.0, self.name_with_attributes())
    }

    #[must_use]
    pub fn org_name(&self) -> String {
        format!("{}:{}", self.organization.0, self.name.0)
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        self.organization.0.contains('$')
            || self.name.0.contains('$')
            || self
                .attributes
                .iter()
                .any(|(k, v)| k.contains('$') || v.contains('$'))
    }
}

impl fmt::Display for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repr())
    }
}

impl FromStr for Module {
    type Err = ParseError;

    /// Parses a pure Java module coordinate (`org:name`, optionally with `;k=v` attributes).
    ///
    /// Rejects Scala cross-version coordinates (`::` / `:::`) with an explicit error directing
    /// callers to [`crate::parse::parse_module`] or
    /// [`crate::parse::parse_java_or_scala_module`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match crate::parse::parse_java_or_scala_module(s)? {
            JavaOrScalaModule::Java(module) => Ok(module),
            JavaOrScalaModule::Scala { .. } => Err(ParseError::Message(format!(
                "Scala cross-version module '{s}' requires a Scala version; use parse_module or parse_java_or_scala_module instead"
            ))),
        }
    }
}

/// Artifact type and classifier pair.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Attributes {
    pub ty: Type,
    pub classifier: Classifier,
}

impl Attributes {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn new(ty: Type, classifier: Classifier) -> Self {
        Self { ty, classifier }
    }

    #[must_use]
    pub fn packaging(&self) -> Type {
        if self.ty.is_empty() {
            Type::jar()
        } else {
            self.ty.clone()
        }
    }

    #[must_use]
    pub fn packaging_and_classifier(&self) -> String {
        if self.is_empty() {
            String::new()
        } else if self.classifier.is_empty() {
            self.packaging().0
        } else {
            format!("{}:{}", self.packaging().0, self.classifier.0)
        }
    }

    #[must_use]
    pub fn publication(&self, name: impl Into<String>, ext: Extension) -> Publication {
        Publication {
            name: name.into(),
            ty: self.ty.clone(),
            ext,
            classifier: self.classifier.clone(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ty.is_empty() && self.classifier.is_empty()
    }

    #[must_use]
    pub fn normalize(&self) -> Self {
        if self.ty == Type::jar() {
            Self {
                ty: Type::empty(),
                classifier: self.classifier.clone(),
            }
        } else {
            self.clone()
        }
    }
}

/// Publication metadata for a dependency artifact.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Publication {
    pub name: String,
    pub ty: Type,
    pub ext: Extension,
    pub classifier: Classifier,
}

impl Publication {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn new(name: impl Into<String>, ty: Type, ext: Extension, classifier: Classifier) -> Self {
        Self {
            name: name.into(),
            ty,
            ext,
            classifier,
        }
    }

    #[must_use]
    pub fn attributes(&self) -> Attributes {
        Attributes {
            ty: self.ty.clone(),
            classifier: self.classifier.clone(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
            && self.ty.is_empty()
            && self.ext.is_empty()
            && self.classifier.is_empty()
    }

    #[must_use]
    pub fn attributes_have_properties(&self) -> bool {
        self.ty.0.contains('$') || self.classifier.0.contains('$')
    }
}

/// Extra project metadata (not used during dependency resolution).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Info {
    pub description: String,
    pub home_page: String,
    pub developers: Vec<Developer>,
    pub publication: Option<DateTime>,
    pub scm: Option<Scm>,
    pub license_info: Vec<License>,
}

impl Info {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn licenses(&self) -> Vec<(&str, Option<&str>)> {
        self.license_info
            .iter()
            .map(|li| (li.name.as_str(), li.url.as_deref()))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Developer {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Scm {
    pub url: Option<String>,
    pub connection: Option<String>,
    pub developer_connection: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct License {
    pub name: String,
    pub url: Option<String>,
    pub distribution: Option<String>,
    pub comments: Option<String>,
}

/// Maven profile parsed from `<profiles><profile>...</profile></profiles>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Profile {
    pub id: String,
    pub active_by_default: Option<bool>,
    pub activation: Activation,
    pub dependencies: Vec<(Configuration, Dependency)>,
    pub dependency_management: Vec<(Configuration, Dependency)>,
    pub properties: BTreeMap<String, String>,
}

/// Single entry inside `<snapshotVersions>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SnapshotVersion {
    pub classifier: Classifier,
    pub extension: Extension,
    pub value: Version,
    pub updated: Option<DateTime>,
}

/// Snapshot metadata parsed from a snapshot `maven-metadata.xml`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SnapshotVersioning {
    pub module: Module,
    pub version: Version,
    pub latest: Version,
    pub release: Version,
    pub timestamp: String,
    pub build_number: Option<i32>,
    pub local_copy: Option<bool>,
    pub last_updated: Option<DateTime>,
    pub snapshot_versions: Vec<SnapshotVersion>,
}

/// HTTP authentication settings for a repository or artifact.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Authentication {
    pub user: Option<String>,
    pub password: Option<String>,
    pub http_headers: Vec<(String, String)>,
    pub optional: bool,
    pub realm: Option<String>,
    pub https_only: bool,
    pub pass_on_redirect: bool,
}

impl fmt::Debug for Authentication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_headers: Vec<(&str, &str)> = self
            .http_headers
            .iter()
            .map(|(k, _)| (k.as_str(), "<redacted>"))
            .collect();
        f.debug_struct("Authentication")
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("http_headers", &redacted_headers)
            .field("optional", &self.optional)
            .field("realm", &self.realm)
            .field("https_only", &self.https_only)
            .field("pass_on_redirect", &self.pass_on_redirect)
            .finish()
    }
}

impl Default for Authentication {
    fn default() -> Self {
        Self {
            user: None,
            password: None,
            http_headers: Vec::new(),
            optional: false,
            realm: None,
            https_only: true,
            pass_on_redirect: false,
        }
    }
}

impl Authentication {
    #[must_use]
    pub fn from_user(user: impl Into<String>) -> Self {
        Self {
            user: Some(user.into()),
            password: None,
            http_headers: Vec::new(),
            optional: false,
            realm: None,
            https_only: true,
            pass_on_redirect: false,
        }
    }

    #[must_use]
    pub fn from_user_pass(user: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            user: Some(user.into()),
            password: Some(password.into()),
            http_headers: Vec::new(),
            optional: false,
            realm: None,
            https_only: true,
            pass_on_redirect: false,
        }
    }
}

/// Downloadable artifact descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Artifact {
    pub url: String,
    pub checksum_urls: BTreeMap<String, String>,
    pub extra: BTreeMap<String, Artifact>,
    pub changing: bool,
    pub optional: bool,
    pub authentication: Option<Authentication>,
}

impl Artifact {
    #[must_use]
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            checksum_urls: BTreeMap::new(),
            extra: BTreeMap::new(),
            changing: false,
            optional: false,
            authentication: None,
        }
    }

    /// Creates an [`Artifact`] from a URL, honoring any trailing `?changing[=true|false]` query.
    #[must_use]
    pub fn from_url(url: impl Into<String>) -> Self {
        let url_str = url.into();
        let changing = url_str.ends_with("?changing") || url_str.ends_with("?changing=true");
        let mut a = Self::new(url_str);
        a.changing = changing;
        a
    }

    #[must_use]
    pub fn with_default_checksums(mut self) -> Self {
        self.checksum_urls
            .insert("MD5".to_owned(), format!("{}.md5", self.url));
        self.checksum_urls
            .insert("SHA-1".to_owned(), format!("{}.sha1", self.url));
        self.checksum_urls
            .insert("SHA-256".to_owned(), format!("{}.sha256", self.url));
        self
    }

    #[must_use]
    pub fn with_default_signature(mut self) -> Self {
        let sig_url = format!("{}.asc", self.url);
        let sig_art = Self {
            url: sig_url,
            checksum_urls: BTreeMap::new(),
            extra: BTreeMap::new(),
            changing: self.changing,
            optional: true,
            authentication: self.authentication.clone(),
        }
        .with_default_checksums();
        self.extra.insert("sig".to_owned(), sig_art);
        self
    }
}

/// Resolved or raw Maven project descriptor parsed from `pom.xml`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Project {
    pub module: Module,
    pub version: Version,
    pub dependencies: Vec<(Configuration, Dependency)>,
    pub configurations: BTreeMap<Configuration, Vec<Configuration>>,
    pub parent: Option<(Module, VersionConstraint)>,
    pub dependency_management: Vec<(Configuration, Dependency)>,
    pub properties: Vec<(String, String)>,
    pub profiles: Vec<Profile>,
    pub versions: Option<Versions>,
    pub snapshot_versioning: Option<SnapshotVersioning>,
    pub packaging: Option<Type>,
    pub relocated: bool,
    pub actual_version: Option<Version>,
    pub publications: Vec<(Configuration, Publication)>,
    pub info: Info,
    pub overrides: Overrides,
}

impl Project {
    #[must_use]
    pub fn new(module: Module, version: Version) -> Self {
        Self {
            module,
            version,
            dependencies: Vec::new(),
            configurations: BTreeMap::new(),
            parent: None,
            dependency_management: Vec::new(),
            properties: Vec::new(),
            profiles: Vec::new(),
            versions: None,
            snapshot_versioning: None,
            packaging: None,
            relocated: false,
            actual_version: None,
            publications: Vec::new(),
            info: Info::empty(),
            overrides: Overrides::empty(),
        }
    }

    #[must_use]
    pub fn actual_version_or_version(&self) -> &Version {
        self.actual_version.as_ref().unwrap_or(&self.version)
    }

    #[must_use]
    pub fn all_configurations(&self) -> BTreeMap<Configuration, BTreeSet<Configuration>> {
        all_configurations(&self.configurations)
    }
}

#[cfg(test)]
mod tests {
    use super::Authentication;

    #[test]
    fn authentication_debug_redacts_secrets() {
        let mut auth = Authentication::from_user_pass("alice", "super-secret-pass");
        auth.http_headers.push((
            "Authorization".to_owned(),
            "Bearer top-secret-token".to_owned(),
        ));

        let rendered = format!("{auth:?}");
        assert!(!rendered.contains("super-secret-pass"));
        assert!(!rendered.contains("top-secret-token"));
        assert!(rendered.contains("alice"));
        assert!(rendered.contains("Authorization"));
        assert!(rendered.contains("<redacted>"));
    }
}
