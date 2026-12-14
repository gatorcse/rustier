use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::str::FromStr;
use std::sync::Arc;

use rustier_core::{Conflict, Conflicted, Dependency, Module, Resolution, ResolutionProcess};
use rustier_versions::{ModuleMatcher, ModuleMatchers, Version, VersionConstraint};

use crate::error::{ParseError, ResolutionError};
use crate::print::{self, Colors};

/// Action taken when a [`Rule`] detects an unsatisfied condition.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RuleResolution {
    #[default]
    TryResolve,
    Warn,
    Fail,
}

/// Resolution-level rule enforced after convergence (`coursier.params.rule.Rule`).
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Rule {
    AlwaysFail(AlwaysFail),
    Strict(Strict),
    SameVersion(SameVersion),
    DontBumpRootDependencies(DontBumpRootDependencies),
}

impl Rule {
    /// Checks `resolution` against this rule, returning `Some(conflict)` if violated.
    #[must_use]
    pub fn check(&self, resolution: &Resolution) -> Option<UnsatisfiedRule> {
        match self {
            Self::AlwaysFail(r) => r.check(resolution),
            Self::Strict(r) => r.check(resolution),
            Self::SameVersion(r) => r.check(resolution),
            Self::DontBumpRootDependencies(r) => r.check(resolution),
        }
    }

    /// Creates an isolated retry with the force decisions needed to satisfy `conflict`.
    pub fn try_resolve(
        &self,
        resolution: &Resolution,
        conflict: &UnsatisfiedRule,
    ) -> Result<ResolutionProcess, Box<UnsatisfiableRule>> {
        match self {
            Self::AlwaysFail(r) => r.try_resolve(resolution, conflict),
            Self::Strict(r) => r.try_resolve(resolution, conflict),
            Self::SameVersion(r) => r.try_resolve(resolution, conflict),
            Self::DontBumpRootDependencies(r) => r.try_resolve(resolution, conflict),
        }
    }

    /// Enforces this rule according to `rule_resolution`.
    pub fn enforce(
        &self,
        resolution: &Resolution,
        rule_resolution: RuleResolution,
    ) -> Result<RuleOutcome, Box<ResolutionError>> {
        let Some(conflict) = self.check(resolution) else {
            return Ok(RuleOutcome::Satisfied);
        };
        match rule_resolution {
            RuleResolution::Fail => Err(Box::new(ResolutionError::UnsatisfiableRule(Box::new(
                UnsatisfiableRule::StrictRule {
                    resolution: Arc::new(resolution.clone()),
                    rule: self.clone(),
                    conflict,
                },
            )))),
            RuleResolution::Warn => Ok(RuleOutcome::Warned(conflict)),
            RuleResolution::TryResolve => self
                .try_resolve(resolution, &conflict)
                .map(|r| RuleOutcome::Retry(Box::new(r)))
                .map_err(|u| Box::new(ResolutionError::UnsatisfiableRule(u))),
        }
    }

    /// Human-readable representation matching Coursier's `Rule.repr`.
    #[must_use]
    pub fn repr(&self) -> String {
        match self {
            Self::AlwaysFail(r) => format!("AlwaysFail(doTryResolve={})", r.do_try_resolve),
            Self::Strict(r) => r.repr(),
            Self::SameVersion(r) => format!("SameVersion({:?})", r.matchers),
            Self::DontBumpRootDependencies(r) => {
                format!("DontBumpRootDependencies({:?})", r.matchers)
            }
        }
    }
}

/// Outcome of enforcing a [`Rule`] via [`Rule::enforce`].
#[non_exhaustive]
#[derive(Clone, Debug)]
pub enum RuleOutcome {
    Satisfied,
    Warned(UnsatisfiedRule),
    Retry(Box<ResolutionProcess>),
}

/// Test rule that always fails (`coursier.params.rule.AlwaysFail`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AlwaysFail {
    pub do_try_resolve: bool,
}

impl AlwaysFail {
    #[must_use]
    pub const fn new(do_try_resolve: bool) -> Self {
        Self { do_try_resolve }
    }

    #[must_use]
    pub fn check(&self, _resolution: &Resolution) -> Option<UnsatisfiedRule> {
        Some(UnsatisfiedRule::AlwaysFail { rule: *self })
    }

