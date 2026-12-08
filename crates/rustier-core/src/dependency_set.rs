use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use crate::definitions::Module;
use crate::dependency::Dependency;

#[derive(Clone, Debug, Default)]
struct ExclusionSubsetGroup {
    required: BTreeMap<usize, HashSet<Dependency>>,
    children: HashMap<Dependency, HashSet<Dependency>>,
    parents: HashMap<Dependency, Dependency>,
}

impl ExclusionSubsetGroup {
    fn size(&self) -> usize {
        self.parents.len() + self.children.len()
    }

    fn contains(&self, dep: &Dependency) -> bool {
        self.parents.contains_key(dep) || self.children.contains_key(dep)
    }

    fn covers(&self, dep: &Dependency) -> bool {
        if self.contains(dep) {
            return true;
        }
        let n = dep.minimized_exclusions.size();
        self.required
            .range(..=n)
            .flat_map(|(_, bucket)| bucket.iter())
            .any(|s0| s0.minimized_exclusions.subset_of(&dep.minimized_exclusions))
    }

    fn force_add(&mut self, dep: Dependency) {
        let n = dep.minimized_exclusions.size();
        let subset_opt = self
            .required
            .range(..=n)
            .flat_map(|(_, bucket)| bucket.iter())
            .find(|s0| s0.minimized_exclusions.subset_of(&dep.minimized_exclusions))
            .cloned();

        match subset_opt {
            None => {
                let supersets: Vec<(usize, Dependency)> = self
                    .required
                    .range(n..)
                    .flat_map(|(&sup_n, bucket)| {
                        bucket
                            .iter()
                            .filter(|s0| {
                                dep.minimized_exclusions.subset_of(&s0.minimized_exclusions)
                            })
                            .map(move |s0| (sup_n, s0.clone()))
                    })
                    .collect();

                let mut new_children: HashSet<Dependency> = HashSet::new();
                for (sup_n, sup) in supersets {
                    let remove_bucket = if let Some(bucket) = self.required.get_mut(&sup_n) {
                        bucket.remove(&sup);
                        bucket.is_empty()
                    } else {
                        false
                    };
                    if remove_bucket {
                        self.required.remove(&sup_n);
                    }
                    if let Some(old_children) = self.children.remove(&sup) {
                        for child in old_children {
                            self.parents.insert(child.clone(), dep.clone());
                            new_children.insert(child);
                        }
                    }
                    self.parents.insert(sup.clone(), dep.clone());
                    new_children.insert(sup);
                }

                self.required.entry(n).or_default().insert(dep.clone());
                self.children.insert(dep, new_children);
            }
            Some(subset) => {
                self.children
                    .entry(subset.clone())
                    .or_default()
                    .insert(dep.clone());
                self.parents.insert(dep, subset);
            }
        }
    }

    fn add(&mut self, dep: Dependency) {
        if !self.contains(&dep) {
            self.force_add(dep);
        }
    }

    fn remove(&mut self, dep: &Dependency) {
        if let Some(orphans) = self.children.remove(dep) {
            let n = dep.minimized_exclusions.size();
            let remove_bucket = if let Some(bucket) = self.required.get_mut(&n) {
                bucket.remove(dep);
                bucket.is_empty()
            } else {
                false
            };
            if remove_bucket {
                self.required.remove(&n);
            }
            for orphan in &orphans {
                self.parents.remove(orphan);
            }
            for orphan in orphans {
                self.force_add(orphan);
            }
        } else if let Some(parent) = self.parents.remove(dep)
            && let Some(siblings) = self.children.get_mut(&parent)
        {
            siblings.remove(dep);
        }
    }
}

/// Set of active dependencies that tracks and minimizes redundant exclusion variants.
///
/// Two [`Dependency`] values with identical coordinates, scope, attributes, BOMs, and
/// overrides are grouped under `dep.clear_exclusions()`, keeping minimal-exclusion
/// representatives in [`DependencySet::minimized_set`].
#[derive(Clone, Default)]
pub struct DependencySet {
    set: HashSet<Dependency>,
    grouped: HashMap<Dependency, ExclusionSubsetGroup>,
}

