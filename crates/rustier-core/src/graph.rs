use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rustier_versions::{Version, VersionConstraint, VersionInterval};

use crate::definitions::Module;
use crate::dependency::Dependency;
use crate::exclusions::MinimizedExclusions;
use crate::resolution::Resolution;

struct TreeContext {
    reconciled: HashMap<Module, VersionConstraint>,
    retained: HashMap<Module, Version>,
    can_relocate: bool,
}

impl TreeContext {
    fn new(resolution: &Resolution) -> Self {
        let can_relocate = resolution.is_done()
            && resolution.conflicts().is_empty()
            && resolution.errors().is_empty();
        Self {
            reconciled: resolution.reconciled_versions(),
            retained: resolution.retained_versions_loose(),
            can_relocate,
        }
    }
}

/// Resolved dependency tree rooted at `initial_dependency` (following POM relocations).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DependencyTreeNode {
    pub dependency: Dependency,
    pub excluded: bool,
    pub endorsed: bool,
    pub reconciled_version_constraint: VersionConstraint,
    pub retained_version: Version,
}

impl DependencyTreeNode {
    /// Builds root [`DependencyTreeNode`]s for `resolution`.
    #[must_use]
    pub fn roots(resolution: &Resolution, with_exclusions: bool) -> Vec<Self> {
        Self::roots_from(resolution, resolution.root_dependencies(), with_exclusions)
    }

    /// Builds [`DependencyTreeNode`]s rooted at explicit `roots` for `resolution`.
    #[must_use]
    pub fn roots_from(
        resolution: &Resolution,
        roots: &[Dependency],
        with_exclusions: bool,
    ) -> Vec<Self> {
        let ctx = TreeContext::new(resolution);
        Self::roots_from_with_ctx(resolution, roots, with_exclusions, &ctx)
    }

    fn roots_from_with_ctx(
        resolution: &Resolution,
        roots: &[Dependency],
        with_exclusions: bool,
        ctx: &TreeContext,
    ) -> Vec<Self> {
        let _ = with_exclusions;
        roots
            .iter()
            .map(|dep| Self::make(dep, false, false, resolution, ctx))
            .collect()
    }

    fn make(
        initial_dep: &Dependency,
        excluded: bool,
        endorsed: bool,
        resolution: &Resolution,
        ctx: &TreeContext,
    ) -> Self {
        let dep = if ctx.can_relocate {
            follow_relocations(initial_dep, resolution, &ctx.reconciled)
        } else {
            initial_dep.clone()
        };

        let reconciled_version_constraint = ctx
            .reconciled
            .get(&dep.module)
            .cloned()
            .unwrap_or_else(|| dep.version_constraint.clone());
        let retained_version = ctx
            .retained
            .get(&dep.module)
            .cloned()
            .unwrap_or_else(Version::zero);

        Self {
            dependency: dep,
            excluded,
            endorsed,
            reconciled_version_constraint,
            retained_version,
        }
    }

    /// Computes child [`DependencyTreeNode`]s dynamically (safe under dependency cycles).
    #[must_use]
    pub fn children(&self, resolution: &Resolution, with_exclusions: bool) -> Vec<Self> {
        if self.excluded {
            return Vec::new();
        }
        let ctx = TreeContext::new(resolution);
        self.children_with_ctx(resolution, with_exclusions, &ctx)
    }

