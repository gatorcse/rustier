use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::{Arc, LazyLock};

use rustier_versions::VersionConstraint;

use crate::definitions::{
    Classifier, Configuration, Extension, Module, ModuleName, Organization, Publication, Type,
};
use crate::error::ParseError;
use crate::exclusions::MinimizedExclusions;
use crate::parse::scala::{JavaOrScalaDependency, JavaOrScalaModule};
use crate::property::{PropertyValueLookup, apply_substitution};

/// BOM (Bill of Materials) import attached to a dependency.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BomDependency {
    pub module: Module,
    pub version_constraint: VersionConstraint,
    pub config: Configuration,
    pub force_override_versions: bool,
}

impl BomDependency {
    #[must_use]
    pub fn new(module: Module, version_constraint: VersionConstraint) -> Self {
        Self {
            module,
            version_constraint,
            config: Configuration::empty(),
            force_override_versions: false,
        }
    }

    #[must_use]
    pub fn with_config(mut self, config: Configuration) -> Self {
        self.config = config;
        self
    }

    #[must_use]
    pub fn with_force_override_versions(mut self, force: bool) -> Self {
        self.force_override_versions = force;
        self
    }

    #[must_use]
    pub fn repr(&self) -> String {
        let base = format!(
            "{}:{}",
            self.module.repr(),
            self.version_constraint.as_str()
        );
        let with_cfg = if self.config.is_empty() {
            base
        } else {
            format!("{base}:{}", self.config.0)
        };
        if self.force_override_versions {
            format!("{with_cfg},forceOverrideVersions")
        } else {
            with_cfg
        }
    }
}

/// Key in a Maven `<dependencyManagement>` / overrides table.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DependencyManagementKey {
    pub organization: Organization,
    pub name: ModuleName,
    pub ty: Type,
    pub classifier: Classifier,
}

impl DependencyManagementKey {
    #[must_use]
    pub fn from_dependency(dep: &Dependency) -> Self {
        dep.dep_management_key()
    }

    #[must_use]
    pub fn fake_module(&self) -> Module {
        Module::new(self.organization.clone(), self.name.clone())
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        self.organization.0.contains("${")
            || self.name.0.contains("${")
            || self.ty.0.contains("${")
            || self.classifier.0.contains("${")
    }

    #[must_use]
    pub fn substitute<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> Self {
        Self {
            organization: self.organization.substitute(lookup, trim),
            name: self.name.substitute(lookup, trim),
            ty: self.ty.substitute(lookup, trim),
            classifier: self.classifier.substitute(lookup, trim),
        }
    }

    #[must_use]
    pub fn repr(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.organization.0, self.name.0, self.ty.0, self.classifier.0
        )
    }
}

/// Managed overrides applied to matching dependencies.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DependencyManagementValues {
    pub config: Configuration,
    pub version_constraint: VersionConstraint,
    pub minimized_exclusions: MinimizedExclusions,
    pub optional: Option<bool>,
    pub global: bool,
}

impl DependencyManagementValues {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            config: Configuration::empty(),
            version_constraint: VersionConstraint::empty(),
            minimized_exclusions: MinimizedExclusions::zero(),
            optional: None,
            global: false,
        }
    }

    #[must_use]
    pub fn from_dependency(config: Configuration, dep: &Dependency) -> Self {
        Self {
            config,
            version_constraint: dep.version_constraint.clone(),
            minimized_exclusions: dep.minimized_exclusions.clone(),
            optional: dep.optional,
            global: false,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.config.is_empty()
            && self.version_constraint.as_str().is_empty()
            && self.minimized_exclusions.is_empty()
            && self.optional.is_none()
    }

    #[must_use]
    pub fn or_else(&self, other: &Self) -> Self {
        let config = if self.config.is_empty() {
            other.config.clone()
        } else {
            self.config.clone()
        };
        let version_constraint = if self.version_constraint.as_str().is_empty() {
            other.version_constraint.clone()
        } else {
            self.version_constraint.clone()
        };
        let minimized_exclusions = other.minimized_exclusions.join(&self.minimized_exclusions);
        let optional = self.optional.or(other.optional);
        Self {
            config,
            version_constraint,
            minimized_exclusions,
            optional,
            global: self.global,
        }
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        self.config.0.contains('$')
            || self.version_constraint.as_str().contains('$')
            || self.minimized_exclusions.has_properties()
    }

    #[must_use]
    pub fn map_but_version<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> Self {
        Self {
            config: self.config.substitute(lookup, trim),
            version_constraint: self.version_constraint.clone(),
            minimized_exclusions: self.minimized_exclusions.substitute(lookup, trim),
            optional: self.optional,
            global: self.global,
        }
    }

    #[must_use]
    pub fn map_version<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> Self {
        let new_ver = apply_substitution(self.version_constraint.as_str(), lookup, trim);
        if new_ver == self.version_constraint.as_str() {
            self.clone()
        } else {
            Self {
                config: self.config.clone(),
                version_constraint: VersionConstraint::new(new_ver),
                minimized_exclusions: self.minimized_exclusions.clone(),
                optional: self.optional,
                global: self.global,
            }
        }
    }

    #[must_use]
    pub fn fake_dependency(&self, key: &DependencyManagementKey) -> Dependency {
        Dependency {
            module: key.fake_module(),
            version_constraint: self.version_constraint.clone(),
            configuration: self.config.clone(),
            minimized_exclusions: self.minimized_exclusions.clone(),
            publication: Publication::new(
                "",
                key.ty.clone(),
                Extension::empty(),
                key.classifier.clone(),
            ),
            optional: self.optional,
            transitive: true,
            bom_dependencies: Vec::new(),
            overrides: Overrides::empty(),
            endorse_strict_versions: false,
        }
    }
}

