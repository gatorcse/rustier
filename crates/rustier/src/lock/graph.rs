use super::{Coordinate, FORMAT_VERSION, LockError, PublicationSpec, label, nonempty};
use crate::core::{
    ActivationOs, DependencyEdge, ManagementSource, Satisfaction, SelectedModule, SelectionSource,
};
use crate::{BomDependency, Resolution, Version, VersionConstraint};
use std::collections::BTreeMap;

/// Index in [`LockedResolution::selections`], local to one graph.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModuleId(pub usize);

/// Index in [`LockedResolution::nodes`], local to one graph.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct NodeId(pub usize);

/// Profile inputs used for this solve. Arbitrary properties and callbacks
/// are intentionally excluded. This is not a cache invalidation key.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Environment {
    pub os: ActivationOs,
    pub jdk: Option<String>,
    pub profiles: Option<BTreeMap<String, bool>>,
    pub default_configuration: String,
}

/// One version decision, shared by all path contexts for this module.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Selection {
    pub module: Coordinate,
    pub constraint: String,
    pub version: String,
    pub version_scheme: Option<String>,
    pub source: SelectionSource,
}

/// A configured BOM import that supplied a version.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Bom {
    pub module: Coordinate,
    pub constraint: String,
    pub configuration: String,
    pub force_override_versions: bool,
}

impl From<&BomDependency> for Bom {
    fn from(bom: &BomDependency) -> Self {
        Self {
            module: (&bom.module).into(),
            constraint: bom.version_constraint.as_str().into(),
            configuration: bom.config.as_str().into(),
            force_override_versions: bom.force_override_versions,
        }
    }
}

/// The original supplier is unknown for merged project and inherited overrides.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ManagementOrigin {
    GlobalBom(Bom),
    RootBom(Bom),
    Project,
    InheritedOverride,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Management {
    pub constraint: String,
    pub origin: ManagementOrigin,
}

/// An incoming request. The containing root list or parent node identifies
/// the requester. The target carries the effective dependency context.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Edge {
    pub target: NodeId,
    pub declared_version: String,
    pub management: Option<Box<Management>>,
    pub requested_version: String,
    pub requested_version_scheme: Option<String>,
    pub satisfaction: Satisfaction,
}

/// One effective path context. Distinct nodes can share a module and
/// version but have different children. Edges may point back to this node.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Node {
    pub selection: ModuleId,
    pub configuration: String,
    pub publication: PublicationSpec,
    pub exclusions: Vec<Exclusion>,
    pub transitive: bool,
    pub optional: Option<bool>,
    pub children: Vec<Edge>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Exclusion {
    pub organization: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
struct GraphData {
    format: u32,
    environment: Environment,
    selections: Vec<Selection>,
    roots: Vec<Edge>,
    nodes: Vec<Node>,
}

/// A validated external graph captured from an independent resolution or aligned view.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "GraphData"))]
pub struct LockedResolution(GraphData);

impl LockedResolution {
    /// Capture in memory without fetching, hashing files or running user callbacks.
    pub fn capture(resolution: &Resolution) -> Result<Self, LockError> {
        let graph = resolution
            .completed_graph()
            .ok_or(LockError::IncompleteResolution)?;
        let inputs = resolution.inputs();
        let environment = Environment {
            os: inputs.os_info().clone(),
            jdk: inputs.jdk_version().map(|v| v.as_str().into()),
            profiles: inputs.user_activations().cloned(),
            default_configuration: inputs.default_configuration().as_str().into(),
        };
        let mut selections = Vec::new();
        let mut modules = BTreeMap::new();
        for (module, selection) in graph.selected_modules() {
            modules.insert(module, ModuleId(selections.len()));
            selections.push(Selection {
                module: module.into(),
                constraint: selection.constraint.as_str().into(),
                version: selection.version.as_str().into(),
                version_scheme: selection.version_scheme.clone(),
                source: selection.source,
            });
        }

        let roots = graph
            .roots()
            .iter()
            .map(Edge::capture)
            .collect::<Result<_, _>>()?;
        let mut nodes = Vec::with_capacity(graph.nodes().size_hint().0);
        for node in graph.nodes() {
            let dep = &node.dependency;
            let exclusions = dep
                .minimized_exclusions
                .to_set()
                .into_iter()
                .map(|(org, name)| Exclusion {
                    organization: org.as_str().into(),
                    name: name.as_str().into(),
                })
                .collect();
            nodes.push(Node {
                selection: modules[&dep.module],
                configuration: dep.configuration.as_str().into(),
                publication: (&dep.publication).into(),
                exclusions,
                transitive: dep.transitive,
                optional: dep.optional,
                children: node
                    .children
                    .iter()
                    .map(Edge::capture)
                    .collect::<Result<_, _>>()?,
            });
        }
        GraphData {
            format: FORMAT_VERSION,
            environment,
            selections,
            roots,
            nodes,
        }
        .try_into()
    }

    #[must_use]
    pub fn environment(&self) -> &Environment {
        &self.0.environment
    }

    /// Each selected module once, in module order.
    #[must_use]
    pub fn selections(&self) -> &[Selection] {
        &self.0.selections
    }

    /// Original root order, including repeated occurrences.
    #[must_use]
    pub fn roots(&self) -> &[Edge] {
        &self.0.roots
    }

    /// Breadth-first discovery order. Index by [`NodeId`].
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.0.nodes
    }
}

