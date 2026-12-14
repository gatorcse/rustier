use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use crate::{BigUint, parse::ParseVersionError};

/// Delimiter preceding a tokenized version [`Item`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Separator {
    Dot,
    Hyphen,
    Underscore,
    Plus,
    None,
}

/// Literal or qualifier item of a version.
///
/// A tag is either a known qualifier (with a dedicated precedence level) or a
/// plain literal (ordered case-insensitively after all qualifiers and before
/// non-zero numeric items). [`Ord`] breaks ties by original spelling, while
/// [`Tag::compare_tag`] preserves Coursier equivalence.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Tag {
    value: String,
}

impl Tag {
    pub(crate) const DEV_LEVEL: i32 = -7;
    pub(crate) const ALPHA_LEVEL: i32 = -6;
    pub(crate) const BETA_LEVEL: i32 = -5;
    pub(crate) const PRE_LEVEL: i32 = -4;
    pub(crate) const MILESTONE_LEVEL: i32 = -3;
    pub(crate) const RC_LEVEL: i32 = -2;
    pub(crate) const SNAPSHOT_LEVEL: i32 = -1;
    pub(crate) const EMPTY_LEVEL: i32 = 0;
    pub(crate) const GA_LEVEL: i32 = 1;
    pub(crate) const FINAL_LEVEL: i32 = 2;
    pub(crate) const SP_LEVEL: i32 = 3;
    pub(crate) const OTHER_LEVEL: i32 = 4;

    /// Creates a new [`Tag`] from its string value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
    }

    /// Returns the tag's string value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Precedence level of this tag.
    #[must_use]
    pub fn level(&self) -> i32 {
        match self.value.as_str() {
            "dev" => Self::DEV_LEVEL,
            "alpha" => Self::ALPHA_LEVEL,
            "beta" => Self::BETA_LEVEL,
            "pre" => Self::PRE_LEVEL,
            "milestone" => Self::MILESTONE_LEVEL,
            "rc" | "cr" => Self::RC_LEVEL,
            "snapshot" => Self::SNAPSHOT_LEVEL,
            "" => Self::EMPTY_LEVEL,
            "ga" => Self::GA_LEVEL,
            "final" => Self::FINAL_LEVEL,
            "sp" => Self::SP_LEVEL,
            _ => Self::OTHER_LEVEL,
        }
    }

    /// Whether this tag is a known qualifier rather than a plain literal item.
    #[must_use]
    pub fn is_qualifier(&self) -> bool {
        self.level() != Self::OTHER_LEVEL
    }

    /// Ordering of this tag relative to an empty item (`0` / `""`).
    #[must_use]
    pub fn compare_to_empty(&self) -> Ordering {
        self.level().cmp(&0)
    }

    /// Whether this tag is a pre-release qualifier (`dev`, `alpha`, `beta`, `pre`,
    /// `milestone`, `rc`/`cr`, `snapshot`).
    #[must_use]
    pub fn is_pre_release(&self) -> bool {
        self.level() < Self::EMPTY_LEVEL
    }

    /// Whether this tag stands for the absence of a qualifier (`""`, `ga`, `final`).
    #[must_use]
    pub fn is_release_equivalent(&self) -> bool {
        matches!(
            self.level(),
            Self::EMPTY_LEVEL | Self::GA_LEVEL | Self::FINAL_LEVEL
        )
    }

    /// Compares two tags by qualifier level, breaking ties among plain literals
    /// case-insensitively.
    #[must_use]
    pub fn compare_tag(&self, other: &Self) -> Ordering {
        let level_cmp = self.level().cmp(&other.level());
        if level_cmp == Ordering::Equal && self.level() == Self::OTHER_LEVEL {
            self.value.to_lowercase().cmp(&other.value.to_lowercase())
        } else {
            level_cmp
        }
    }

    /// Expands single-letter pre-release abbreviations (`a`, `b`, `m`) when
    /// immediately followed by an ASCII digit.
    #[must_use]
    pub(crate) fn expand_abbreviation(value: &str, followed_by_digit: bool) -> &str {
        if followed_by_digit {
            match value {
                "a" => "alpha",
                "b" => "beta",
                "m" => "milestone",
                _ => value,
            }
        } else {
            value
        }
    }
}

impl Ord for Tag {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare_tag(other)
            .then_with(|| self.value.cmp(&other.value))
    }
}

