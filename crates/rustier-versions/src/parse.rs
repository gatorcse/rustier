use crate::constraint::{ParsedConstraintData, make_constraint_data};
use crate::{Latest, Version, VersionConstraint, VersionInterval};

/// Parsers for versions, intervals, and version constraints.
pub struct VersionParse;

impl VersionParse {
    /// Parses a concrete [`Version`] if all characters are valid version characters.
    #[must_use]
    pub fn version(s: &str) -> Option<Version> {
        let trimmed = s.trim();
        if trimmed.is_empty()
            || trimmed.chars().any(|c| {
                c != '.'
                    && c != '-'
                    && c != '_'
                    && c != '+'
                    && !c.is_alphabetic()
                    && !c.is_ascii_digit()
            })
        {
            None
        } else {
            Some(Version::new(trimmed))
        }
    }

    /// Parses sub-revision patterns ending in `+` (e.g. `"1.2.+"`, `"1.2+"`, `"1.2.3-+"`).
    #[must_use]
    pub fn ivy_latest_sub_revision_interval(s: &str) -> Option<VersionInterval> {
        // Mirrors regex `(.*[^.-])([.-]?)[+]`
        if s.contains('\n') || s.contains('\r') || !s.ends_with('+') {
            return None;
        }
        let before_plus = &s[..s.len() - 1];
        let (prefix, delim) = if before_plus.ends_with('.') || before_plus.ends_with('-') {
            let split = before_plus.len() - 1;
            (&before_plus[..split], &before_plus[split..])
        } else {
            (before_plus, "")
        };
        if prefix.is_empty() || prefix.ends_with('.') || prefix.ends_with('-') {
            return None;
        }

        let from = Self::version(prefix)?;
        if from.items().is_empty() {
            return None;
        }
        let max_sep = if delim.is_empty() { "." } else { delim };
        let to = Self::version(&format!("{prefix}{max_sep}max"))?;

        let from_items = from.items();
        let to_items = to.items();
        if to_items.len() >= 2
            && from_items[..from_items.len() - 1] == to_items[..to_items.len() - 2]
        {
            Some(VersionInterval::new(Some(from), Some(to), true, true))
        } else {
            None
        }
    }

    /// Parses a single Maven/Ivy version interval such as `[1.0,2.0)` or `[1.2]`.
    #[must_use]
    pub fn version_interval(s: &str) -> Option<VersionInterval> {
        let from_included = if s.starts_with('[') {
            true
        } else if s.starts_with('(') {
            false
        } else {
            return None;
        };

        let to_included = if s.ends_with(']') {
            true
        } else if s.ends_with(')') {
            false
        } else {
            return None;
        };

        let inner = &s[1..s.len() - 1];
        Self::parse_bounds(from_included, to_included, inner)
    }

    fn parse_bounds(from_included: bool, to_included: bool, s: &str) -> Option<VersionInterval> {
        if let Some(comma_idx) = s.find(',') {
            let str_from = &s[..comma_idx];
            let str_to = &s[comma_idx + 1..];

            let from = if str_from.is_empty() {
                None
            } else {
                Some(Self::version(str_from)?)
            };
            let to = if str_to.is_empty() {
                None
            } else {
                Some(Self::version(str_to)?)
            };

            let from_non_empty = from.as_ref().is_none_or(|v| !v.is_empty());
            Some(VersionInterval::new(
                from.filter(|v| !v.is_empty()),
                to.filter(|v| !v.is_empty()),
                from_non_empty && from_included,
                to_included,
            ))
        } else if !s.is_empty() && from_included && to_included {
            let v = Self::version(s)?;
            if v.is_empty() {
                None
            } else {
                Some(VersionInterval::new(
                    Some(v.clone()),
                    Some(v),
                    from_included,
                    to_included,
                ))
            }
        } else {
            None
        }
    }

    fn is_interval_start(c: char) -> bool {
        c == '[' || c == '('
    }

    fn is_interval_end(c: char) -> bool {
        c == ']' || c == ')'
    }

    /// Byte index of the first character of the last interval in `s`.
    fn last_interval_start(s: &str) -> usize {
        let bytes = s.as_bytes();
        if bytes.len() < 3 {
            return 0;
        }
        let mut idx = bytes.len() - 2;
        while idx >= 1 {
            if bytes[idx] == b','
                && Self::is_interval_end(bytes[idx - 1] as char)
                && Self::is_interval_start(bytes[idx + 1] as char)
            {
                return idx + 1;
            }
            idx -= 1;
        }
        0
    }

    /// Parses comma-separated intervals, such as `[1.0,1.2),[1.3,)`, retaining only the last one.
    #[must_use]
    pub fn multi_version_interval(s: &str) -> Option<VersionInterval> {
        let open_count = s.chars().filter(|&c| Self::is_interval_start(c)).count();
        let close_count = s.chars().filter(|&c| Self::is_interval_end(c)).count();

        if open_count == close_count && open_count >= 1 {
            let start = Self::last_interval_start(s);
            Self::version_interval(&s[start..])
        } else {
            None
        }
    }

    /// Eagerly parses a [`VersionConstraint`].
    #[must_use]
    pub fn version_constraint(s: &str) -> VersionConstraint {
        VersionConstraint::from_parsed_data(s.to_owned(), Self::parse_constraint_data(s))
    }

    pub(crate) fn parse_constraint_data(s: &str) -> ParsedConstraintData {
        if s.is_empty() {
            return make_constraint_data(VersionInterval::empty(), None, None);
        }
        if let Some(latest) = Latest::parse(s) {
            return make_constraint_data(VersionInterval::zero(), None, Some(latest));
        }
        if let Some(itv) = Self::ivy_latest_sub_revision_interval(s) {
            return make_constraint_data(itv, None, None);
        }
        if let Some(itv) = Self::version_interval(s).or_else(|| Self::multi_version_interval(s)) {
            return make_constraint_data(itv, None, None);
        }
        make_constraint_data(VersionInterval::zero(), Some(Version::new(s)), None)
    }
}
