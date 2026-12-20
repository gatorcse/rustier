use std::collections::{BTreeMap, VecDeque};

use super::{
    Coordinate, Environment, Exclusion, LockedFetch, LockedResolution, NodeId, PublicationRef,
    PublicationSpec, Request, Selection,
};

/// A change from the receiver of `diff` to the supplied newer snapshot.
/// IDs and positions on each side belong to that side's graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change<T> {
    Added(T),
    Removed(T),
    Changed { before: T, after: T },
}

/// Recorded environment inputs on either side of a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnvironmentChange<'a> {
    pub before: &'a Environment,
    pub after: &'a Environment,
}

/// Historical differences within one external resolution group.
#[derive(Debug, PartialEq, Eq)]
pub struct ResolutionDiff<'a> {
    pub environment: Option<EnvironmentChange<'a>>,
    /// Includes changes to selection reasons, constraints and schemes.
    pub selections: Vec<Change<&'a Selection>>,
    /// Contextual request evidence and ordering, independent of selection changes.
    pub requests: Vec<Change<Request<'a>>>,
}

impl ResolutionDiff<'_> {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.environment.is_none() && self.selections.is_empty() && self.requests.is_empty()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct FetchDiff<'a> {
    pub resolution: ResolutionDiff<'a>,
    /// Includes source changes, optional outcomes, sibling association and relative order.
    pub publications: Vec<Change<PublicationRef<'a>>>,
}

impl FetchDiff<'_> {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.resolution.is_empty() && self.publications.is_empty()
    }
}

impl LockedResolution {
    /// Compare external graph evidence without traversing every possible path.
    /// A different exclusion, configuration, publication or transitivity creates
    /// a distinct context and therefore a removal and an addition.
    #[must_use]
    pub fn diff<'a>(&'a self, newer: &'a Self) -> ResolutionDiff<'a> {
        let environment =
            (self.environment() != newer.environment()).then_some(EnvironmentChange {
                before: self.environment(),
                after: newer.environment(),
            });
        let selections = compare(
            self.selections().iter().map(|s| (&s.module, s)),
            newer.selections().iter().map(|s| (&s.module, s)),
            |a, b, _| a == b,
        );
        let old_contexts = contexts(self);
        let new_contexts = contexts(newer);
        let requests = compare(
            ordered_requests(self, &old_contexts),
            ordered_requests(newer, &new_contexts),
            |a, b, _| {
                // Local target IDs have already been replaced by context keys.
                let (a, b) = (a.edge, b.edge);
                a.declared_version == b.declared_version
                    && a.management == b.management
                    && a.requested_version == b.requested_version
                    && a.requested_version_scheme == b.requested_version_scheme
                    && a.satisfaction == b.satisfaction
            },
        );
        ResolutionDiff {
            environment,
            selections,
            requests,
        }
    }
}

impl LockedFetch {
    /// Compare the graph and all logical publication occurrences, including
    /// omissions. File contents are outside the captured evidence.
    #[must_use]
    pub fn diff<'a>(&'a self, newer: &'a Self) -> FetchDiff<'a> {
        let publications = compare(
            self.publication_refs()
                .map(|p| ((&p.selection.module, &p.record.publication), p)),
            newer
                .publication_refs()
                .map(|p| ((&p.selection.module, &p.record.publication), p)),
            |a, b, matched| {
                let (a, b) = (a.record, b.record);
                let same_parent = match (a.parent, b.parent) {
                    (None, None) => true,
                    (Some(old), Some(new)) => matched[old.0] == Some(new.0),
                    _ => false,
                };
                same_parent
                    && a.file_version == b.file_version
                    && a.source == b.source
                    && a.optional == b.optional
                    && a.outcome == b.outcome
            },
        );
        FetchDiff {
            resolution: self.resolution().diff(newer.resolution()),
            publications,
        }
    }
}

// Version decisions are reported once in selections. Use only contextual
// identity here, so a bump does not invalidate every incoming and outgoing edge.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Context<'a> {
    module: &'a Coordinate,
    configuration: &'a str,
    publication: &'a PublicationSpec,
    exclusions: &'a [Exclusion],
    transitive: bool,
    optional: Option<bool>,
    occurrence: usize,
}