    pub fn try_resolve(
        &self,
        resolution: &Resolution,
        conflict: &UnsatisfiedRule,
    ) -> Result<ResolutionProcess, Box<UnsatisfiableRule>> {
        if self.do_try_resolve {
            Ok(ResolutionProcess::retry(resolution, []))
        } else {
            Err(Box::new(UnsatisfiableRule::NopityNope {
                resolution: Arc::new(resolution.clone()),
                rule: *self,
                conflict: Box::new(conflict.clone()),
            }))
        }
    }
}

/// Rule forbidding evicted / incompatible dependency versions (`coursier.params.rule.Strict`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Strict {
    pub include: BTreeSet<ModuleMatcher>,
    pub exclude: BTreeSet<ModuleMatcher>,
    pub include_by_default: bool,
    pub ignore_if_forced_version: bool,
    pub sem_ver: bool,
}

impl Default for Strict {
    fn default() -> Self {
        let mut include = BTreeSet::new();
        include.insert(ModuleMatcher::all());
        Self {
            include,
            exclude: BTreeSet::new(),
            include_by_default: false,
            ignore_if_forced_version: true,
            sem_ver: false,
        }
    }
}

impl Strict {
    #[must_use]
    pub fn new(include: BTreeSet<ModuleMatcher>, exclude: BTreeSet<ModuleMatcher>) -> Self {
        Self {
            include,
            exclude,
            include_by_default: false,
            ignore_if_forced_version: true,
            sem_ver: false,
        }
    }

    #[must_use]
    pub fn with_include_by_default(mut self, include_by_default: bool) -> Self {
        self.include_by_default = include_by_default;
        self
    }

    #[must_use]
    pub fn with_ignore_if_forced_version(mut self, ignore: bool) -> Self {
        self.ignore_if_forced_version = ignore;
        self
    }

    #[must_use]
    pub fn with_sem_ver(mut self, sem_ver: bool) -> Self {
        self.sem_ver = sem_ver;
        self
    }

    #[must_use]
    pub fn check(&self, resolution: &Resolution) -> Option<UnsatisfiedRule> {
        let conflicts: Vec<Conflicted> = Conflict::conflicted(resolution, false, self.sem_ver)
            .into_iter()
            .filter(|conflicted| {
                let c = conflicted.conflict();
                let ignore = self.ignore_if_forced_version
                    && resolution
                        .force_versions()
                        .get(&c.module)
                        .is_some_and(|forced| {
                            let validate_interval = forced.interval().contains(&c.version);
                            let validate_preferred =
                                forced.preferred().is_none_or(|p| p == &c.version);
                            validate_interval && validate_preferred
                        });

                let org = c.module.organization.as_str();
                let name = c.module.name.as_str();
                let attrs = &c.module.attributes;
                let matches = if self.include_by_default {
                    self.include
                        .iter()
                        .any(|m| m.matches_with_attributes(org, name, attrs))
                        || !self
                            .exclude
                            .iter()
                            .any(|m| m.matches_with_attributes(org, name, attrs))
                } else {
                    self.include
                        .iter()
                        .any(|m| m.matches_with_attributes(org, name, attrs))
                        && !self
                            .exclude
                            .iter()
                            .any(|m| m.matches_with_attributes(org, name, attrs))
                };

                !ignore && matches
            })
            .collect();

        if conflicts.is_empty() {
            None
        } else {
            Some(UnsatisfiedRule::EvictedDependencies {
                rule: self.clone(),
                evicted: conflicts,
            })
        }
    }

    pub fn try_resolve(
        &self,
        resolution: &Resolution,
        conflict: &UnsatisfiedRule,
    ) -> Result<ResolutionProcess, Box<UnsatisfiableRule>> {
        Err(Box::new(UnsatisfiableRule::StrictUnsatisfiable {
            resolution: Arc::new(resolution.clone()),
            rule: self.clone(),
            conflict: Box::new(conflict.clone()),
        }))
    }

    #[must_use]
    pub fn repr(&self) -> String {
        let mut out = String::from("Strict(");
        let mut any = false;
        if !self.include.is_empty() {
            any = true;
            let inc: Vec<String> = self
                .include
                .iter()
                .map(|m| format!("{}:{}", m.organization_matcher, m.name_matcher))
                .collect();
            out.push_str(&inc.join(" | "));
        }
        if !self.exclude.is_empty() {
            if any {
                out.push_str(", ");
            } else {
                any = true;
            }
            out.push_str("exclude=");
            let exc: Vec<String> = self
                .exclude
                .iter()
                .map(|m| format!("{}:{}", m.organization_matcher, m.name_matcher))
                .collect();
            out.push_str(&exc.join(" | "));
        }
        if self.include_by_default {
            if any {
                out.push_str(", ");
            } else {
                any = true;
            }
            out.push_str("includeByDefault=true");
        }
        if !self.ignore_if_forced_version {
            if any {
                out.push_str(", ");
            }
            out.push_str("ignoreIfForcedVersion=false");
        }
        out.push(')');
        out
    }
}