impl PartialOrd for Tag {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Individual component of a parsed [`Version`].
///
/// [`Ord`] distinguishes different representations. Use [`Version::list_compare`]
/// for Coursier comparison of item sequences.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Number(i32),
    BigNumber(BigUint),
    Tag(Tag),
    BuildMetadata(String),
    Min,
    Max,
}

impl Item {
    /// Returns the empty item (`Number(0)`).
    #[must_use]
    pub fn empty() -> Self {
        Self::Number(0)
    }

    /// Convenience constructor for [`Item::Tag`].
    #[must_use]
    pub fn tag(value: impl Into<String>) -> Self {
        Self::Tag(Tag::new(value))
    }

    /// Convenience constructor for [`Item::BuildMetadata`].
    #[must_use]
    pub fn build_metadata(value: impl Into<String>) -> Self {
        Self::BuildMetadata(value.into())
    }

    /// Whether this item is a numeric component (`Number` or `BigNumber`).
    #[must_use]
    pub fn is_number(&self) -> bool {
        matches!(self, Self::Number(_) | Self::BigNumber(_))
    }

    /// Whether this item is numeric, `Min`, or `Max`.
    #[must_use]
    pub fn is_numeric_or_min_max(&self) -> bool {
        matches!(
            self,
            Self::Number(_) | Self::BigNumber(_) | Self::Min | Self::Max
        )
    }

    /// Whether this item is build metadata (`+...`).
    #[must_use]
    pub fn is_build_metadata(&self) -> bool {
        matches!(self, Self::BuildMetadata(_))
    }

    /// Tie-breaker kind order when two items have the same relation to empty.
    #[must_use]
    pub fn order(&self) -> i32 {
        match self {
            Self::Number(_) | Self::BigNumber(_) => 0,
            Self::Tag(_) => -1,
            Self::BuildMetadata(_) => 1,
            Self::Min => -8,
            Self::Max => 8,
        }
    }

    /// Whether this item compares equal to an empty item (`0`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.compare_to_empty() == Ordering::Equal
    }

    /// Ordering of this item relative to an empty item (`0`).
    #[must_use]
    pub fn compare_to_empty(&self) -> Ordering {
        match self {
            Self::Number(v) => v.cmp(&0),
            Self::BigNumber(v) => {
                if v.is_zero() {
                    Ordering::Equal
                } else {
                    Ordering::Greater
                }
            }
            Self::Tag(t) => t.compare_to_empty(),
            Self::BuildMetadata(_) => Ordering::Equal,
            Self::Min => Ordering::Less,
            Self::Max => Ordering::Greater,
        }
    }

    /// String representation if this item is numeric.
    #[must_use]
    pub fn numeric_repr(&self) -> Option<String> {
        match self {
            Self::Number(v) => Some(v.to_string()),
            Self::BigNumber(v) => Some(v.as_str().to_owned()),
            _ => None,
        }
    }

    /// Next numeric item (`n + 1`) if this item is numeric.
    #[must_use]
    pub fn next_numeric(&self) -> Option<Self> {
        match self {
            Self::Number(v) => Some(Self::Number(v + 1)),
            Self::BigNumber(v) => Some(Self::BigNumber(v.next())),
            _ => None,
        }
    }

    // Version comparison must skip equivalent tokens so later items decide precedence.
    fn compare_semantic(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.cmp(b),
            (Self::BigNumber(a), Self::BigNumber(b)) => a.cmp(b),
            (Self::Number(a), Self::BigNumber(b)) => b.cmp_i32(*a).reverse(),
            (Self::BigNumber(a), Self::Number(b)) => a.cmp_i32(*b),
            (Self::Tag(a), Self::Tag(b)) => a.compare_tag(b),
            // The empty tag (which `ga` and `final` become in semantic items) is equivalent
            // to the empty item wherever it sits.
            (Self::Tag(a), Self::Number(_) | Self::BigNumber(_))
                if a.level() == Tag::EMPTY_LEVEL =>
            {
                other.compare_to_empty().reverse()
            }
            (Self::Number(_) | Self::BigNumber(_), Self::Tag(b))
                if b.level() == Tag::EMPTY_LEVEL =>
            {
                self.compare_to_empty()
            }
            _ => self
                .compare_to_empty()
                .cmp(&other.compare_to_empty())
                .then_with(|| self.order().cmp(&other.order())),
        }
    }
}

