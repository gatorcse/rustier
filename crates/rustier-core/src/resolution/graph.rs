//! Queries over the effective dependency graph. Keep this separate from the
//! Coursier tree renderers, which deliberately collapse some path information.
use std::collections::{BTreeMap, HashMap, HashSet};

use rustier_versions::{Version, VersionConstraint, VersionInterval};

use super::{ExpandedDependency, Resolution, forced_version, project_properties};
use crate::{
    BomDependency, Dependency, DependencyError, LayeredProperties, Module, Project,
    apply_substitution,
};

/// An effective dependency within one [`ResolutionGraph`]. IDs are graph-local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(usize);

impl NodeId {
    /// Position in the discovery order of [`ResolutionGraph::nodes`].
    /// This index is meaningful only within its original graph.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// An ordered root occurrence or a parent dependency in its exact path context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Requester {
    /// Zero-based position in [`Resolution::root_dependencies`], including duplicates.
    Root(usize),
    Dependency(NodeId),
}

/// The decision that selected a module's version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SelectionSource {
    /// Ordinary solver selection, including a sole requirement.
    Reconciled,
    /// A configured force, including wildcard and Scala policy forces.
    ConfiguredForce,
    /// A force added by a resolution rule or explicit process retry.
    Rule,
    /// A selection inherited from the parent of a [`Resolution::subset`],
    /// including when an independent solve might have chosen the same version.
    Alignment,
}

/// One actual project selected by the solver, independent of its incoming paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedModule {
    pub constraint: VersionConstraint,
    pub version: Version,
    /// Effective `info.versionScheme` of the selected POM, when declared.
    pub version_scheme: Option<String>,
    pub source: SelectionSource,
}

impl SelectedModule {
    /// Compare an effective request to this selection without a metadata lookup.
    #[must_use]
    pub fn satisfaction(&self, request: &VersionConstraint) -> Satisfaction {
        satisfaction(request, Some(self))
    }
}

/// Relationship between an effective request and an actual selected version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Satisfaction {
    Satisfied,
    Unsatisfied,
    /// No selected project, or a dynamic selector that would require another lookup.
    Unknown,
}

/// Where a managed version came from, independent of [selection](SelectionSource).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManagementSource {
    /// The winning BOM from [resolution inputs](crate::ResolutionInputs::boms).
    GlobalBom(Box<BomDependency>),
    /// The winning BOM attached to this root, including its force flag.
    RootBom(Box<BomDependency>),
    /// The requesting project's effective management. The original declaration
    /// may come from a profile, parent or imported BOM and is unknown here.
    Project,
    /// An override propagated along this path. Its original supplier is unknown.
    InheritedOverride,
}

impl ManagementSource {
    /// The configured BOM when known. Its own imports may have been flattened.
    #[must_use]
    pub fn bom(&self) -> Option<&BomDependency> {
        match self {
            Self::GlobalBom(bom) | Self::RootBom(bom) => Some(bom),
            Self::Project | Self::InheritedOverride => None,
        }
    }
}

/// Version supplied by dependency management before any dependency mapper runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedVersion {
    pub constraint: VersionConstraint,
    pub source: ManagementSource,
}

/// A request before version reconciliation, including all effective path settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyEdge {
    pub requester: Requester,
    /// Original constraint after property expansion. Empty for a versionless request.
    pub declared_version: VersionConstraint,
    /// Present when management supplied a version, even if equal to the declaration.
    pub management: Option<ManagedVersion>,
    /// Effective request after management and any dependency mapping.
    pub requested: Dependency,
    pub target: NodeId,
    pub satisfaction: Satisfaction,
    /// Effective `info.versionScheme` of the requested POM if already available.
    pub requested_version_scheme: Option<String>,
}

/// A dependency with its selected constraint, exclusions, configuration,
/// transitivity, publication and dependency management kept together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyNode {
    pub dependency: Dependency,
    pub children: Vec<DependencyEdge>,
    /// A local dependency expansion failure, such as a parent POM cycle.
    /// Other contexts remain queryable.
    pub error: Option<DependencyError>,
}

/// Finite, context-sensitive graph of a resolution. Repeated occurrences can
/// share nodes only when all settings that control their children are equal.
#[derive(Debug, Clone)]
pub struct ResolutionGraph {
    roots: Vec<DependencyEdge>,
    nodes: Vec<DependencyNode>,
    selected: BTreeMap<Module, SelectedModule>,
}