/// Rule forcing matching modules to share a single version (`coursier.params.rule.SameVersion`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SameVersion {
    pub matchers: BTreeSet<ModuleMatcher>,
}

impl SameVersion {
    #[must_use]
    pub fn new(matchers: BTreeSet<ModuleMatcher>) -> Self {
        Self { matchers }
    }

    #[must_use]
    pub fn from_modules(modules: impl IntoIterator<Item = Module>) -> Self {
        let matchers = modules
            .into_iter()
            .map(|m| ModuleMatcher::with_attributes(m.organization.0, m.name.0, m.attributes))
            .collect();
        Self { matchers }
    }

    fn matches_module(&self, module: &Module) -> bool {
        self.matchers.iter().any(|m| {
            m.matches_with_attributes(
                module.organization.as_str(),
                module.name.as_str(),
                &module.attributes,
            )
        })
    }

    #[must_use]
    pub fn check(&self, resolution: &Resolution) -> Option<UnsatisfiedRule> {
        let retained = resolution.retained_versions_loose();
        let mut modules = BTreeSet::new();
        let mut versions = HashSet::new();

        for dep in resolution.dependencies() {
            if self.matches_module(&dep.module)
                && let Some(ver) = retained.get(&dep.module)
            {
                modules.insert(dep.module.clone());
                versions.insert(VersionConstraint::from_version(ver.clone()));
            }
        }

        if versions.len() <= 1 {
            None
        } else {
            Some(UnsatisfiedRule::SameVersionConflict {
                rule: self.clone(),
                modules,
                found_versions: versions,
            })
        }
    }

    pub fn try_resolve(
        &self,
        resolution: &Resolution,
        conflict: &UnsatisfiedRule,
    ) -> Result<ResolutionProcess, Box<UnsatisfiableRule>> {
        let retained = resolution.retained_versions_loose();
        let mut versions: Vec<Version> = Vec::new();
        for dep in resolution.dependencies() {
            if self.matches_module(&dep.module)
                && let Some(ver) = retained.get(&dep.module)
            {
                versions.push(ver.clone());
            }
        }

        let Some(selected_version) = versions.into_iter().max() else {
            return Ok(ResolutionProcess::retry(resolution, []));
        };
        let selected_constraint = VersionConstraint::from_version(selected_version.clone());

        let conflict_modules = match conflict {
            UnsatisfiedRule::SameVersionConflict { modules, .. } => modules,
            _ => {
                return Err(Box::new(UnsatisfiableRule::CantForceSameVersion {
                    resolution: Arc::new(resolution.clone()),
                    rule: self.clone(),
                    modules: BTreeSet::new(),
                    version: selected_version,
                    conflict: Box::new(conflict.clone()),
                }));
            }
        };

        let cant_force: BTreeSet<Module> = resolution
            .force_versions()
            .iter()
            .chain(resolution.alignment_versions())
            .filter(|(m, vc)| conflict_modules.contains(*m) && *vc != &selected_constraint)
            .map(|(m, _)| m.clone())
            .collect();

        if cant_force.is_empty() {
            Ok(ResolutionProcess::retry(
                resolution,
                conflict_modules
                    .iter()
                    .map(|m| (m.clone(), selected_constraint.clone())),
            ))
        } else {
            Err(Box::new(UnsatisfiableRule::CantForceSameVersion {
                resolution: Arc::new(resolution.clone()),
                rule: self.clone(),
                modules: cant_force,
                version: selected_version,
                conflict: Box::new(conflict.clone()),
            }))
        }
    }
}

/// Rule preventing root dependencies from being bumped above their requested version
/// (`coursier.params.rule.DontBumpRootDependencies`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DontBumpRootDependencies {
    pub matchers: ModuleMatchers,
}

impl Default for DontBumpRootDependencies {
    fn default() -> Self {
        Self {
            matchers: ModuleMatchers::all(),
        }
    }
}

