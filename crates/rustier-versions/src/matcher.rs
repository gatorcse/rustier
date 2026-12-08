use std::collections::{BTreeMap, BTreeSet};

/// Matches modules from glob-like expressions where `*` stands for any sequence of characters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleMatcher {
    pub organization_matcher: String,
    pub name_matcher: String,
    pub attribute_matchers: BTreeMap<String, String>,
}

impl ModuleMatcher {
    /// Creates a [`ModuleMatcher`] with no attribute matchers.
    #[must_use]
    pub fn new(organization_matcher: impl Into<String>, name_matcher: impl Into<String>) -> Self {
        Self {
            organization_matcher: organization_matcher.into(),
            name_matcher: name_matcher.into(),
            attribute_matchers: BTreeMap::new(),
        }
    }

    /// Creates a [`ModuleMatcher`] with explicit attribute matchers.
    #[must_use]
    pub fn with_attributes(
        organization_matcher: impl Into<String>,
        name_matcher: impl Into<String>,
        attribute_matchers: BTreeMap<String, String>,
    ) -> Self {
        Self {
            organization_matcher: organization_matcher.into(),
            name_matcher: name_matcher.into(),
            attribute_matchers,
        }
    }

    /// Matcher matching every module (`*:*`).
    #[must_use]
    pub fn all() -> Self {
        Self::new("*", "*")
    }

    /// Whether this matcher matches `(organization, name)` with empty attributes.
    #[must_use]
    pub fn matches(&self, organization: &str, name: &str) -> bool {
        self.matches_with_attributes(organization, name, &BTreeMap::new())
    }

    /// Whether this matcher matches `(organization, name, attributes)`.
    ///
    /// `attributes` must have the exact same keys as `attribute_matchers`.
    #[must_use]
    pub fn matches_with_attributes(
        &self,
        organization: &str,
        name: &str,
        attributes: &BTreeMap<String, String>,
    ) -> bool {
        glob_matches(&self.organization_matcher, organization)
            && glob_matches(&self.name_matcher, name)
            && attributes.len() == self.attribute_matchers.len()
            && self
                .attribute_matchers
                .iter()
                .all(|(k, pat)| attributes.get(k).is_some_and(|val| glob_matches(pat, val)))
    }

    #[must_use]
    pub fn with_organization_matcher(mut self, organization_matcher: impl Into<String>) -> Self {
        self.organization_matcher = organization_matcher.into();
        self
    }

    #[must_use]
    pub fn with_name_matcher(mut self, name_matcher: impl Into<String>) -> Self {
        self.name_matcher = name_matcher.into();
        self
    }

    #[must_use]
    pub fn with_attribute_matchers(mut self, attribute_matchers: BTreeMap<String, String>) -> Self {
        self.attribute_matchers = attribute_matchers;
        self
    }
}

/// Matches modules from sets of exclude/include [`ModuleMatcher`]s.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleMatchers {
    pub exclude: BTreeSet<ModuleMatcher>,
    pub include: BTreeSet<ModuleMatcher>,
    pub include_by_default: bool,
}

impl ModuleMatchers {
    /// Creates a [`ModuleMatchers`] that includes modules by default unless excluded.
    #[must_use]
    pub fn new(exclude: BTreeSet<ModuleMatcher>) -> Self {
        Self {
            exclude,
            include: BTreeSet::new(),
            include_by_default: true,
        }
    }

    /// Creates a [`ModuleMatchers`] with explicit `exclude`, `include`, and `include_by_default`.
    #[must_use]
    pub fn with_include_and_default(
        exclude: BTreeSet<ModuleMatcher>,
        include: BTreeSet<ModuleMatcher>,
        include_by_default: bool,
    ) -> Self {
        Self {
            exclude,
            include,
            include_by_default,
        }
    }

    /// Matches every module.
    #[must_use]
    pub fn all() -> Self {
        Self::new(BTreeSet::new())
    }

    /// Matches only `(organization, name)` with empty attributes.
    #[must_use]
    pub fn only(organization: impl Into<String>, name: impl Into<String>) -> Self {
        Self::only_with_attributes(organization, name, BTreeMap::new())
    }

    /// Matches only `(organization, name, attributes)`.
    #[must_use]
    pub fn only_with_attributes(
        organization: impl Into<String>,
        name: impl Into<String>,
        attributes: BTreeMap<String, String>,
    ) -> Self {
        let mut include = BTreeSet::new();
        include.insert(ModuleMatcher::with_attributes(
            organization,
            name,
            attributes,
        ));
        Self {
            exclude: BTreeSet::new(),
            include,
            include_by_default: false,
        }
    }

    /// Whether `(organization, name)` with empty attributes is matched.
    #[must_use]
    pub fn matches(&self, organization: &str, name: &str) -> bool {
        self.matches_with_attributes(organization, name, &BTreeMap::new())
    }

    /// Whether `(organization, name, attributes)` is matched.
    #[must_use]
    pub fn matches_with_attributes(
        &self,
        organization: &str,
        name: &str,
        attributes: &BTreeMap<String, String>,
    ) -> bool {
        if self.include_by_default {
            !self
                .exclude
                .iter()
                .any(|m| m.matches_with_attributes(organization, name, attributes))
                || self
                    .include
                    .iter()
                    .any(|m| m.matches_with_attributes(organization, name, attributes))
        } else {
            self.include
                .iter()
                .any(|m| m.matches_with_attributes(organization, name, attributes))
                && !self
                    .exclude
                    .iter()
                    .any(|m| m.matches_with_attributes(organization, name, attributes))
        }
    }

    #[must_use]
    pub fn with_exclude(mut self, exclude: BTreeSet<ModuleMatcher>) -> Self {
        self.exclude = exclude;
        self
    }

    #[must_use]
    pub fn with_include(mut self, include: BTreeSet<ModuleMatcher>) -> Self {
        self.include = include;
        self
    }

    #[must_use]
    pub fn with_include_by_default(mut self, include_by_default: bool) -> Self {
        self.include_by_default = include_by_default;
        self
    }
}

/// Glob matching where `*` matches zero or more non-line-break characters and
/// every other character is matched literally.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            if t[star_ti] == '\n' || t[star_ti] == '\r' {
                return false;
            }
            star_ti += 1;
            ti = star_ti;
            pi = sp + 1;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}