#[derive(Clone, Debug)]
struct OverridesInner {
    map: BTreeMap<DependencyManagementKey, DependencyManagementValues>,
    hash: u64,
    is_empty: bool,
    has_properties: bool,
    may_contain_global: bool,
    global_constraints: Vec<(Module, VersionConstraint)>,
}

impl OverridesInner {
    fn from_map(map: BTreeMap<DependencyManagementKey, DependencyManagementValues>) -> Self {
        let mut hasher = DefaultHasher::new();
        map.len().hash(&mut hasher);
        let mut is_empty = true;
        let mut has_properties = false;
        let mut may_contain_global = false;
        let mut global_constraints = Vec::new();

        for (k, v) in &map {
            k.hash(&mut hasher);
            v.hash(&mut hasher);
            if !v.is_empty() {
                is_empty = false;
            }
            if !has_properties && (k.has_properties() || v.has_properties()) {
                has_properties = true;
            }
            if v.global {
                may_contain_global = true;
                global_constraints.push((k.fake_module(), v.version_constraint.clone()));
            }
        }

        Self {
            map,
            hash: hasher.finish(),
            is_empty,
            has_properties,
            may_contain_global,
            global_constraints,
        }
    }
}

static EMPTY_OVERRIDES: LazyLock<Overrides> = LazyLock::new(|| Overrides {
    inner: Arc::new(OverridesInner::from_map(BTreeMap::new())),
});

/// Collection of `<dependencyManagement>` / override entries (cheaply shared via `Arc`).
#[derive(Clone, Debug)]
pub struct Overrides {
    inner: Arc<OverridesInner>,
}

impl Default for Overrides {
    fn default() -> Self {
        Self::empty()
    }
}

impl PartialEq for Overrides {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.inner, &other.inner) {
            return true;
        }
        if self.inner.hash != other.inner.hash || self.inner.map.len() != other.inner.map.len() {
            return false;
        }
        self.inner.map == other.inner.map
    }
}

impl Eq for Overrides {}

impl Hash for Overrides {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.hash.hash(state);
    }
}