impl Resolution {
    /// Builds a queryable graph in memory without fetching POMs or artifacts.
    /// Check [`Self::errors`] and [`Self::conflicts`] when querying a failed
    /// resolution. Missing projects have no entry in [`ResolutionGraph::selected_modules`].
    #[must_use]
    pub fn graph(&self) -> ResolutionGraph {
        ResolutionGraph::build(self, self.processed_roots(), &self.reconciled_versions())
    }

    /// Snapshot the fixed point without invoking reconciliation, filter or mapping hooks.
    /// Returns `None` for partial or failed solves and when reconstructing a
    /// pruned path context would require calling a user hook.
    #[must_use]
    pub fn completed_graph(&self) -> Option<ResolutionGraph> {
        if !self.state.converged || !self.conflicts().is_empty() || !self.error_cache().is_empty() {
            return None;
        }
        // Every dependency in a successful fixed point already carries its
        // selected constraint, including configured forces and aligned views.
        let versions = self
            .dependencies()
            .iter()
            .map(Dependency::module_version_constraint)
            .collect();
        let cached_only = self.inputs.filter.is_some() || self.inputs.map_dependencies.is_some();
        let graph =
            ResolutionGraph::try_build(self, self.processed_roots(), &versions, cached_only)?;
        if graph.roots.len() != self.root_dependencies().len()
            || graph.nodes.iter().any(|node| {
                node.error.is_some() || !graph.selected.contains_key(&node.dependency.module)
            })
        {
            return None;
        }
        Some(graph)
    }

    fn selection_source(&self, module: &Module) -> SelectionSource {
        if let Some(forced) = forced_version(&self.state.force_versions, module) {
            if forced_version(self.inputs.force_versions(), module) == Some(forced) {
                SelectionSource::ConfiguredForce
            } else {
                SelectionSource::Rule
            }
        } else if self.state.alignment_versions.contains_key(module) {
            SelectionSource::Alignment
        } else {
            SelectionSource::Reconciled
        }
    }
}

impl ResolutionGraph {
    pub(super) fn build(
        resolution: &Resolution,
        roots: Vec<ExpandedDependency>,
        reconciled: &HashMap<Module, VersionConstraint>,
    ) -> Self {
        Self::try_build(resolution, roots, reconciled, false)
            .expect("unrestricted graph expansion can compute cache misses")
    }

    fn try_build(
        resolution: &Resolution,
        roots: Vec<ExpandedDependency>,
        reconciled: &HashMap<Module, VersionConstraint>,
        cached_only: bool,
    ) -> Option<Self> {
        let mut nodes = Vec::new();
        let mut ids = HashMap::new();
        let mut selected = BTreeMap::new();
        // Expand each selected context once in first-discovery order. Edges
        // retain distinct pre-reconciliation requests even if their targets coincide.
        let mut edge = |input: &ExpandedDependency, requester, nodes: &mut Vec<DependencyNode>| {
            let requested = input.dependency.clone();
            let (declared_version, management) = match &input.evidence {
                Some(evidence) => (evidence.declared.clone(), evidence.management.clone()),
                None => (requested.version_constraint.clone(), None),
            };
            let mut effective = requested.clone();
            if let Some(constraint) = reconciled.get(&requested.module) {
                effective.version_constraint = constraint.clone();
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    selected.entry(requested.module.clone())
                    && let Some((_, project)) = resolution
                        .project_cache()
                        .get(&effective.module_version_constraint())
                {
                    entry.insert(SelectedModule {
                        constraint: constraint.clone(),
                        version: project.actual_version_or_version().clone(),
                        version_scheme: version_scheme(project),
                        source: resolution.selection_source(&requested.module),
                    });
                }
            }
            let target = *ids.entry(effective).or_insert_with_key(|dep| {
                let id = NodeId(nodes.len());
                nodes.push(DependencyNode {
                    dependency: dep.clone(),
                    children: Vec::new(),
                    error: None,
                });
                id
            });
            let selection = selected.get(&requested.module);
            let constraint = &requested.version_constraint;
            let requested_version_scheme = match selection {
                Some(s) if s.constraint == *constraint => s.version_scheme.clone(),
                _ => resolution
                    .project_cache()
                    .get(&requested.module_version_constraint())
                    .and_then(|(_, project)| version_scheme(project)),
            };
            DependencyEdge {
                declared_version,
                management,
                requester,
                target,
                satisfaction: satisfaction(constraint, selection),
                requested_version_scheme,
                requested,
            }
        };

        let roots = roots
            .iter()
            .enumerate()
            .map(|(index, dep)| edge(dep, Requester::Root(index), &mut nodes))
            .collect();
        let mut index = 0;
        while index < nodes.len() {
            let dep = &nodes[index].dependency;
            if reconciled.contains_key(&dep.module) {
                let expansion = if cached_only {
                    Ok(resolution.cached_expansion(dep)?)
                } else {
                    resolution.expand(dep)
                };
                match expansion {
                    Ok(children) => {
                        nodes[index].children = children
                            .iter()
                            .map(|child| {
                                edge(child, Requester::Dependency(NodeId(index)), &mut nodes)
                            })
                            .collect();
                    }
                    Err(error) => nodes[index].error = Some(error),
                }
            }
            index += 1;
        }
        Some(Self {
            roots,
            nodes,
            selected,
        })
    }

