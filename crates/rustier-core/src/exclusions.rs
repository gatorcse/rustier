use std::collections::BTreeSet;

use crate::definitions::{ModuleName, Organization};
use crate::property::PropertyValueLookup;

/// Partitioned exclusions: `(all, by_org, by_module, specific)`.
pub type PartitionedExclusions = (
    bool,
    BTreeSet<Organization>,
    BTreeSet<ModuleName>,
    BTreeSet<(Organization, ModuleName)>,
);

/// Wildcard organization matching any organization (`*`).
pub fn all_organizations() -> Organization {
    Organization("*".to_owned())
}

/// Wildcard module name matching any module name (`*`).
pub fn all_names() -> ModuleName {
    ModuleName("*".to_owned())
}

/// Canonical, minimized representation of transitive dependency exclusions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ExclusionData {
    ExcludeNone,
    ExcludeAll,
    ExcludeSpecific {
        by_org: BTreeSet<Organization>,
        by_module: BTreeSet<ModuleName>,
        specific: BTreeSet<(Organization, ModuleName)>,
    },
}

impl ExclusionData {
    /// Returns `true` if `(org, module)` is NOT excluded (i.e. allowed).
    #[must_use]
    pub fn apply(&self, org: &Organization, module: &ModuleName) -> bool {
        match self {
            Self::ExcludeNone => true,
            Self::ExcludeAll => false,
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => {
                !by_module.contains(module)
                    && !by_org.contains(org)
                    && !specific.contains(&(org.clone(), module.clone()))
            }
        }
    }

    /// Union of two exclusion sets (path concatenation).
    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::ExcludeNone, x) | (x, Self::ExcludeNone) => x.clone(),
            (Self::ExcludeAll, _) | (_, Self::ExcludeAll) => Self::ExcludeAll,
            (
                Self::ExcludeSpecific {
                    by_org: a_org,
                    by_module: a_mod,
                    specific: a_spec,
                },
                Self::ExcludeSpecific {
                    by_org: b_org,
                    by_module: b_mod,
                    specific: b_spec,
                },
            ) => {
                let joined_by_org: BTreeSet<Organization> = a_org.union(b_org).cloned().collect();
                let joined_by_module: BTreeSet<ModuleName> = a_mod.union(b_mod).cloned().collect();

                let mut joined_specific = BTreeSet::new();
                for (org, module) in a_spec {
                    if !b_org.contains(org) && !b_mod.contains(module) {
                        joined_specific.insert((org.clone(), module.clone()));
                    }
                }
                for (org, module) in b_spec {
                    if !a_org.contains(org) && !a_mod.contains(module) {
                        joined_specific.insert((org.clone(), module.clone()));
                    }
                }

                Self::ExcludeSpecific {
                    by_org: joined_by_org,
                    by_module: joined_by_module,
                    specific: joined_specific,
                }
            }
        }
    }

    /// Intersection of two exclusion sets (parallel incoming paths).
    #[must_use]
    pub fn meet(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::ExcludeNone, _) | (_, Self::ExcludeNone) => Self::ExcludeNone,
            (Self::ExcludeAll, x) | (x, Self::ExcludeAll) => x.clone(),
            (
                Self::ExcludeSpecific {
                    by_org: a_org,
                    by_module: a_mod,
                    specific: a_spec,
                },
                Self::ExcludeSpecific {
                    by_org: b_org,
                    by_module: b_mod,
                    specific: b_spec,
                },
            ) => {
                let met_by_org: BTreeSet<Organization> =
                    a_org.intersection(b_org).cloned().collect();
                let met_by_module: BTreeSet<ModuleName> =
                    a_mod.intersection(b_mod).cloned().collect();

                let mut met_specific = BTreeSet::new();
                for pair @ (org, module) in a_spec {
                    if b_org.contains(org) || b_mod.contains(module) || b_spec.contains(pair) {
                        met_specific.insert(pair.clone());
                    }
                }
                for pair @ (org, module) in b_spec {
                    if a_org.contains(org) || a_mod.contains(module) || a_spec.contains(pair) {
                        met_specific.insert(pair.clone());
                    }
                }

                if met_by_org.is_empty() && met_by_module.is_empty() && met_specific.is_empty() {
                    Self::ExcludeNone
                } else {
                    Self::ExcludeSpecific {
                        by_org: met_by_org,
                        by_module: met_by_module,
                        specific: met_specific,
                    }
                }
            }
        }
    }

    #[must_use]
    pub fn partitioned(&self) -> PartitionedExclusions {
        match self {
            Self::ExcludeNone => (false, BTreeSet::new(), BTreeSet::new(), BTreeSet::new()),
            Self::ExcludeAll => (true, BTreeSet::new(), BTreeSet::new(), BTreeSet::new()),
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => (false, by_org.clone(), by_module.clone(), specific.clone()),
        }
    }

    #[must_use]
    pub fn size(&self) -> usize {
        match self {
            Self::ExcludeNone => 0,
            Self::ExcludeAll => usize::MAX,
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => {
                if !by_org.is_empty() || !by_module.is_empty() {
                    usize::MAX - 1
                } else {
                    specific.len()
                }
            }
        }
    }

    #[must_use]
    pub fn subset_of(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::ExcludeNone, _) | (_, Self::ExcludeAll) => true,
            (Self::ExcludeAll, _) | (_, Self::ExcludeNone) => false,
            (
                Self::ExcludeSpecific {
                    by_org: a_org,
                    by_module: a_mod,
                    specific: a_spec,
                },
                Self::ExcludeSpecific {
                    by_org: b_org,
                    by_module: b_mod,
                    specific: b_spec,
                },
            ) => {
                a_org.is_subset(b_org)
                    && a_mod.is_subset(b_mod)
                    && a_spec.iter().all(|pair @ (org, name)| {
                        b_org.contains(org) || b_mod.contains(name) || b_spec.contains(pair)
                    })
            }
        }
    }

    #[must_use]
    pub fn to_set(&self) -> BTreeSet<(Organization, ModuleName)> {
        match self {
            Self::ExcludeNone => BTreeSet::new(),
            Self::ExcludeAll => {
                let mut s = BTreeSet::new();
                s.insert((all_organizations(), all_names()));
                s
            }
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => {
                let mut s = BTreeSet::new();
                for org in by_org {
                    s.insert((org.clone(), all_names()));
                }
                for name in by_module {
                    s.insert((all_organizations(), name.clone()));
                }
                for pair in specific {
                    s.insert(pair.clone());
                }
                s
            }
        }
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        match self {
            Self::ExcludeNone | Self::ExcludeAll => false,
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => {
                by_org.iter().any(|o| o.0.contains('$'))
                    || by_module.iter().any(|m| m.0.contains('$'))
                    || specific
                        .iter()
                        .any(|(o, m)| o.0.contains('$') || m.0.contains('$'))
            }
        }
    }

    #[must_use]
    pub fn substitute<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> Self {
        match self {
            Self::ExcludeNone => Self::ExcludeNone,
            Self::ExcludeAll => Self::ExcludeAll,
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => {
                let mut all = BTreeSet::new();
                for o in by_org {
                    all.insert((o.substitute(lookup, trim), all_names()));
                }
                for m in by_module {
                    all.insert((all_organizations(), m.substitute(lookup, trim)));
                }
                for (o, m) in specific {
                    all.insert((o.substitute(lookup, trim), m.substitute(lookup, trim)));
                }
                MinimizedExclusions::from_exclusions(all).data
            }
        }
    }

    #[must_use]
    pub fn repr(&self) -> String {
        match self {
            Self::ExcludeNone => "Exclusions: none".to_owned(),
            Self::ExcludeAll => "Exclusions: *:*".to_owned(),
            Self::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            } => {
                let mut entries = Vec::new();
                for o in by_org {
                    entries.push(format!("{}:*", o.0));
                }
                for m in by_module {
                    entries.push(format!("*:{}", m.0));
                }
                for (o, m) in specific {
                    entries.push(format!("{}:{}", o.0, m.0));
                }
                if entries.len() == 1 {
                    format!("Exclusions: {}", entries[0])
                } else {
                    let indented: Vec<String> =
                        entries.into_iter().map(|e| format!("  {e}")).collect();
                    format!("Exclusions:\n{}", indented.join("\n"))
                }
            }
        }
    }
}

