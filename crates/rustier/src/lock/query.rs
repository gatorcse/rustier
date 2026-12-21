use std::iter::Enumerate;
use std::slice;

use super::{
    Coordinate, Edge, LockedFetch, LockedPublication, LockedResolution, ModuleId, Node, NodeId,
    PublicationId, Selection,
};
use crate::Module;
use crate::core::Satisfaction;

/// A request's position in a particular captured graph.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Requester {
    /// Zero-based root occurrence, including repeated roots.
    Root(usize),
    /// Zero-based child occurrence within the exact parent context.
    Dependency { parent: NodeId, child_index: usize },
}

/// A historical request joined to its target context and selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request<'a> {
    pub requester: Requester,
    pub edge: &'a Edge,
    pub target: &'a Node,
    pub selection: &'a Selection,
}

/// One publication in the original request order, including omissions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublicationRef<'a> {
    pub id: PublicationId,
    pub record: &'a LockedPublication,
    pub selection: &'a Selection,
}

/// Limits on the depth-first walk after a linear reachability pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PathLimits {
    /// Number of paths retained. Zero counts paths without storing them.
    pub max_paths: usize,
    /// Number of candidate edges inspected, including cycles and pruned edges.
    pub max_steps: usize,
}

/// Historical evidence for one module. An absent module has no selection.
#[derive(Debug, Eq, PartialEq)]
pub struct Explanation<'a> {
    pub selection: Option<&'a Selection>,
    pub paths: Vec<Vec<Request<'a>>>,
    /// Paths encountered after the output limit, a lower bound if the walk stopped early.
    pub omitted: usize,
    /// More candidates remained when the step budget ran out.
    pub step_limit_hit: bool,
}

impl LockedResolution {
    fn module_id(&self, module: &Module) -> Option<ModuleId> {
        let coordinate = Coordinate::from(module);
        self.selections()
            .binary_search_by(|s| s.module.cmp(&coordinate))
            .ok()
            .map(ModuleId)
    }

    /// Look up the historical selection by module, including its attributes.
    #[must_use]
    pub fn selection(&self, module: &Module) -> Option<&Selection> {
        self.module_id(module).map(|id| &self.selections()[id.0])
    }

    /// Resolve an ID within this graph.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes().get(id.0)
    }

    fn request<'a>(
        &'a self,
        parent: Option<NodeId>,
        position: usize,
        edge: &'a Edge,
    ) -> Request<'a> {
        let target = &self.nodes()[edge.target.0];
        Request {
            requester: match parent {
                Some(parent) => Requester::Dependency {
                    parent,
                    child_index: position,
                },
                None => Requester::Root(position),
            },
            edge,
            target,
            selection: &self.selections()[target.selection.0],
        }
    }

    pub(super) fn requests(&self, parent: Option<NodeId>) -> impl Iterator<Item = Request<'_>> {
        let edges = match parent {
            Some(id) => self.nodes()[id.0].children.as_slice(),
            None => self.roots(),
        };
        edges
            .iter()
            .enumerate()
            .map(move |(position, edge)| self.request(parent, position, edge))
    }

    /// Roots first, then the children of each context in discovery order.
    pub fn edges(&self) -> impl Iterator<Item = Request<'_>> {
        self.requests(None)
            .chain((0..self.nodes().len()).flat_map(|i| self.requests(Some(NodeId(i)))))
    }

    /// All incoming occurrences for a module, including roots and cycle edges.
    pub fn requests_for<'a>(
        &'a self,
        module: &Module,
    ) -> impl Iterator<Item = Request<'a>> + use<'a> {
        let target = self.module_id(module);
        self.edges()
            .filter(move |r| Some(r.target.selection) == target)
    }

    /// Effective requests known to be unsatisfied at capture time.
    pub fn evictions(&self) -> impl Iterator<Item = Request<'_>> {
        self.edges()
            .filter(|r| r.edge.satisfaction == Satisfaction::Unsatisfied)
    }

    /// Lazily enumerate simple paths in depth-first root order. Each step
    /// includes the exact incoming request. Use [`Self::explain`] to bound work.
    pub fn paths_to<'a>(
        &'a self,
        module: &Module,
    ) -> impl Iterator<Item = Vec<Request<'a>>> + use<'a> {
        let mut walk = self.module_id(module).map(|id| Walk::new(self, id, None));
        std::iter::from_fn(move || walk.as_mut()?.next_match().map(<[_]>::to_vec))
    }

    /// Explain a selection without consulting metadata or applying current policies.
    #[must_use]
    pub fn explain(&self, module: &Module, limits: PathLimits) -> Explanation<'_> {
        let mut result = Explanation {
            selection: None,
            paths: Vec::new(),
            omitted: 0,
            step_limit_hit: false,
        };
        let Some(id) = self.module_id(module) else {
            return result;
        };
        result.selection = Some(&self.selections()[id.0]);
        let mut walk = Walk::new(self, id, Some(limits.max_steps));
        while let Some(path) = walk.next_match() {
            if result.paths.len() < limits.max_paths {
                result.paths.push(path.to_vec());
            } else {
                result.omitted += 1;
            }
        }
        result.step_limit_hit = walk.truncated;
        result
    }
}