impl Ord for Item {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare_semantic(other)
            .then_with(|| match (self, other) {
                (Self::Tag(a), Self::Tag(b)) => a.value().cmp(b.value()),
                (Self::BuildMetadata(a), Self::BuildMetadata(b)) => a.cmp(b),
                (Self::Number(_), Self::BigNumber(_)) => Ordering::Less,
                (Self::BigNumber(_), Self::Number(_)) => Ordering::Greater,
                // In particular, the empty tag precedes both numeric zero variants.
                _ => self.order().cmp(&other.order()),
            })
    }
}

impl PartialOrd for Item {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Tokenizes version strings into [`Item`]s and their preceding [`Separator`]s.
pub(crate) struct Tokenizer;

struct Token {
    separator: Separator,
    item: Item,
    end: usize,
}

impl Tokenizer {
    /// Tokenizes `s` into its first item and the remaining `(Separator, Item)` pairs.
    #[must_use]
    pub(crate) fn tokenize(s: &str) -> (Item, Vec<(Separator, Item)>) {
        let mut token = Self::first_token(s);
        let first = token.item;
        let mut rest = Vec::new();
        while token.end < s.len() {
            token = Self::next_token(s, token.end);
            rest.push((token.separator, token.item));
        }
        (first, rest)
    }

    fn first_token(s: &str) -> Token {
        Self::parse_item(s, 0, Separator::None)
    }

    fn next_token(s: &str, idx: usize) -> Token {
        let ch = s[idx..]
            .chars()
            .next()
            .expect("next_token index must be within string");
        match Self::parse_separator(ch) {
            Separator::Plus => Token {
                separator: Separator::Plus,
                item: Item::BuildMetadata(s[idx + ch.len_utf8()..].to_owned()),
                end: s.len(),
            },
            Separator::None => Self::parse_item(s, idx, Separator::None),
            sep => Self::parse_item(s, idx + ch.len_utf8(), sep),
        }
    }

    fn parse_separator(c: char) -> Separator {
        match c {
            '.' => Separator::Dot,
            '-' => Separator::Hyphen,
            '_' => Separator::Underscore,
            '+' => Separator::Plus,
            _ => Separator::None,
        }
    }

    fn parse_item(s: &str, start: usize, prev: Separator) -> Token {
        let len = s.len();
        if start >= len {
            return Token {
                separator: prev,
                item: Item::empty(),
                end: start,
            };
        }

        let c = s[start..]
            .chars()
            .next()
            .expect("start < len guarantees at least one char");
        let mut end = start + c.len_utf8();

        if c.is_ascii_digit() {
            while let Some(next_ch) = s[end..].chars().next() {
                if !next_ch.is_ascii_digit() {
                    break;
                }
                end += next_ch.len_utf8();
            }
            let digits = &s[start..end];
            let item = if digits.len() >= 10 {
                Item::BigNumber(BigUint::from_digits(digits))
            } else {
                Item::Number(digits.parse::<i32>().expect("<=9 ASCII digits fit in i32"))
            };
            Token {
                separator: prev,
                item,
                end,
            }
        } else if c.is_alphabetic() {
            while let Some(next_ch) = s[end..].chars().next() {
                if !next_ch.is_alphabetic() {
                    break;
                }
                end += next_ch.len_utf8();
            }
            let letters = s[start..end].to_lowercase();
            let item = match letters.as_str() {
                "x" if prev == Separator::Dot => Item::Max,
                "min" => Item::Min,
                "max" => Item::Max,
                _ => {
                    let followed_by_digit = s[end..]
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_digit());
                    Item::Tag(Tag::new(Tag::expand_abbreviation(
                        &letters,
                        followed_by_digit,
                    )))
                }
            };
            Token {
                separator: prev,
                item,
                end,
            }
        } else {
            match (prev, Self::parse_separator(c)) {
                (_, Separator::None) => {
                    while let Some(next_ch) = s[end..].chars().next() {
                        if next_ch.is_alphabetic()
                            || next_ch.is_ascii_digit()
                            || Self::parse_separator(next_ch) != Separator::None
                        {
                            break;
                        }
                        end += next_ch.len_utf8();
                    }
                    let item = s[start..end].to_lowercase();
                    if prev == Separator::Dot && item == "*" {
                        Token {
                            separator: prev,
                            item: Item::Max,
                            end,
                        }
                    } else {
                        Token {
                            separator: prev,
                            item: Item::Tag(Tag::new(item)),
                            end,
                        }
                    }
                }
                // Treat `1.+` as `1.max` while leaving `+` for build metadata.
                (Separator::Dot, Separator::Plus) => Token {
                    separator: prev,
                    item: Item::Max,
                    end: start,
                },
                _ => Token {
                    separator: prev,
                    item: Item::empty(),
                    end: start,
                },
            }
        }
    }
}