/// Minimized transitive exclusion set.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MinimizedExclusions {
    pub data: ExclusionData,
}

impl MinimizedExclusions {
    #[must_use]
    pub fn zero() -> Self {
        Self {
            data: ExclusionData::ExcludeNone,
        }
    }

    #[must_use]
    pub fn one() -> Self {
        Self {
            data: ExclusionData::ExcludeAll,
        }
    }

    /// Builds a minimized exclusion set from `(Organization, ModuleName)` pairs.
    #[must_use]
    pub fn from_exclusions<I>(exclusions: I) -> Self
    where
        I: IntoIterator<Item = (Organization, ModuleName)>,
    {
        let mut by_org = BTreeSet::new();
        let mut by_module = BTreeSet::new();
        let mut remaining = BTreeSet::new();

        let all_org = all_organizations();
        let all_name = all_names();

        for excl in exclusions {
            if excl.0 == all_org {
                if excl.1 == all_name {
                    return Self::one();
                }
                by_module.insert(excl.1);
            } else if excl.1 == all_name {
                by_org.insert(excl.0);
            } else {
                remaining.insert(excl);
            }
        }

        if by_org.is_empty() && by_module.is_empty() && remaining.is_empty() {
            return Self::zero();
        }

        let specific: BTreeSet<(Organization, ModuleName)> = remaining
            .into_iter()
            .filter(|(org, name)| !by_org.contains(org) && !by_module.contains(name))
            .collect();

        Self {
            data: ExclusionData::ExcludeSpecific {
                by_org,
                by_module,
                specific,
            },
        }
    }

    /// Returns `true` if `(org, module)` is NOT excluded.
    #[must_use]
    pub fn allows(&self, org: &Organization, module: &ModuleName) -> bool {
        self.data.apply(org, module)
    }

    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        Self {
            data: self.data.join(&other.data),
        }
    }

    #[must_use]
    pub fn meet(&self, other: &Self) -> Self {
        Self {
            data: self.data.meet(&other.data),
        }
    }

    #[must_use]
    pub fn substitute<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> Self {
        Self {
            data: self.data.substitute(lookup, trim),
        }
    }

    #[must_use]
    pub fn partitioned(&self) -> PartitionedExclusions {
        self.data.partitioned()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self.data, ExclusionData::ExcludeNone)
    }

    #[must_use]
    pub fn size(&self) -> usize {
        self.data.size()
    }

    #[must_use]
    pub fn subset_of(&self, other: &Self) -> bool {
        self.data.subset_of(&other.data)
    }

    #[must_use]
    pub fn to_set(&self) -> BTreeSet<(Organization, ModuleName)> {
        self.data.to_set()
    }

    #[must_use]
    pub fn has_properties(&self) -> bool {
        self.data.has_properties()
    }

    #[must_use]
    pub fn repr(&self) -> String {
        self.data.repr()
    }
}

impl Default for MinimizedExclusions {
    fn default() -> Self {
        Self::zero()
    }
}