impl Edge {
    fn capture(edge: &DependencyEdge) -> Result<Self, LockError> {
        let management = if let Some(value) = &edge.management {
            let origin = match &value.source {
                ManagementSource::GlobalBom(bom) => {
                    ManagementOrigin::GlobalBom(bom.as_ref().into())
                }
                ManagementSource::RootBom(bom) => ManagementOrigin::RootBom(bom.as_ref().into()),
                ManagementSource::Project => ManagementOrigin::Project,
                ManagementSource::InheritedOverride => ManagementOrigin::InheritedOverride,
                _ => return Err(LockError::Invalid("unknown management source")),
            };
            Some(Box::new(Management {
                constraint: value.constraint.as_str().into(),
                origin,
            }))
        } else {
            None
        };
        Ok(Self {
            target: NodeId(edge.target.index()),
            declared_version: edge.declared_version.as_str().into(),
            management,
            requested_version: edge.requested.version_constraint.as_str().into(),
            requested_version_scheme: edge.requested_version_scheme.clone(),
            satisfaction: edge.satisfaction,
        })
    }
}

impl TryFrom<GraphData> for LockedResolution {
    type Error = LockError;

    fn try_from(data: GraphData) -> Result<Self, LockError> {
        if data.format != FORMAT_VERSION {
            return Err(LockError::UnsupportedVersion(data.format));
        }
        let env = &data.environment;
        label(&env.default_configuration)?;
        for value in [&env.os.arch, &env.os.name, &env.os.version, &env.jdk]
            .into_iter()
            .flatten()
            .chain(&env.os.families)
            .chain(env.profiles.iter().flat_map(|profiles| profiles.keys()))
        {
            label(value)?;
        }
        let mut selected = Vec::with_capacity(data.selections.len());
        let mut last = None;
        for selection in &data.selections {
            let module = selection.module.to_module()?;
            if last.as_ref().is_some_and(|prior| prior >= &module) {
                return Err(LockError::Invalid("duplicate or unordered module"));
            }
            last = Some(module);
            nonempty(&selection.version)?;
            label(&selection.constraint)?;
            if let Some(scheme) = &selection.version_scheme {
                label(scheme)?;
            }
            selected.push(SelectedModule {
                version: Version::new(&selection.version),
                constraint: VersionConstraint::new(&selection.constraint),
                version_scheme: selection.version_scheme.clone(),
                source: selection.source,
            });
        }
        // Check discovery order and reachability in one linear pass. Cycles
        // can only refer back to nodes that have already been discovered.
        let mut discovered = 0;
        let mut used = vec![false; selected.len()];
        for (parent, edges) in std::iter::once((None, &data.roots)).chain(
            data.nodes
                .iter()
                .enumerate()
                .map(|(i, n)| (Some(i), &n.children)),
        ) {
            if let Some(index) = parent {
                if index >= discovered {
                    return Err(LockError::Invalid("unreachable node"));
                }
                let node = &data.nodes[index];
                if !node.transitive && !edges.is_empty() {
                    return Err(LockError::Invalid("intransitive node has children"));
                }
                node.publication.validate()?;
                label(&node.configuration)?;
                for exclusion in &node.exclusions {
                    label(&exclusion.organization)?;
                    label(&exclusion.name)?;
                }
            }
            for edge in edges {
                let id = edge.target.0;
                let node = data
                    .nodes
                    .get(id)
                    .ok_or(LockError::Invalid("missing target"))?;
                if id > discovered {
                    return Err(LockError::Invalid("invalid node order"));
                }
                if id == discovered {
                    discovered += 1;
                }
                let selection = selected
                    .get(node.selection.0)
                    .ok_or(LockError::Invalid("missing selection"))?;
                used[node.selection.0] = true;
                edge.validate(parent.is_none(), selection)?;
            }
        }
        if used.contains(&false) {
            return Err(LockError::Invalid("unused selection"));
        }
        Ok(Self(data))
    }
}

impl Edge {
    fn validate(&self, root: bool, selection: &SelectedModule) -> Result<(), LockError> {
        label(&self.declared_version)?;
        label(&self.requested_version)?;
        if let Some(scheme) = &self.requested_version_scheme {
            label(scheme)?;
        }
        if let Some(managed) = &self.management {
            label(&managed.constraint)?;
            match &managed.origin {
                ManagementOrigin::GlobalBom(bom) | ManagementOrigin::RootBom(bom) if root => {
                    bom.module.to_module()?;
                    nonempty(&bom.constraint)?;
                    label(&bom.configuration)?;
                    let forced = matches!(managed.origin, ManagementOrigin::RootBom(_))
                        && bom.force_override_versions;
                    if (!forced && !self.declared_version.is_empty())
                        || managed.constraint != self.requested_version
                    {
                        return Err(LockError::Invalid("inconsistent BOM version"));
                    }
                }
                ManagementOrigin::Project | ManagementOrigin::InheritedOverride if !root => {}
                _ => return Err(LockError::Invalid("invalid management origin")),
            }
        } else if root && self.declared_version != self.requested_version {
            return Err(LockError::Invalid("unexplained root version"));
        }
        if selection.satisfaction(&VersionConstraint::new(&self.requested_version))
            != self.satisfaction
        {
            return Err(LockError::Invalid("inconsistent satisfaction"));
        }
        Ok(())
    }
}
