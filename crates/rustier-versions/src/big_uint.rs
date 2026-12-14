use std::cmp::Ordering;
use std::fmt;

/// Arbitrary-precision non-negative integer stored as canonical decimal ASCII digits.
///
/// Canonical invariant: `digits` is non-empty, contains only `'0'..='9'`, and has no
/// leading `'0'` unless the value is `"0"`.
///
/// Use a typed key for collection lookups because `BigUint` and `str` have
/// different orderings. `as_str()` and `AsRef<str>` provide string access.
///
/// ```compile_fail
/// use rustier_versions::BigUint;
/// let set = std::collections::BTreeSet::<BigUint>::new();
/// set.contains("10");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BigUint {
    digits: String,
}

impl BigUint {
    /// Parses a decimal digit string, stripping leading zeros (`""` and `"000"` become `"0"`).
    ///
    /// # Panics
    /// Panics if `s` contains non-ASCII-digit characters.
    pub(crate) fn from_digits(s: &str) -> Self {
        assert!(
            s.bytes().all(|b| b.is_ascii_digit()),
            "BigUint::from_digits expected ASCII digits, got {s:?}"
        );
        let trimmed = s.trim_start_matches('0');
        if trimmed.is_empty() {
            Self::zero()
        } else {
            Self {
                digits: trimmed.to_owned(),
            }
        }
    }

    /// Returns `0`.
    #[must_use]
    pub fn zero() -> Self {
        Self {
            digits: "0".to_owned(),
        }
    }

    /// Returns `true` if the value is `0`.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.digits == "0"
    }

    /// Returns the canonical decimal representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.digits
    }

    /// Returns `self + 1`.
    #[must_use]
    pub(crate) fn next(&self) -> Self {
        let mut bytes = self.digits.as_bytes().to_vec();
        let mut carry = true;
        for b in bytes.iter_mut().rev() {
            if *b == b'9' {
                *b = b'0';
            } else {
                *b += 1;
                carry = false;
                break;
            }
        }
        if carry {
            bytes.insert(0, b'1');
        }
        // SAFETY: `bytes` only contains ASCII digits `'0'..='9'` with no leading zero.
        let digits = String::from_utf8(bytes).expect("ASCII digits are valid UTF-8");
        Self { digits }
    }

    /// Returns `Some(self - 1)` if `self > 0`, or `None` if `self == 0`.
    #[must_use]
    pub fn checked_pred(&self) -> Option<Self> {
        if self.is_zero() {
            return None;
        }
        let mut bytes = self.digits.as_bytes().to_vec();
        for b in bytes.iter_mut().rev() {
            if *b == b'0' {
                *b = b'9';
            } else {
                *b -= 1;
                break;
            }
        }
        let s = std::str::from_utf8(&bytes).expect("ASCII digits are valid UTF-8");
        Some(Self::from_digits(s))
    }

    /// Compares this non-negative integer against a signed 32-bit integer.
    #[must_use]
    pub(crate) fn cmp_i32(&self, other: i32) -> Ordering {
        if other < 0 {
            Ordering::Greater
        } else {
            self.cmp(&Self::from(other as u32))
        }
    }
}

impl Ord for BigUint {
    fn cmp(&self, other: &Self) -> Ordering {
        self.digits
            .len()
            .cmp(&other.digits.len())
            .then_with(|| self.digits.cmp(&other.digits))
    }
}

impl PartialOrd for BigUint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for BigUint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.digits)
    }
}

impl AsRef<str> for BigUint {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl From<u32> for BigUint {
    fn from(value: u32) -> Self {
        Self {
            digits: value.to_string(),
        }
    }
}

impl From<u64> for BigUint {
    fn from(value: u64) -> Self {
        Self {
            digits: value.to_string(),
        }
    }
}

impl From<u128> for BigUint {
    fn from(value: u128) -> Self {
        Self {
            digits: value.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BigUint;

    #[test]
    fn big_uint_sanity() {
        assert_eq!(BigUint::from_digits("000").as_str(), "0");
        assert_eq!(BigUint::from_digits("001").as_str(), "1");
    }
}