impl DontBumpRootDependencies {
    #[must_use]
    pub fn new(matchers: ModuleMatchers) -> Self {
        Self { matchers }
    }

    #[must_use]
    pub fn check(&self, resolution: &Resolution) -> Option<UnsatisfiedRule> {
        let retained = resolution.retained_versions_loose();
        let mut bumped: Vec<(Dependency, String)> = Vec::new();

        for root_dep in resolution.root_dependencies() {
            if root_dep.version_constraint.as_str().is_empty()
                || !self.matchers.matches_with_attributes(
                    root_dep.module.organization.as_str(),
                    root_dep.module.name.as_str(),
                    &root_dep.module.attributes,
                )
            {
                continue;
            }
            if let Some(selected) = retained.get(&root_dep.module) {
                let matches = if let Some(pref) = root_dep.version_constraint.preferred() {
                    pref == selected
                } else {
                    root_dep.version_constraint.interval().contains(selected)
                };
                if !matches {
                    bumped.push((root_dep.clone(), selected.as_str().to_owned()));
                }
            }
        }

        if bumped.is_empty() {
            None
        } else {
            Some(UnsatisfiedRule::BumpedRootDependencies {
                rule: self.clone(),
                bumped_root_dependencies: bumped,
            })
        }
    }

    pub fn try_resolve(
        &self,
        resolution: &Resolution,
        conflict: &UnsatisfiedRule,
    ) -> Result<ResolutionProcess, Box<UnsatisfiableRule>> {
        let bumped = match conflict {
            UnsatisfiedRule::BumpedRootDependencies {
                bumped_root_dependencies,
                ..
            } => bumped_root_dependencies,
            _ => {
                return Err(Box::new(
                    UnsatisfiableRule::CantForceRootDependencyVersions {
                        resolution: Arc::new(resolution.clone()),
                        rule: self.clone(),
                        cant_bump: BTreeMap::new(),
                        conflict: Box::new(conflict.clone()),
                    },
                ));
            }
        };

        let mut modules: BTreeMap<Module, VersionConstraint> = BTreeMap::new();
        for (dep, _) in bumped {
            modules.insert(dep.module.clone(), dep.version_constraint.clone());
        }

        let cant_force: BTreeMap<Module, VersionConstraint> = resolution
            .force_versions()
            .iter()
            .chain(resolution.alignment_versions())
            .filter(|(m, vc)| modules.get(*m).is_some_and(|want| want != *vc))
            .map(|(m, vc)| (m.clone(), vc.clone()))
            .collect();

        if cant_force.is_empty() {
            Ok(ResolutionProcess::retry(resolution, modules))
        } else {
            Err(Box::new(
                UnsatisfiableRule::CantForceRootDependencyVersions {
                    resolution: Arc::new(resolution.clone()),
                    rule: self.clone(),
                    cant_bump: cant_force,
                    conflict: Box::new(conflict.clone()),
                },
            ))
        }
    }
}

/// Warning / conflict discovered when checking a [`Rule`].
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsatisfiedRule {
    AlwaysFail {
        rule: AlwaysFail,
    },
    EvictedDependencies {
        rule: Strict,
        evicted: Vec<Conflicted>,
    },
    SameVersionConflict {
        rule: SameVersion,
        modules: BTreeSet<Module>,
        found_versions: HashSet<VersionConstraint>,
    },
    BumpedRootDependencies {
        rule: DontBumpRootDependencies,
        bumped_root_dependencies: Vec<(Dependency, String)>,
    },
}

impl UnsatisfiedRule {
    #[must_use]
    pub fn rule(&self) -> Rule {
        match self {
            Self::AlwaysFail { rule } => Rule::AlwaysFail(*rule),
            Self::EvictedDependencies { rule, .. } => Rule::Strict(rule.clone()),
            Self::SameVersionConflict { rule, .. } => Rule::SameVersion(rule.clone()),
            Self::BumpedRootDependencies { rule, .. } => {
                Rule::DontBumpRootDependencies(rule.clone())
            }
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::AlwaysFail { .. } => "nope".to_owned(),
            Self::EvictedDependencies { evicted, .. } => {
                let colors = Colors::get(false);
                let mut out = String::from("Found evicted dependencies:\n");
                for c in evicted {
                    out.push_str(&print::conflicted_repr(c, &colors));
                    out.push('\n');
                }
                out
            }
            Self::SameVersionConflict {
                modules,
                found_versions,
                ..
            } => {
                let mut vers: Vec<String> = found_versions
                    .iter()
                    .map(|v| v.as_str().to_owned())
                    .collect();
                vers.sort();
                let mods: Vec<String> = modules.iter().map(Module::repr).collect();
                format!("Found versions {} for {}", vers.join(", "), mods.join(", "))
            }
            Self::BumpedRootDependencies {
                bumped_root_dependencies,
                ..
            } => {
                let mut items: Vec<String> = bumped_root_dependencies
                    .iter()
                    .map(|(d, _)| format!("{}:{}", d.module.repr(), d.version_constraint.as_str()))
                    .collect();
                items.sort();
                format!(
                    "Some root dependency versions were bumped: {}",
                    items.join(", ")
                )
            }
        }
    }
}