    /// Effective requests in root occurrence order, before version reconciliation.
    #[must_use]
    pub fn roots(&self) -> &[DependencyEdge] {
        &self.roots
    }

    /// Returns the node for a target or requester ID from this graph.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&DependencyNode> {
        self.nodes.get(id.0)
    }

    /// Each effective dependency context once, in breadth-first discovery order.
    pub fn nodes(&self) -> impl Iterator<Item = &DependencyNode> {
        self.nodes.iter()
    }

    /// All selected modules, including those with no evictions, in module order.
    #[must_use]
    pub fn selected_modules(&self) -> &BTreeMap<Module, SelectedModule> {
        &self.selected
    }

    /// Root occurrences followed by child requests, in parent discovery order.
    pub fn edges(&self) -> impl Iterator<Item = &DependencyEdge> {
        self.roots
            .iter()
            .chain(self.nodes.iter().flat_map(|node| &node.children))
    }

    /// Requests whose constraints are demonstrably unsatisfied. Apply any
    /// caller-specific compatibility and explicit-force policy separately.
    pub fn evictions(&self) -> impl Iterator<Item = &DependencyEdge> {
        self.edges()
            .filter(|edge| edge.satisfaction == Satisfaction::Unsatisfied)
    }

    /// Lazily enumerates simple paths to `module` in depth-first root order.
    /// A cycle remains visible in [`Self::edges`] but cannot repeat a node on
    /// one path. Use `take` if only a few examples are needed on a large graph.
    pub fn paths_to(&self, module: &Module) -> impl Iterator<Item = Vec<&DependencyEdge>> {
        // Prune unrelated branches first. Enumerating all paths just to
        // discover that a target is absent can be exponential on a DAG.
        let mut parents = vec![Vec::new(); self.nodes.len()];
        let mut pending = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if node.dependency.module == *module {
                pending.push(NodeId(index));
            }
            for child in &node.children {
                parents[child.target.0].push(NodeId(index));
            }
        }
        let mut reachable = HashSet::new();
        while let Some(id) = pending.pop() {
            if reachable.insert(id) {
                pending.extend(parents[id.0].iter().copied());
            }
        }

        let module = module.clone();
        let mut stack = vec![self.roots.iter()];
        let mut path: Vec<&DependencyEdge> = Vec::new();
        let mut active = HashSet::new();
        std::iter::from_fn(move || {
            loop {
                if let Some(edge) = stack.last_mut()?.next() {
                    if !reachable.contains(&edge.target) || !active.insert(edge.target) {
                        continue;
                    }
                    path.push(edge);
                    stack.push(self.nodes[edge.target.0].children.iter());
                    if edge.requested.module == module {
                        return Some(path.clone());
                    }
                } else {
                    stack.pop();
                    active.remove(&path.pop()?.target);
                }
            }
        })
    }
}

fn version_scheme(project: &Project) -> Option<String> {
    let (_, raw) = project
        .properties
        .iter()
        .rev()
        .find(|(name, _)| name == "info.versionScheme")?;
    let properties = project_properties(project);
    let scheme = apply_substitution(raw, &LayeredProperties::new(vec![&properties]), true);
    (!scheme.is_empty()).then_some(scheme)
}

fn satisfaction(request: &VersionConstraint, selection: Option<&SelectedModule>) -> Satisfaction {
    let Some(selected) = selection else {
        return Satisfaction::Unknown;
    };
    let satisfied = if request.as_str().is_empty() || request.as_str() == selected.version.as_str()
    {
        true
    } else if request.latest().is_some() {
        if request != &selected.constraint {
            return Satisfaction::Unknown;
        }
        true
    } else if *request.interval() != VersionInterval::zero() {
        request.interval().contains(&selected.version)
    } else {
        request.preferred() == Some(&selected.version)
    };
    if satisfied {
        Satisfaction::Satisfied
    } else {
        Satisfaction::Unsatisfied
    }
}