impl Overrides {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            inner: Arc::clone(&EMPTY_OVERRIDES.inner),
        }
    }

    #[must_use]
    pub fn new(map: BTreeMap<DependencyManagementKey, DependencyManagementValues>) -> Self {
        let filtered: BTreeMap<_, _> = map.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        Self::from_raw_map(filtered)
    }

    #[must_use]
    pub fn from_raw_map(
        map: BTreeMap<DependencyManagementKey, DependencyManagementValues>,
    ) -> Self {
        if map.is_empty() {
            Self::empty()
        } else {
            Self {
                inner: Arc::new(OverridesInner::from_map(map)),
            }
        }
    }

    #[must_use]
    pub fn map(&self) -> &BTreeMap<DependencyManagementKey, DependencyManagementValues> {
        &self.inner.map
    }

    #[must_use]
    pub fn from_entries<I>(entries: I) -> Self
    where
        I: IntoIterator<Item = (DependencyManagementKey, DependencyManagementValues)>,
    {
        let mut out = Self::empty();
        out.extend_entries(entries, true);
        out
    }

    #[must_use]
    pub fn get(&self, key: &DependencyManagementKey) -> Option<&DependencyManagementValues> {
        self.inner.map.get(key)
    }

    #[must_use]
    pub fn contains(&self, key: &DependencyManagementKey) -> bool {
        self.inner.map.contains_key(key)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty
    }

    pub fn extend_entries<I>(&mut self, entries: I, compose_values: bool)
    where
        I: IntoIterator<Item = (DependencyManagementKey, DependencyManagementValues)>,
    {
        let mut map = self.inner.map.clone();
        let mut changed = false;
        for (key, incoming) in entries {
            if incoming.is_empty() {
                continue;
            }
            match map.get_mut(&key) {
                Some(prev) => {
                    if compose_values {
                        let composed = prev.or_else(&incoming);
                        if &composed != prev {
                            *prev = composed;
                            changed = true;
                        }
                    }
                }
                None => {
                    map.insert(key, incoming);
                    changed = true;
                }
            }
        }
        if changed {
            *self = Self::from_raw_map(map);
        }
    }

    #[must_use]
    pub fn add(&self, other: &Self) -> Self {
        if self.is_empty() {
            return other.clone();
        }
        if other.is_empty() || Arc::ptr_eq(&self.inner, &other.inner) {
            return self.clone();
        }
        let mut merged = self.inner.map.clone();
        let mut changed_from_head = false;
        for (key, incoming) in &other.inner.map {
            match merged.get_mut(key) {
                Some(prev) => {
                    let composed = prev.or_else(incoming);
                    if &composed != prev {
                        *prev = composed;
                        changed_from_head = true;
                    }
                }
                None => {
                    merged.insert(key.clone(), incoming.clone());
                    changed_from_head = true;
                }
            }
        }
        if !changed_from_head {
            self.clone()
        } else {
            Self::from_raw_map(merged)
        }
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        self.inner.has_properties
    }

    #[must_use]
    pub fn enforce_global_strict_versions(&self) -> Self {
        if self.inner.map.is_empty() {
            return Self::empty();
        }
        let map = self
            .inner
            .map
            .iter()
            .map(|(k, v)| {
                let mut v0 = v.clone();
                v0.global = true;
                (k.clone(), v0)
            })
            .collect();
        Self::from_raw_map(map)
    }

    #[must_use]
    pub fn may_contain_global(&self) -> bool {
        self.inner.may_contain_global
    }

    #[must_use]
    pub fn filter<F>(&self, mut pred: F) -> Self
    where
        F: FnMut(&DependencyManagementKey, &DependencyManagementValues) -> bool,
    {
        let map: BTreeMap<_, _> = self
            .inner
            .map
            .iter()
            .filter(|(k, v)| pred(k, v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if map.len() == self.inner.map.len() {
            self.clone()
        } else {
            Self::new(map)
        }
    }

    #[must_use]
    pub fn add_all<'a, I>(items: I) -> Self
    where
        I: IntoIterator<Item = &'a Self>,
    {
        let non_empty: Vec<&Self> = items.into_iter().filter(|item| !item.is_empty()).collect();
        match non_empty.len() {
            0 => Self::empty(),
            1 => non_empty[0].clone(),
            _ => {
                let head = non_empty[0];
                let mut merged = head.inner.map.clone();
                let mut changed_from_head = false;
                for item in &non_empty[1..] {
                    if Arc::ptr_eq(&head.inner, &item.inner) {
                        continue;
                    }
                    for (key, incoming) in &item.inner.map {
                        match merged.get_mut(key) {
                            Some(prev) => {
                                let composed = prev.or_else(incoming);
                                if &composed != prev {
                                    *prev = composed;
                                    changed_from_head = true;
                                }
                            }
                            None => {
                                merged.insert(key.clone(), incoming.clone());
                                changed_from_head = true;
                            }
                        }
                    }
                }
                if !changed_from_head {
                    head.clone()
                } else {
                    Self::from_raw_map(merged)
                }
            }
        }
    }

    #[must_use]
    pub fn global_version_constraints(&self) -> &[(Module, VersionConstraint)] {
        &self.inner.global_constraints
    }

    #[must_use]
    pub fn repr(&self) -> String {
        if self.is_empty() {
            return "Overrides: none".to_owned();
        }
        let mut lines = Vec::with_capacity(self.inner.map.len() + 1);
        lines.push("Overrides:".to_owned());
        for (key, v) in &self.inner.map {
            let mut parts = vec![v.version_constraint.as_str().to_owned()];
            if !v.config.is_empty() {
                parts.push(format!("config:{}", v.config.0));
            }
            if v.optional == Some(true) {
                parts.push("optional".to_owned());
            }
            if v.global {
                parts.push("global".to_owned());
            }
            let excl_part = if v.minimized_exclusions.is_empty() {
                String::new()
            } else {
                let indented: Vec<String> = v
                    .minimized_exclusions
                    .repr()
                    .lines()
                    .map(|l| format!("    {l}"))
                    .collect();
                format!("\n{}", indented.join("\n"))
            };
            lines.push(format!(
                "    {}: {}{excl_part}",
                key.repr(),
                parts.join(" ")
            ));
        }
        lines.join("\n")
    }
}

/// Maven dependency coordinate and resolution metadata.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Dependency {
    pub module: Module,
    pub version_constraint: VersionConstraint,
    pub configuration: Configuration,
    pub minimized_exclusions: MinimizedExclusions,
    pub publication: Publication,
    pub optional: Option<bool>,
    pub transitive: bool,
    pub bom_dependencies: Vec<BomDependency>,
    pub overrides: Overrides,
    pub endorse_strict_versions: bool,
}

