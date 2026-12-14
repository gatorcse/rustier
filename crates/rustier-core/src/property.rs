use std::collections::BTreeSet;

/// Strategy for combining or substituting property lookups during POM resolution.
pub trait PropertyValueLookup {
    /// Returns the raw (unexpanded) property expression for `key`, if defined.
    fn lookup(&self, key: &str) -> Option<PropertyExpr>;
}

impl PropertyValueLookup for std::collections::BTreeMap<String, String> {
    fn lookup(&self, key: &str) -> Option<PropertyExpr> {
        self.get(key).map(|v| PropertyExpr::parse(v))
    }
}

impl PropertyValueLookup for std::collections::HashMap<String, String> {
    fn lookup(&self, key: &str) -> Option<PropertyExpr> {
        self.get(key).map(|v| PropertyExpr::parse(v))
    }
}

/// Layered property lookup where later layers shadow earlier ones.
#[derive(Clone, Debug, Default)]
pub struct LayeredProperties<'a> {
    layers: Vec<&'a [(String, String)]>,
}

impl<'a> LayeredProperties<'a> {
    #[must_use]
    pub fn new(layers: Vec<&'a [(String, String)]>) -> Self {
        Self { layers }
    }
}

impl PropertyValueLookup for LayeredProperties<'_> {
    fn lookup(&self, key: &str) -> Option<PropertyExpr> {
        for layer in self.layers.iter().rev() {
            for (k, v) in layer.iter().rev() {
                if k == key {
                    return Some(PropertyExpr::parse(v));
                }
            }
        }
        None
    }
}

/// Parsed property interpolation expression (`${key}` references and literals).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertyExpr {
    Literal(String),
    Reference { name: String, raw: String },
    Composite { parts: Vec<SimplePart>, raw: String },
}

/// One literal or property reference in a [`PropertyExpr::Composite`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimplePart {
    /// Text between property references, including any prefix or suffix.
    Literal(String),
    /// A reference such as `${revision}`, with its key and original spelling.
    Reference { name: String, raw: String },
}

/// Maximum depth of nested property references before leaving a value unsubstituted.
pub const MAX_DEPTH: usize = 256;

/// Maximum number of characters a value (or its memoized intermediates) can expand to.
pub const MAX_EXPANDED_LENGTH: usize = 1 << 20;

#[derive(Default)]
struct ExpansionState {
    memo: std::collections::HashMap<String, String>,
    memo_length: usize,
}

impl ExpansionState {
    fn get(&self, name: &str) -> Option<&str> {
        self.memo.get(name).map(String::as_str)
    }

    fn insert(&mut self, name: String, value: String) -> Result<(), ExpansionAbort> {
        self.memo_length = self.memo_length.saturating_add(value.len());
        if self.memo_length > MAX_EXPANDED_LENGTH {
            return Err(ExpansionAbort);
        }
        self.memo.insert(name, value);
        Ok(())
    }
}

struct ExpansionAbort;

impl PropertyExpr {
    /// Parses `s` into a [`PropertyExpr`], locating `${...}` interpolation tokens.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        const START: &str = "${";
        const END: &str = "}";

        let Some(first_idx) = s.find(START) else {
            return Self::Literal(s.to_owned());
        };

        let mut parts: Vec<SimplePart> = Vec::new();
        let mut idx = 0usize;

        while idx < s.len() {
            let start_idx = if idx == 0 {
                Some(first_idx)
            } else {
                s[idx..].find(START).map(|rel| idx + rel)
            };

            match start_idx {
                None => {
                    if idx < s.len() {
                        parts.push(SimplePart::Literal(s[idx..].to_owned()));
                    }
                    idx = s.len();
                }
                Some(start) => {
                    if start > idx {
                        parts.push(SimplePart::Literal(s[idx..start].to_owned()));
                    }
                    let after_start = start + START.len();
                    if let Some(rel_end) = s[after_start..].find(END) {
                        let end = after_start + rel_end;
                        parts.push(SimplePart::Reference {
                            name: s[after_start..end].to_owned(),
                            raw: s[start..end + END.len()].to_owned(),
                        });
                        idx = end + END.len();
                    } else {
                        parts.push(SimplePart::Literal(START.to_owned()));
                        idx = after_start;
                    }
                }
            }
        }