fn contexts(graph: &LockedResolution) -> Vec<Context<'_>> {
    let mut counts = BTreeMap::new();
    graph
        .nodes()
        .iter()
        .map(|node| {
            let mut key = Context {
                module: &graph.selections()[node.selection.0].module,
                configuration: &node.configuration,
                publication: &node.publication,
                exclusions: &node.exclusions,
                transitive: node.transitive,
                optional: node.optional,
                occurrence: 0,
            };
            // The portable format can contain distinct nodes with the same
            // visible settings. Keep these separate in discovery order.
            let count = counts.entry(key).or_insert(0);
            key.occurrence = *count;
            *count += 1;
            key
        })
        .collect()
}

// Sort the parent groups only. Each individual child list retains its order.
fn ordered_requests<'a, 'k>(
    graph: &'a LockedResolution,
    keys: &'k [Context<'a>],
) -> impl Iterator<Item = ((Option<&'k Context<'a>>, &'k Context<'a>), Request<'a>)> {
    let mut parents: Vec<_> = (0..keys.len()).collect();
    parents.sort_unstable_by_key(|&i| &keys[i]);
    std::iter::once(None)
        .chain(parents.into_iter().map(Some))
        .flat_map(move |parent| {
            graph.requests(parent.map(NodeId)).map(move |request| {
                (
                    (parent.map(|i| &keys[i]), &keys[request.edge.target.0]),
                    request,
                )
            })
        })
}

// Pair equal keys in occurrence order. Exclude additions, removals and
// content edits before finding the smallest set of additional moves.
// Emit removals and changes in old order, followed by additions in new order.
fn compare<K: Ord, T: Copy>(
    before: impl Iterator<Item = (K, T)>,
    after: impl Iterator<Item = (K, T)>,
    equal: impl Fn(T, T, &[Option<usize>]) -> bool,
) -> Vec<Change<T>> {
    let mut positions: BTreeMap<K, VecDeque<usize>> = BTreeMap::new();
    let mut new = Vec::new();
    for (key, value) in after {
        positions.entry(key).or_default().push_back(new.len());
        new.push(value);
    }
    let mut old = Vec::new();
    let mut matched = Vec::new();
    let mut added = vec![true; new.len()];
    for (key, value) in before {
        let index = positions.get_mut(&key).and_then(VecDeque::pop_front);
        if let Some(i) = index {
            added[i] = false;
        }
        old.push(value);
        matched.push(index);
    }

    let candidates = matched.iter().enumerate().filter_map(|(i, &index)| {
        let j = index?;
        equal(old[i], new[j], &matched).then_some((i, j))
    });
    let stable = in_order(old.len(), candidates);
    let mut changes = Vec::new();
    for (i, before) in old.into_iter().enumerate() {
        match matched[i] {
            None => changes.push(Change::Removed(before)),
            Some(j) if !stable[i] => changes.push(Change::Changed {
                before,
                after: new[j],
            }),
            Some(_) => {}
        }
    }
    for (value, added) in new.into_iter().zip(added) {
        if added {
            changes.push(Change::Added(value));
        }
    }
    changes
}

// Longest increasing subsequence of new positions in old order. For each
// length, remember the smallest ending position and the old index that
// achieved it. Predecessors reconstruct one deterministic maximal subsequence.
fn in_order(len: usize, pairs: impl Iterator<Item = (usize, usize)>) -> Vec<bool> {
    let mut tails: Vec<(usize, usize)> = Vec::new();
    let mut previous = vec![None; len];
    for (old, new) in pairs {
        let slot = tails.partition_point(|&(_, end)| end < new);
        if slot > 0 {
            previous[old] = Some(tails[slot - 1].0);
        }
        if slot == tails.len() {
            tails.push((old, new));
        } else {
            tails[slot] = (old, new);
        }
    }
    let mut stable = vec![false; len];
    let mut cursor = tails.last().map(|&(old, _)| old);
    while let Some(old) = cursor {
        stable[old] = true;
        cursor = previous[old];
    }
    stable
}