    fn children_with_ctx(
        &self,
        resolution: &Resolution,
        with_exclusions: bool,
        ctx: &TreeContext,
    ) -> Vec<Self> {
        if self.excluded {
            return Vec::new();
        }
        let dep0 = self
            .dependency
            .clone()
            .with_version_constraint(self.reconciled_version_constraint.clone());

        let mut dependencies = resolution
            .dependencies_of_with_maps(&dep0, false, true, false, &ctx.retained, &ctx.reconciled)
            .unwrap_or_default();
        dependencies.sort_by(|a, b| {
            a.module
                .organization
                .cmp(&b.module.organization)
                .then_with(|| a.module.name.cmp(&b.module.name))
                .then_with(|| {
                    a.version_constraint
                        .compare(&b.version_constraint)
                        .then_with(|| {
                            a.version_constraint
                                .as_str()
                                .cmp(b.version_constraint.as_str())
                        })
                })
        });

        let global_overrides: Vec<Dependency> = resolution
            .project_cache()
            .get(&self.dependency.module_version_constraint())
            .map(|(_, proj)| {
                proj.overrides
                    .map()
                    .iter()
                    .filter(|(k, v)| {
                        v.global
                            && resolution
                                .dependency_set()
                                .contains_module(&k.fake_module())
                    })
                    .map(|(k, v)| v.fake_dependency(k).with_transitive(false))
                    .collect()
            })
            .unwrap_or_default();

        let excluded_children: Vec<Dependency> = if with_exclusions {
            let included_keys: HashSet<_> = dependencies
                .iter()
                .map(Dependency::module_version_constraint)
                .collect();
            let mut dep_no_excl = dep0;
            dep_no_excl.minimized_exclusions = MinimizedExclusions::zero();
            let mut all_deps = resolution
                .dependencies_of_with_maps(
                    &dep_no_excl,
                    false,
                    false,
                    false,
                    &ctx.retained,
                    &ctx.reconciled,
                )
                .unwrap_or_default();
            all_deps.sort_by(|a, b| {
                a.module
                    .organization
                    .cmp(&b.module.organization)
                    .then_with(|| a.module.name.cmp(&b.module.name))
                    .then_with(|| {
                        a.version_constraint
                            .compare(&b.version_constraint)
                            .then_with(|| {
                                a.version_constraint
                                    .as_str()
                                    .cmp(b.version_constraint.as_str())
                            })
                    })
            });
            all_deps
                .into_iter()
                .filter(|d| !included_keys.contains(&d.module_version_constraint()))
                .collect()
        } else {
            Vec::new()
        };

        let mut out = Vec::with_capacity(
            dependencies.len() + global_overrides.len() + excluded_children.len(),
        );
        for d in dependencies {
            out.push(Self::make(&d, false, false, resolution, ctx));
        }
        for d in global_overrides {
            out.push(Self::make(&d, false, true, resolution, ctx));
        }
        for d in excluded_children {
            out.push(Self::make(&d, true, false, resolution, ctx));
        }
        out
    }
}

fn follow_relocations(
    initial: &Dependency,
    resolution: &Resolution,
    reconciled_map: &HashMap<Module, VersionConstraint>,
) -> Dependency {
    let mut seen: HashSet<Dependency> = HashSet::new();
    let mut cur = initial.clone();

    loop {
        if !seen.insert(cur.clone()) {
            return initial.clone();
        }
        let Some(reconciled) = reconciled_map.get(&cur.module) else {
            return initial.clone();
        };
        let cur0 = cur.clone().with_version_constraint(reconciled.clone());
        let Some((_, proj)) = resolution
            .project_cache()
            .get(&cur0.module_version_constraint())
        else {
            return initial.clone();
        };
        if proj.relocated && proj.dependencies.len() == 1 {
            let mut relocated_to = proj.dependencies[0].1.clone();
            if relocated_to.configuration.is_empty() {
                relocated_to.configuration = cur0.configuration.clone();
            }
            cur = relocated_to;
        } else {
            return cur;
        }
    }
}

#[derive(Clone, Debug)]
struct ReverseGraphData {
    all_dependees: HashMap<Module, Vec<(Module, VersionConstraint, bool, bool)>>,
    versions: HashMap<Module, (VersionConstraint, Version)>,
    root_dependencies: HashMap<Module, Vec<VersionConstraint>>,
}