impl Dependency {
    /// Creates a transitive, non-optional [`Dependency`] with empty configuration,
    /// exclusions, publication, BOMs, and overrides.
    #[must_use]
    pub fn new(module: Module, version_constraint: VersionConstraint) -> Self {
        Self {
            module,
            version_constraint,
            configuration: Configuration::empty(),
            minimized_exclusions: MinimizedExclusions::zero(),
            publication: Publication::empty(),
            optional: None,
            transitive: true,
            bom_dependencies: Vec::new(),
            overrides: Overrides::empty(),
            endorse_strict_versions: false,
        }
    }

    /// Creates a validated [`Dependency`], rejecting `'/'` and `'\\'` in organization,
    /// module name, or version constraint.
    pub fn try_new(
        module: Module,
        version_constraint: VersionConstraint,
    ) -> Result<Self, ParseError> {
        crate::validation::validate_coordinate(module.organization.as_str(), "organization")?;
        crate::validation::validate_coordinate(module.name.as_str(), "module name")?;
        crate::validation::validate_coordinate(version_constraint.as_str(), "version")?;
        Ok(Self::new(module, version_constraint))
    }

    #[must_use]
    pub fn with_configuration(mut self, configuration: Configuration) -> Self {
        self.configuration = configuration;
        self
    }

    #[must_use]
    pub fn with_attributes(mut self, ty: Type, classifier: Classifier) -> Self {
        self.publication.ty = ty;
        self.publication.classifier = classifier;
        self
    }

    #[must_use]
    pub fn with_publication(
        mut self,
        name: impl Into<String>,
        ty: Type,
        ext: Extension,
        classifier: Classifier,
    ) -> Self {
        self.publication = Publication::new(name, ty, ext, classifier);
        self
    }

    #[must_use]
    pub fn with_exclusions(mut self, exclusions: MinimizedExclusions) -> Self {
        self.minimized_exclusions = exclusions;
        self
    }

    #[must_use]
    pub fn add_exclusion(mut self, org: Organization, name: ModuleName) -> Self {
        let extra = MinimizedExclusions::from_exclusions([(org, name)]);
        self.minimized_exclusions = self.minimized_exclusions.join(&extra);
        self
    }

    #[must_use]
    pub fn with_optional(mut self, optional: Option<bool>) -> Self {
        self.optional = optional;
        self
    }

    #[must_use]
    pub fn is_optional(&self) -> bool {
        self.optional.unwrap_or(false)
    }

    #[must_use]
    pub fn with_transitive(mut self, transitive: bool) -> Self {
        self.transitive = transitive;
        self
    }

    #[must_use]
    pub fn add_bom(mut self, bom: BomDependency) -> Self {
        self.bom_dependencies.push(bom);
        self
    }

    #[must_use]
    pub fn add_boms<I>(mut self, boms: I) -> Self
    where
        I: IntoIterator<Item = BomDependency>,
    {
        self.bom_dependencies.extend(boms);
        self
    }

    #[must_use]
    pub fn add_override(
        mut self,
        key: DependencyManagementKey,
        values: DependencyManagementValues,
    ) -> Self {
        self.overrides.extend_entries([(key, values)], true);
        self
    }

    #[must_use]
    pub fn add_overrides(mut self, new_overrides: &Overrides) -> Self {
        self.overrides = self.overrides.add(new_overrides);
        self
    }

    #[must_use]
    pub fn clear_exclusions(mut self) -> Self {
        self.minimized_exclusions = MinimizedExclusions::zero();
        self
    }

    #[must_use]
    pub fn clear_overrides(mut self) -> Self {
        self.overrides = Overrides::empty();
        self
    }