/// Parsed version string with Maven/Aether/Coursier ordering and total comparison.
///
/// `Ord` implements a total order consistent with `Eq` and `Hash` (based on
/// semantic comparison with tie-breaking on items and raw representation).
/// Use [`Version::compare_semantic`] for interval membership and version
/// reconciliation, where equivalent spellings such as `1.0`, `1.0.0`, `1.0.Final`,
/// and `1.0+meta` compare equal.
///
/// Use a typed key for collection lookups because `Version` and `str` have
/// different orderings. `as_str()` and `AsRef<str>` provide string access.
///
/// ```compile_fail
/// use rustier_versions::Version;
/// let set = std::collections::BTreeSet::<Version>::new();
/// set.contains("10");
/// ```
#[derive(Clone)]
pub struct Version {
    repr: String,
    items: Vec<Item>,
    // `None` means identical to `items` (no `ga`/`final`/empty tags replaced).
    semantic_items: Option<Vec<Item>>,
}

impl Version {
    /// Creates a [`Version`] from its string representation.
    #[must_use]
    pub fn new(repr: impl Into<String>) -> Self {
        let repr = repr.into();
        let items = Self::parse_items(&repr);
        let semantic_items = Self::compute_semantic_items(&items);
        Self {
            repr,
            items,
            semantic_items,
        }
    }