impl LockedFetch {
    /// Resolve a request or sibling parent ID within this fetch.
    #[must_use]
    pub fn publication(&self, id: PublicationId) -> Option<PublicationRef<'_>> {
        let record = self.publications().get(id.0)?;
        Some(PublicationRef {
            id,
            record,
            selection: &self.resolution().selections()[record.selection.0],
        })
    }

    /// All publication occurrences for this module in the original order.
    pub fn publications_for<'a>(
        &'a self,
        module: &Module,
    ) -> impl Iterator<Item = PublicationRef<'a>> + use<'a> {
        let target = self.resolution().module_id(module);
        self.publication_refs()
            .filter(move |item| Some(item.record.selection) == target)
    }

    pub(super) fn publication_refs(&self) -> impl Iterator<Item = PublicationRef<'_>> {
        self.publications()
            .iter()
            .enumerate()
            .map(|(i, record)| PublicationRef {
                id: PublicationId(i),
                record,
                selection: &self.resolution().selections()[record.selection.0],
            })
    }
}

// The stack is explicit so deeply nested metadata cannot consume the call stack.
// Only the current path is marked active. A shared node can occur on many paths.
struct Walk<'a> {
    graph: &'a LockedResolution,
    target: ModuleId,
    reachable: Vec<bool>,
    active: Vec<bool>,
    path: Vec<Request<'a>>,
    stack: Vec<Enumerate<slice::Iter<'a, Edge>>>,
    remaining: Option<usize>,
    truncated: bool,
}

impl<'a> Walk<'a> {
    fn new(graph: &'a LockedResolution, target: ModuleId, remaining: Option<usize>) -> Self {
        let nodes = graph.nodes();
        let mut parents = vec![Vec::new(); nodes.len()];
        let mut pending = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            if node.selection == target {
                pending.push(i);
            }
            for child in &node.children {
                parents[child.target.0].push(i);
            }
        }
        let mut reachable = vec![false; nodes.len()];
        while let Some(i) = pending.pop() {
            if !reachable[i] {
                reachable[i] = true;
                pending.extend_from_slice(&parents[i]);
            }
        }
        Self {
            graph,
            target,
            reachable,
            active: vec![false; nodes.len()],
            path: Vec::new(),
            stack: vec![graph.roots().iter().enumerate()],
            remaining,
            truncated: false,
        }
    }

    fn next_match(&mut self) -> Option<&[Request<'a>]> {
        loop {
            let Some((index, edge)) = self.stack.last_mut()?.next() else {
                self.stack.pop();
                self.active[self.path.pop()?.edge.target.0] = false;
                continue;
            };
            if let Some(steps) = &mut self.remaining {
                if *steps == 0 {
                    self.truncated = true;
                    return None;
                }
                *steps -= 1;
            }
            let id = edge.target.0;
            if !self.reachable[id] || self.active[id] {
                continue;
            }
            self.active[id] = true;
            let parent = self.path.last().map(|r| r.edge.target);
            let request = self.graph.request(parent, index, edge);
            self.path.push(request);
            // Match ResolutionGraph::paths_to. A later request for the same
            // module can reach a different context with different evidence.
            self.stack.push(request.target.children.iter().enumerate());
            if request.target.selection == self.target {
                return Some(&self.path);
            }
        }
    }
}