/// Inverted dependency tree mapping a module to its dependees (port of `coursier.graph.ReverseModuleTree`).
#[derive(Clone, Debug)]
pub struct ReverseModuleTree {
    pub module: Module,
    pub reconciled_version_constraint: VersionConstraint,
    pub retained_version: Version,
    pub depends_on_module: Module,
    pub depends_on_version_constraint: VersionConstraint,
    pub depends_on_retained_version: Version,
    pub excluded_depends_on: bool,
    pub endorsed_depends_on: bool,
    graph: Arc<ReverseGraphData>,
    is_root_leaf: bool,
}

impl PartialEq for ReverseModuleTree {
    fn eq(&self, other: &Self) -> bool {
        self.module == other.module
            && self.reconciled_version_constraint == other.reconciled_version_constraint
            && self.retained_version == other.retained_version
            && self.depends_on_module == other.depends_on_module
            && self.depends_on_version_constraint == other.depends_on_version_constraint
            && self.depends_on_retained_version == other.depends_on_retained_version
            && self.excluded_depends_on == other.excluded_depends_on
            && self.endorsed_depends_on == other.endorsed_depends_on
    }
}

impl Eq for ReverseModuleTree {}

impl Hash for ReverseModuleTree {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.module.hash(state);
        self.reconciled_version_constraint.hash(state);
        self.retained_version.hash(state);
        self.depends_on_module.hash(state);
        self.depends_on_version_constraint.hash(state);
        self.depends_on_retained_version.hash(state);
        self.excluded_depends_on.hash(state);
        self.endorsed_depends_on.hash(state);
    }
}

impl ReverseModuleTree {
    /// Builds [`ReverseModuleTree`] roots from `resolution`, defaulting `roots` to `min_dependencies`.
    #[must_use]
    pub fn new(
        resolution: &Resolution,
        roots: Option<&[Module]>,
        with_exclusions: bool,
    ) -> Vec<Self> {
        let dep_trees = DependencyTreeNode::roots(resolution, with_exclusions);
        let default_roots: Vec<Module>;
        let roots0: &[Module] = match roots {
            Some(r) => r,
            None => {
                let mut seen = HashSet::new();
                let mut list = Vec::new();
                for dep in resolution.minimized_dependencies_loose(true, false, true) {
                    if seen.insert(dep.module.clone()) {
                        list.push(dep.module);
                    }
                }
                list.sort_by(|a, b| {
                    a.organization
                        .0
                        .cmp(&b.organization.0)
                        .then_with(|| a.name.0.cmp(&b.name.0))
                        .then_with(|| a.name_with_attributes().cmp(&b.name_with_attributes()))
                });
                default_roots = list;
                &default_roots
            }
        };

        let mut root_deps: HashMap<Module, Vec<VersionConstraint>> = HashMap::new();
        for rd in resolution.root_dependencies() {
            let entry = root_deps.entry(rd.module.clone()).or_default();
            if !entry.contains(&rd.version_constraint) {
                entry.push(rd.version_constraint.clone());
            }
        }

        Self::from_dependency_tree(resolution, roots0, &dep_trees, root_deps, with_exclusions)
    }