impl DependencySet {
    /// Creates an empty [`DependencySet`].
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Returns the full set of dependencies in this set.
    #[must_use]
    pub fn set(&self) -> &HashSet<Dependency> {
        &self.set
    }

    /// Returns a minimized set of representative dependencies (those whose exclusion
    /// sets are not strict supersets of another dependency in the same group).
    #[must_use]
    pub fn minimized_set(&self) -> HashSet<Dependency> {
        self.grouped
            .values()
            .flat_map(|group| group.children.keys().cloned())
            .collect()
    }

    /// Returns `true` if `dependency` is in this set.
    #[must_use]
    pub fn contains(&self, dependency: &Dependency) -> bool {
        let key = dependency.clone().clear_exclusions();
        self.grouped
            .get(&key)
            .is_some_and(|group| group.contains(dependency))
    }

    /// Returns `true` if `dependency` is in this set or covered by an existing
    /// dependency in the same group with a subset of its exclusions.
    #[must_use]
    pub fn covers(&self, dependency: &Dependency) -> bool {
        let key = dependency.clone().clear_exclusions();
        self.grouped
            .get(&key)
            .is_some_and(|group| group.covers(dependency))
    }

    /// Returns `true` if any group belongs to `module`.
    #[must_use]
    pub fn contains_module(&self, module: &Module) -> bool {
        self.grouped.keys().any(|d| &d.module == module)
    }

    /// Returns a new [`DependencySet`] with `dependency` added.
    #[must_use]
    pub fn add(&self, dependency: Dependency) -> Self {
        let mut next = self.clone();
        next.insert(dependency);
        next
    }

    /// Returns a new [`DependencySet`] with `dependencies` added.
    #[must_use]
    pub fn add_iter<I>(&self, dependencies: I) -> Self
    where
        I: IntoIterator<Item = Dependency>,
    {
        let mut next = self.clone();
        for dep in dependencies {
            next.insert(dep);
        }
        next
    }

    /// Inserts a single [`Dependency`] in place.
    pub fn insert(&mut self, dependency: Dependency) {
        if self.set.insert(dependency.clone()) {
            let key = dependency.clone().clear_exclusions();
            self.grouped.entry(key).or_default().add(dependency);
        }
    }

    /// Returns a new [`DependencySet`] with `dependencies` removed.
    #[must_use]
    pub fn remove_iter<'a, I>(&self, dependencies: I) -> Self
    where
        I: IntoIterator<Item = &'a Dependency>,
    {
        let mut next = self.clone();
        for dep in dependencies {
            next.remove(dep);
        }
        next
    }

    /// Removes a single [`Dependency`] in place.
    pub fn remove(&mut self, dependency: &Dependency) {
        if self.set.remove(dependency) {
            let key = dependency.clone().clear_exclusions();
            let remove_group = if let Some(group) = self.grouped.get_mut(&key) {
                group.remove(dependency);
                group.size() == 0
            } else {
                false
            };
            if remove_group {
                self.grouped.remove(&key);
            }
        }
    }

    /// Returns a [`DependencySet`] whose contents equal `new_set`.
    #[must_use]
    pub fn set_values(&self, new_set: HashSet<Dependency>) -> Self {
        let to_add: Vec<Dependency> = new_set.difference(&self.set).cloned().collect();
        let to_remove: Vec<Dependency> = self.set.difference(&new_set).cloned().collect();
        let mut next = self.clone();
        for dep in to_add {
            next.insert(dep);
        }
        for dep in &to_remove {
            next.remove(dep);
        }
        next
    }
}

impl PartialEq for DependencySet {
    fn eq(&self, other: &Self) -> bool {
        self.set == other.set
    }
}

impl Eq for DependencySet {}

impl fmt::Debug for DependencySet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DependencySet")
            .field("set", &self.set)
            .field("groups", &self.grouped.len())
            .finish()
    }
}
