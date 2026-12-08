use std::collections::{HashMap, HashSet, VecDeque};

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
            && resolution.conflicts.is_empty()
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
        let ctx = TreeContext::new(resolution);
        Self::roots_with_ctx(resolution, with_exclusions, &ctx)
    }

    fn roots_with_ctx(
        resolution: &Resolution,
        with_exclusions: bool,
        ctx: &TreeContext,
    ) -> Vec<Self> {
        let _ = with_exclusions;
        resolution
            .root_dependencies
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
            .with_version_constraint_conserve(self.reconciled_version_constraint.clone());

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
            .project_cache
            .get(&self.dependency.module_version_constraint())
            .map(|(_, proj)| {
                proj.overrides
                    .map()
                    .iter()
                    .filter(|(k, v)| {
                        v.global && resolution.dependency_set.contains_module(&k.fake_module())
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
        let cur0 = cur.with_version_constraint_conserve(reconciled.clone());
        let Some((_, proj)) = resolution
            .project_cache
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

/// Dependee edge stored inside [`ReverseModuleTree`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct DependeeEdge {
    dependee_module: Module,
    wanted_version: VersionConstraint,
    excluded: bool,
    endorsed: bool,
}

/// Inverted dependency tree mapping a module to its dependees.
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
    /// Computes all unresolved version conflicts in `resolution` (port of `coursier.graph.Conflict.apply`).
    #[must_use]
    pub fn find(resolution: &Resolution, with_exclusions: bool, sem_ver: bool) -> Vec<Self> {
        let ctx = TreeContext::new(resolution);
        let tree_roots = DependencyTreeNode::roots_with_ctx(resolution, with_exclusions, &ctx);

        let mut seen: HashSet<DependencyTreeNode> = HashSet::new();
        let mut queue: VecDeque<DependencyTreeNode> = VecDeque::new();
        for r in tree_roots {
            if seen.insert(r.clone()) {
                queue.push_back(r);
            }
        }

        let mut dependees: HashMap<Module, HashSet<DependeeEdge>> = HashMap::new();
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
            for child in children {
                dependees
                    .entry(child.dependency.module.clone())
                    .or_default()
                    .insert(DependeeEdge {
                        dependee_module: elem.dependency.module.clone(),
                        wanted_version: child.dependency.version_constraint.clone(),
                        excluded: child.excluded,
                        endorsed: child.endorsed,
                    });
                if seen.insert(child.clone()) {
                    queue.push_back(child);
                }
            }
        }

        let mut root_deps_by_mod: HashMap<Module, Vec<VersionConstraint>> = HashMap::new();
        for rd in &resolution.root_dependencies {
            let list = root_deps_by_mod.entry(rd.module.clone()).or_default();
            if !list.contains(&rd.version_constraint) {
                list.push(rd.version_constraint.clone());
            }
        }

        let mut roots_order: Vec<Module> = Vec::new();
        let mut roots_seen: HashSet<Module> = HashSet::new();
        for dep in resolution.min_dependencies() {
            if roots_seen.insert(dep.module.clone()) {
                roots_order.push(dep.module);
            }
        }
        roots_order.sort();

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

        let mut conflicts = Vec::new();
        for m in roots_order {
            let Some((reconciled, retained)) = versions.get(&m) else {
                continue;
            };
            if let Some(root_wants) = root_deps_by_mod.get(&m) {
                for want_ver in root_wants {
                    if !want_ver.as_str().is_empty() && !compatible(want_ver, retained) {
                        conflicts.push(Self {
                            module: m.clone(),
                            version: retained.clone(),
                            wanted_version_constraint: want_ver.clone(),
                            was_excluded: false,
                            dependee_module: m.clone(),
                            dependee_version_constraint: want_ver.clone(),
                        });
                    }
                }
            }

            if let Some(edges) = dependees.get(&m) {
                let mut sorted_edges: Vec<&DependeeEdge> = edges.iter().collect();
                sorted_edges.sort_by(|a, b| {
                    a.dependee_module
                        .cmp(&b.dependee_module)
                        .then_with(|| a.wanted_version.as_str().cmp(b.wanted_version.as_str()))
                });
                for edge in sorted_edges {
                    let Some((dep_reconciled, _)) = versions.get(&edge.dependee_module) else {
                        continue;
                    };
                    if !edge.wanted_version.as_str().is_empty()
                        && !edge.excluded
                        && !compatible(&edge.wanted_version, retained)
                    {
                        conflicts.push(Self {
                            module: m.clone(),
                            version: retained.clone(),
                            wanted_version_constraint: edge.wanted_version.clone(),
                            was_excluded: edge.excluded,
                            dependee_module: edge.dependee_module.clone(),
                            dependee_version_constraint: dep_reconciled.clone(),
                        });
                    }
                }
            }
            let _ = reconciled;
        }

        conflicts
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