    /// Builds [`ReverseModuleTree`] roots from an already-constructed [`DependencyTreeNode`] slice.
    #[must_use]
    pub fn from_dependency_tree(
        resolution: &Resolution,
        roots: &[Module],
        dependency_trees: &[DependencyTreeNode],
        root_dependencies: HashMap<Module, Vec<VersionConstraint>>,
        with_exclusions: bool,
    ) -> Vec<Self> {
        let ctx = TreeContext::new(resolution);
        let mut already_seen: HashSet<DependencyTreeNode> = HashSet::new();
        let mut queue: VecDeque<DependencyTreeNode> = VecDeque::new();
        for node in dependency_trees {
            if already_seen.insert(node.clone()) {
                queue.push_back(node.clone());
            }
        }

        let mut dependees: HashMap<Module, HashSet<(Module, VersionConstraint, bool, bool)>> =
            HashMap::new();
        let mut versions: HashMap<Module, (VersionConstraint, Version)> = HashMap::new();

        while let Some(elem) = queue.pop_front() {
            versions.insert(
                elem.dependency.module.clone(),
                (
                    elem.reconciled_version_constraint.clone(),
                    elem.retained_version.clone(),
                ),
            );
            let children = elem.children_with_ctx(resolution, with_exclusions, &ctx);
            for c in children {
                dependees
                    .entry(c.dependency.module.clone())
                    .or_default()
                    .insert((
                        elem.dependency.module.clone(),
                        c.dependency.version_constraint.clone(),
                        c.excluded,
                        c.endorsed,
                    ));
                if already_seen.insert(c.clone()) {
                    queue.push_back(c);
                }
            }
        }

        let all_dependees: HashMap<Module, Vec<(Module, VersionConstraint, bool, bool)>> =
            dependees
                .into_iter()
                .map(|(m, set)| {
                    let mut list: Vec<_> = set.into_iter().collect();
                    list.sort_by(|a, b| {
                        a.0.organization
                            .0
                            .cmp(&b.0.organization.0)
                            .then_with(|| a.0.name.0.cmp(&b.0.name.0))
                            .then_with(|| {
                                a.0.name_with_attributes().cmp(&b.0.name_with_attributes())
                            })
                            .then_with(|| a.1.as_str().cmp(b.1.as_str()))
                            .then_with(|| a.2.cmp(&b.2))
                            .then_with(|| a.3.cmp(&b.3))
                    });
                    (m, list)
                })
                .collect();

        let graph = Arc::new(ReverseGraphData {
            all_dependees,
            versions,
            root_dependencies,
        });

        roots
            .iter()
            .filter_map(|m| {
                let (reconciled, retained) = graph.versions.get(m)?;
                Some(Self {
                    module: m.clone(),
                    reconciled_version_constraint: reconciled.clone(),
                    retained_version: retained.clone(),
                    depends_on_module: m.clone(),
                    depends_on_version_constraint: reconciled.clone(),
                    depends_on_retained_version: retained.clone(),
                    excluded_depends_on: false,
                    endorsed_depends_on: false,
                    graph: Arc::clone(&graph),
                    is_root_leaf: false,
                })
            })
            .collect()
    }

    /// Direct dependees of [`Self::module`] in the reverse tree.
    #[must_use]
    pub fn dependees(&self) -> Vec<Self> {
        if self.is_root_leaf {
            return Vec::new();
        }

        let mut out = Vec::new();
        if let Some(root_wants) = self.graph.root_dependencies.get(&self.module)
            && let Some((_, retained)) = self.graph.versions.get(&self.module)
        {
            for want_ver in root_wants {
                out.push(Self {
                    module: self.module.clone(),
                    reconciled_version_constraint: want_ver.clone(),
                    retained_version: retained.clone(),
                    depends_on_module: self.module.clone(),
                    depends_on_version_constraint: want_ver.clone(),
                    depends_on_retained_version: self.retained_version.clone(),
                    excluded_depends_on: false,
                    endorsed_depends_on: false,
                    graph: Arc::clone(&self.graph),
                    is_root_leaf: true,
                });
            }
        }

        if let Some(edges) = self.graph.all_dependees.get(&self.module) {
            for (m, want_ver, excl, endorsed) in edges {
                if let Some((reconciled, retained)) = self.graph.versions.get(m) {
                    out.push(Self {
                        module: m.clone(),
                        reconciled_version_constraint: reconciled.clone(),
                        retained_version: retained.clone(),
                        depends_on_module: self.module.clone(),
                        depends_on_version_constraint: want_ver.clone(),
                        depends_on_retained_version: self.retained_version.clone(),
                        excluded_depends_on: *excl,
                        endorsed_depends_on: *endorsed,
                        graph: Arc::clone(&self.graph),
                        is_root_leaf: false,
                    });
                }
            }
        }

        out
    }
}