        match parts.len() {
            0 => Self::Literal(s.to_owned()),
            1 => match parts.into_iter().next().expect("len == 1") {
                SimplePart::Literal(v) => Self::Literal(v),
                SimplePart::Reference { name, raw } => Self::Reference { name, raw },
            },
            _ => Self::Composite {
                parts,
                raw: s.to_owned(),
            },
        }
    }

    /// Whether this expression contains any `${...}` property reference.
    #[must_use]
    pub fn has_properties(&self) -> bool {
        !matches!(self, Self::Literal(_))
    }

    fn raw_value(&self) -> &str {
        match self {
            Self::Literal(v) => v,
            Self::Reference { raw, .. } => raw,
            Self::Composite { raw, .. } => raw,
        }
    }

    /// Substitutes property references using `lookup`, trimming expanded values if `trim` is set.
    #[must_use]
    pub fn substitute<L: PropertyValueLookup>(&self, lookup: &L, trim: bool) -> String {
        self.substitute_inner(lookup, trim)
            .unwrap_or_else(|ExpansionAbort| self.raw_value().to_owned())
    }

    fn substitute_inner<L: PropertyValueLookup>(
        &self,
        lookup: &L,
        trim: bool,
    ) -> Result<String, ExpansionAbort> {
        let mut state = ExpansionState::default();
        match self {
            Self::Literal(v) => Ok(v.clone()),
            Self::Reference { name, raw } => match lookup.lookup(name) {
                None => Ok(raw.clone()),
                Some(expr) => {
                    let expanded = match expr {
                        Self::Literal(v) => v,
                        Self::Reference { name: n, raw: r } => Self::resolve_part(
                            &SimplePart::Reference { name: n, raw: r },
                            lookup,
                            trim,
                            &BTreeSet::new(),
                            1,
                            &mut state,
                        )?,
                        Self::Composite { parts, .. } => Self::render_substitutions(
                            raw,
                            &parts,
                            lookup,
                            trim,
                            &BTreeSet::new(),
                            true,
                            1,
                            &mut state,
                        )?,
                    };
                    Ok(if trim {
                        expanded.trim().to_owned()
                    } else {
                        expanded
                    })
                }
            },
            Self::Composite { parts, raw } => Self::render_substitutions(
                raw,
                parts,
                lookup,
                trim,
                &BTreeSet::new(),
                false,
                0,
                &mut state,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_part<L: PropertyValueLookup>(
        part: &SimplePart,
        lookup: &L,
        trim: bool,
        seen: &BTreeSet<String>,
        depth: usize,
        state: &mut ExpansionState,
    ) -> Result<String, ExpansionAbort> {
        match part {
            SimplePart::Literal(v) => Ok(v.clone()),
            SimplePart::Reference { name, .. } => {
                const CYCLE_TRACKING_DEPTH_START: usize = 8;
                if depth >= CYCLE_TRACKING_DEPTH_START && seen.contains(name) {
                    return Err(ExpansionAbort);
                }
                let Some(resolved_expr) = lookup.lookup(name) else {
                    return Ok(format!("${{{name}}}"));
                };
                match resolved_expr {
                    Self::Literal(v) => Ok(if trim { v.trim().to_owned() } else { v }),
                    other => {
                        if let Some(memoized) = state.get(name) {
                            return Ok(memoized.to_owned());
                        }
                        if depth >= MAX_DEPTH {
                            return Err(ExpansionAbort);
                        }
                        let mut next_seen = if depth < CYCLE_TRACKING_DEPTH_START {
                            BTreeSet::new()
                        } else {
                            seen.clone()
                        };
                        if depth >= CYCLE_TRACKING_DEPTH_START {
                            next_seen.insert(name.clone());
                        }
                        let result = match other {
                            Self::Literal(v) => v,
                            Self::Reference { name: n, raw: r } => Self::resolve_part(
                                &SimplePart::Reference { name: n, raw: r },
                                lookup,
                                trim,
                                &next_seen,
                                depth + 1,
                                state,
                            )?,
                            Self::Composite { parts, .. } => Self::render_substitutions(
                                "",
                                &parts,
                                lookup,
                                trim,
                                &next_seen,
                                true,
                                depth + 1,
                                state,
                            )?,
                        };
                        let result0 = if trim {
                            result.trim().to_owned()
                        } else {
                            result
                        };
                        state.insert(name.clone(), result0.clone())?;
                        Ok(result0)
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_substitutions<L: PropertyValueLookup>(
        raw: &str,
        parts: &[SimplePart],
        lookup: &L,
        trim: bool,
        seen: &BTreeSet<String>,
        force_substitute: bool,
        depth: usize,
        state: &mut ExpansionState,
    ) -> Result<String, ExpansionAbort> {
        if !force_substitute {
            let has_subst = parts.iter().any(|p| match p {
                SimplePart::Reference { name, .. } => lookup.lookup(name).is_some(),
                SimplePart::Literal(_) => false,
            });
            if !has_subst {
                return Ok(raw.to_owned());
            }
        }

        if parts.len() == 1 {
            return Self::resolve_part(&parts[0], lookup, trim, seen, depth, state);
        }

        let mut sb = String::with_capacity(if raw.is_empty() { 16 } else { raw.len() });
        for part in parts {
            let resolved = Self::resolve_part(part, lookup, trim, seen, depth, state)?;
            sb.push_str(&resolved);
            if sb.len() > MAX_EXPANDED_LENGTH {
                return Err(ExpansionAbort);
            }
        }
        Ok(sb)
    }
}

/// Convenience helper parsing and substituting `value` in one call.
#[must_use]
pub fn apply_substitution<L: PropertyValueLookup>(value: &str, lookup: &L, trim: bool) -> String {
    if !value.contains("${") {
        value.to_owned()
    } else {
        PropertyExpr::parse(value).substitute(lookup, trim)
    }
}