impl std::fmt::Display for UnsatisfiedRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for UnsatisfiedRule {}

/// Fatal rule error produced when a rule cannot be resolved or fails with [`RuleResolution::Fail`].
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnsatisfiableRule {
    StrictRule {
        resolution: Arc<Resolution>,
        rule: Rule,
        conflict: UnsatisfiedRule,
    },
    NopityNope {
        resolution: Arc<Resolution>,
        rule: AlwaysFail,
        conflict: Box<UnsatisfiedRule>,
    },
    StrictUnsatisfiable {
        resolution: Arc<Resolution>,
        rule: Strict,
        conflict: Box<UnsatisfiedRule>,
    },
    CantForceSameVersion {
        resolution: Arc<Resolution>,
        rule: SameVersion,
        modules: BTreeSet<Module>,
        version: Version,
        conflict: Box<UnsatisfiedRule>,
    },
    CantForceRootDependencyVersions {
        resolution: Arc<Resolution>,
        rule: DontBumpRootDependencies,
        cant_bump: BTreeMap<Module, VersionConstraint>,
        conflict: Box<UnsatisfiedRule>,
    },
}

impl UnsatisfiableRule {
    #[must_use]
    pub fn resolution(&self) -> &Resolution {
        match self {
            Self::StrictRule { resolution, .. }
            | Self::NopityNope { resolution, .. }
            | Self::StrictUnsatisfiable { resolution, .. }
            | Self::CantForceSameVersion { resolution, .. }
            | Self::CantForceRootDependencyVersions { resolution, .. } => resolution,
        }
    }

    #[must_use]
    pub fn rule(&self) -> Rule {
        match self {
            Self::StrictRule { rule, .. } => rule.clone(),
            Self::NopityNope { rule, .. } => Rule::AlwaysFail(*rule),
            Self::StrictUnsatisfiable { rule, .. } => Rule::Strict(rule.clone()),
            Self::CantForceSameVersion { rule, .. } => Rule::SameVersion(rule.clone()),
            Self::CantForceRootDependencyVersions { rule, .. } => {
                Rule::DontBumpRootDependencies(rule.clone())
            }
        }
    }

    #[must_use]
    pub fn conflict(&self) -> &UnsatisfiedRule {
        match self {
            Self::StrictRule { conflict, .. } => conflict,
            Self::NopityNope { conflict, .. }
            | Self::StrictUnsatisfiable { conflict, .. }
            | Self::CantForceSameVersion { conflict, .. }
            | Self::CantForceRootDependencyVersions { conflict, .. } => conflict.as_ref(),
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::StrictRule { conflict, .. } => conflict.message(),
            Self::StrictUnsatisfiable { conflict, .. } => conflict.message(),
            Self::NopityNope { .. } => "Nopity nope".to_owned(),
            Self::CantForceSameVersion {
                modules, version, ..
            } => {
                let mods: Vec<String> = modules.iter().map(Module::repr).collect();
                format!(
                    "Can't force version {} for modules {}",
                    version.as_str(),
                    mods.join(", ")
                )
            }
            Self::CantForceRootDependencyVersions { cant_bump, .. } => {
                let mods: Vec<String> = cant_bump
                    .iter()
                    .map(|(k, v)| format!("{} ({})", k.repr(), v.as_str()))
                    .collect();
                format!("Can't force version of modules {}", mods.join(", "))
            }
        }
    }
}

impl std::fmt::Display for UnsatisfiableRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for UnsatisfiableRule {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.conflict())
    }
}

impl FromStr for Rule {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        crate::parse::parse_rule(s, RuleResolution::TryResolve).map(|(rule, _)| rule)
    }
}