/// Backwards-compatible flat view of a reverse tree node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReverseModuleTreeNode {
    pub module: Module,
    pub reconciled_version_constraint: VersionConstraint,
    pub retained_version: Version,
    pub depends_on_module: Module,
    pub depends_on_version_constraint: VersionConstraint,
    pub depends_on_retained_version: Version,
    pub excluded_depends_on: bool,
    pub endorsed_depends_on: bool,
}

/// Conflict coupled with its [`ReverseModuleTree`] dependee node (`coursier.graph.Conflict.Conflicted`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflicted {
    pub tree: ReverseModuleTree,
}

impl Conflicted {
    /// Extracts the underlying [`Conflict`].
    #[must_use]
    pub fn conflict(&self) -> Conflict {
        Conflict {
            module: self.tree.depends_on_module.clone(),
            version: self.tree.depends_on_retained_version.clone(),
            wanted_version_constraint: self.tree.depends_on_version_constraint.clone(),
            was_excluded: self.tree.excluded_depends_on,
            dependee_module: self.tree.module.clone(),
            dependee_version_constraint: self.tree.reconciled_version_constraint.clone(),
        }
    }
}

/// Version conflict reported between a requested constraint and the selected version.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Conflict {
    pub module: Module,
    pub version: Version,
    pub wanted_version_constraint: VersionConstraint,
    pub was_excluded: bool,
    pub dependee_module: Module,
    pub dependee_version_constraint: VersionConstraint,
}

impl Conflict {
    /// Computes all [`Conflicted`] nodes in `resolution` (port of `coursier.graph.Conflict.conflicted`).
    #[must_use]
    pub fn conflicted(
        resolution: &Resolution,
        with_exclusions: bool,
        sem_ver: bool,
    ) -> Vec<Conflicted> {
        let compatible = |wanted: &VersionConstraint, selected: &Version| -> bool {
            if wanted.as_str() == selected.as_str() {
                return true;
            }
            if *wanted.interval() == VersionInterval::zero() {
                if sem_ver {
                    wanted.preferred().is_some_and(|p| {
                        p.items().iter().take(2).eq(selected.items().iter().take(2))
                    })
                } else {
                    wanted.preferred() == Some(selected)
                }
            } else {
                wanted.interval().contains(selected)
            }
        };

        let tree = ReverseModuleTree::new(resolution, None, with_exclusions);
        let mut out = Vec::new();
        for t in tree {
            for d in t.dependees() {
                if !d.depends_on_version_constraint.as_str().is_empty()
                    && !d.excluded_depends_on
                    && !compatible(
                        &d.depends_on_version_constraint,
                        &d.depends_on_retained_version,
                    )
                {
                    out.push(Conflicted { tree: d });
                }
            }
        }
        out
    }

    /// Computes all unresolved version conflicts in `resolution` (port of `coursier.graph.Conflict.apply`).
    #[must_use]
    pub fn find(resolution: &Resolution, with_exclusions: bool, sem_ver: bool) -> Vec<Self> {
        Self::conflicted(resolution, with_exclusions, sem_ver)
            .into_iter()
            .map(|c| c.conflict())
            .collect()
    }

    #[must_use]
    pub fn repr(&self) -> String {
        let ver = if self.version.as_str().is_empty() {
            "\"\""
        } else {
            self.version.as_str()
        };
        let dep_ver = if self.dependee_version_constraint.as_str().is_empty() {
            "\"\""
        } else {
            self.dependee_version_constraint.as_str()
        };
        let wanted = if self.wanted_version_constraint.as_str().is_empty() {
            "\"\""
        } else {
            self.wanted_version_constraint.as_str()
        };
        format!(
            "{}:{} selected, but {}:{} wanted {}",
            self.module.repr(),
            ver,
            self.dependee_module.repr(),
            dep_ver,
            wanted
        )
    }
}