    #[must_use]
    pub fn module_version_constraint(&self) -> (Module, VersionConstraint) {
        (self.module.clone(), self.version_constraint.clone())
    }

    /// Returns an updated copy with `version_constraint` replaced by `vc`.
    #[must_use]
    pub fn with_version_constraint(mut self, vc: VersionConstraint) -> Self {
        self.version_constraint = vc;
        self
    }

    /// Sets the dependency configuration to `default(runtime)`.
    #[must_use]
    pub fn with_default_configuration(mut self) -> Self {
        self.configuration = Configuration::default_runtime();
        self
    }

    #[must_use]
    pub fn clear_version(mut self) -> Self {
        self.version_constraint = VersionConstraint::empty();
        self
    }

    #[must_use]
    pub fn dep_management_key(&self) -> DependencyManagementKey {
        DependencyManagementKey {
            organization: self.module.organization.clone(),
            name: self.module.name.clone(),
            ty: if self.publication.ty.is_empty() {
                Type::jar()
            } else {
                self.publication.ty.clone()
            },
            classifier: self.publication.classifier.clone(),
        }
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        self.module.has_properties()
            || self.version_constraint.as_str().contains('$')
            || self.publication.attributes_have_properties()
            || self.configuration.0.contains('$')
            || self.minimized_exclusions.has_properties()
    }

    /// Converts this [`Dependency`] into a [`BomDependency`].
    #[must_use]
    pub fn to_bom_dependency(&self) -> BomDependency {
        BomDependency {
            module: self.module.clone(),
            version_constraint: self.version_constraint.clone(),
            config: self.configuration.clone(),
            force_override_versions: false,
        }
    }

    #[must_use]
    pub fn repr(&self) -> String {
        let mut lines = vec![
            format!(
                "{}:{}",
                self.module.repr(),
                self.version_constraint.as_str()
            ),
            format!("configuration: {}", self.configuration.0),
        ];
        if !self.minimized_exclusions.is_empty() {
            lines.push(self.minimized_exclusions.repr());
        }
        if !self.publication.is_empty() {
            lines.push(format!("publication: {:?}", self.publication));
        }
        if self.optional == Some(true) {
            lines.push("optional".to_owned());
        }
        if !self.transitive {
            lines.push("non-transitive".to_owned());
        }
        if !self.bom_dependencies.is_empty() {
            lines.push("BOM deps:".to_owned());
            for b in &self.bom_dependencies {
                lines.push(format!("  {}", b.repr()));
            }
        }
        if !self.overrides.is_empty() {
            lines.push(self.overrides.repr());
        }
        if self.endorse_strict_versions {
            lines.push("endorseStrictVersions".to_owned());
        }
        lines.join("\n")
    }
}

impl fmt::Display for Dependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}",
            self.module.repr(),
            self.version_constraint.as_str()
        )
    }
}

impl FromStr for Dependency {
    type Err = ParseError;

    /// Parses a pure Java dependency coordinate (`org:name:version`, optionally with
    /// `:config` and inline `,key=val` parameters such as `classifier`, `ext`, `type`,
    /// `exclude`, `bom`, or `override`).
    ///
    /// Rejects Scala cross-version coordinates (`::` / `:::`) with an explicit error
    /// directing callers to [`crate::parse::parse_dependency`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (java_or_scala, params) =
            crate::parse::parse_java_or_scala_dependency_params(s, Configuration::empty())?;
        if !params.is_empty() {
            let params_str: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
            return Err(ParseError::Message(format!(
                "Unexpected parameter(s) not accepted at this point: {}",
                params_str.join(", ")
            )));
        }
        match java_or_scala {
            JavaOrScalaDependency::Java { exclude, .. }
                if exclude
                    .iter()
                    .any(|m| matches!(m, JavaOrScalaModule::Scala { .. })) =>
            {
                Err(ParseError::Message(format!(
                    "Scala cross-version exclusion in '{s}' requires a Scala version; use parse_dependency instead"
                )))
            }
            JavaOrScalaDependency::Java { .. } => {
                Ok(java_or_scala.dependency_for_scala_version(""))
            }
            JavaOrScalaDependency::Scala { .. } => Err(ParseError::Message(format!(
                "Scala cross-version dependency '{s}' requires a Scala version; use parse_dependency instead"
            ))),
        }
    }
}

impl From<Dependency> for BomDependency {
    fn from(dep: Dependency) -> Self {
        dep.to_bom_dependency()
    }
}

impl From<&Dependency> for BomDependency {
    fn from(dep: &Dependency) -> Self {
        dep.to_bom_dependency()
    }
}