    /// Parses a concrete [`Version`] if all characters are valid version characters.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        crate::parse::parse_version(s)
    }

    /// Tokenizes `s` into its first [`Item`] and the remaining `(Separator, Item)` pairs.
    #[must_use]
    pub fn tokenize(s: &str) -> (Item, Vec<(Separator, Item)>) {
        Tokenizer::tokenize(s)
    }

    /// Returns the empty version (`""`).
    #[must_use]
    pub fn zero() -> Self {
        Self::new("")
    }

    /// Returns the original version string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.repr
    }

    /// Returns the parsed [`Item`] sequence for this version.
    #[must_use]
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Whether all items of this version are semantically empty (`0`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items().iter().all(Item::is_empty)
    }

    /// Returns a copy with a different representation.
    #[must_use]
    pub fn with_repr(&self, repr: impl Into<String>) -> Self {
        Self::new(repr)
    }

    /// Whether this version represents a stable release.
    #[must_use]
    pub fn is_stable(&self) -> bool {
        (!self.repr.chars().any(char::is_alphabetic) || self.letters_are_release_qualifiers())
            && self
                .repr
                .split(['.', '-', '_', '+'])
                .all(|seg| seg.chars().count() <= 5)
    }

    fn letters_are_release_qualifiers(&self) -> bool {
        self.repr.chars().next().is_some_and(|c| c.is_ascii_digit())
            && self.items().iter().all(|item| match item {
                Item::Number(_) | Item::BigNumber(_) => true,
                Item::Tag(t) => t.is_qualifier() && t.level() > Tag::EMPTY_LEVEL,
                Item::BuildMetadata(m) => !m.chars().any(char::is_alphabetic),
                Item::Min | Item::Max => false,
            })
    }

    fn semantic_items_override(&self) -> Option<&[Item]> {
        self.semantic_items.as_deref()
    }

    fn semantic_items(&self) -> &[Item] {
        self.semantic_items_override()
            .unwrap_or_else(|| self.items())
    }

    /// Compares versions up to the equivalence induced by version parsing
    /// (`1.0` == `1.0.0` == `1.0.Final` == `1.0+foo`).
    #[must_use]
    pub fn compare_semantic(&self, other: &Self) -> Ordering {
        if self.repr == other.repr {
            Ordering::Equal
        } else {
            Self::list_compare(self.semantic_items(), other.semantic_items())
        }
    }

    /// Tokenizes a version string into its [`Item`] vector.
    #[must_use]
    pub fn parse_items(repr: &str) -> Vec<Item> {
        let mut out = Vec::new();
        let mut token = Tokenizer::first_token(repr);
        out.push(token.item);
        while token.end < repr.len() {
            token = Tokenizer::next_token(repr, token.end);
            out.push(token.item);
        }
        out
    }

    fn compute_semantic_items(items: &[Item]) -> Option<Vec<Item>> {
        let is_release_equiv =
            |item: &Item| matches!(item, Item::Tag(t) if t.is_release_equivalent());
        if items.iter().any(is_release_equiv) {
            Some(
                items
                    .iter()
                    .map(|item| {
                        if is_release_equiv(item) {
                            Item::Tag(Tag::new(""))
                        } else {
                            item.clone()
                        }
                    })
                    .collect(),
            )
        } else {
            None
        }
    }

    /// Compares two item lists after stripping build metadata and padding the
    /// shorter leading numeric prefix with `Item::empty()`.
    #[must_use]
    pub fn list_compare(first0: &[Item], second0: &[Item]) -> Ordering {
        let first: Vec<&Item> = first0.iter().filter(|i| !i.is_build_metadata()).collect();
        let second: Vec<&Item> = second0.iter().filter(|i| !i.is_build_metadata()).collect();

        let num1 = first
            .iter()
            .take_while(|i| i.is_numeric_or_min_max())
            .count();
        let num2 = second
            .iter()
            .take_while(|i| i.is_numeric_or_min_max())
            .count();

        let empty = Item::empty();
        match num1.cmp(&num2) {
            Ordering::Equal => Self::list_compare0(&first, &second),
            Ordering::Greater => {
                let mut padded = Vec::with_capacity(second.len() + (num1 - num2));
                padded.extend_from_slice(&second[..num2]);
                padded.resize(padded.len() + (num1 - num2), &empty);
                padded.extend_from_slice(&second[num2..]);
                Self::list_compare0(&first, &padded)
            }
            Ordering::Less => {
                let mut padded = Vec::with_capacity(first.len() + (num2 - num1));
                padded.extend_from_slice(&first[..num1]);
                padded.resize(padded.len() + (num2 - num1), &empty);
                padded.extend_from_slice(&first[num1..]);
                Self::list_compare0(&padded, &second)
            }
        }
    }

    fn list_compare0(first: &[&Item], second: &[&Item]) -> Ordering {
        let mut idx = 0;
        loop {
            let first_done = idx >= first.len();
            let second_done = idx >= second.len();
            if first_done && second_done {
                return Ordering::Equal;
            } else if first_done {
                let mut i = idx;
                while i < second.len() && second[i].is_empty() {
                    i += 1;
                }
                return if i < second.len() {
                    second[i].compare_to_empty().reverse()
                } else {
                    Ordering::Equal
                };
            } else if second_done {
                let mut i = idx;
                while i < first.len() && first[i].is_empty() {
                    i += 1;
                }
                return if i < first.len() {
                    first[i].compare_to_empty()
                } else {
                    Ordering::Equal
                };
            } else {
                let rel = first[idx].compare_semantic(second[idx]);
                if rel != Ordering::Equal {
                    return rel;
                }
                idx += 1;
            }
        }
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.repr == other.repr
    }
}

impl Eq for Version {}

impl Hash for Version {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.repr.hash(state);
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.repr == other.repr {
            return Ordering::Equal;
        }
        let semantic_cmp = self.compare_semantic(other);
        if semantic_cmp != Ordering::Equal {
            return semantic_cmp;
        }
        let item_cmp = if self.semantic_items_override().is_none()
            && other.semantic_items_override().is_none()
        {
            Ordering::Equal
        } else {
            Self::list_compare(self.items(), other.items())
        };
        if item_cmp == Ordering::Equal {
            self.repr.cmp(&other.repr)
        } else {
            item_cmp
        }
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Debug for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Version").field(&self.repr).finish()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repr)
    }
}

impl Default for Version {
    fn default() -> Self {
        Self::zero()
    }
}

impl AsRef<str> for Version {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for Version {
    type Err = ParseVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| ParseVersionError::new(format!("invalid version: {s}")))
    }
}

impl From<&str> for Version {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for Version {
    fn from(s: String) -> Self {
        Self::new(s)
    }
}
