use crate::BigUint;

fn find_tag_start(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    (0..bytes.len().saturating_sub(1))
        .find(|&i| bytes[i] == b'-' && bytes[i + 1].is_ascii_alphabetic())
}

fn from_simple_version(version: &str) -> Option<String> {
    let stripped = match find_tag_start(version) {
        Some(idx) => &version[..idx],
        None => version,
    };

    let dot_idx = stripped.rfind('.')?;
    let (base, last_part) = stripped.split_at(dot_idx + 1);
    if last_part.is_empty() || !last_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = BigUint::from_digits(last_part);
    num.checked_pred().map(|pred| format!("{base}{pred}"))
}

/// Guesses the stable version preceding `version`, if possible.
///
/// For a version with build metadata (`1.2.3+4-abcdef`), returns the part before
/// `+` when it has no pre-release tag (`-[A-Za-z]`). Otherwise, decrements the
/// trailing numeric segment (`1.2.3` or `1.2.3-RC1` -> `1.2.2`).
#[must_use]
pub fn previous_stable_version(version: &str) -> Option<String> {
    if let Some(plus_idx) = version.find('+') {
        let stripped = &version[..plus_idx];
        if find_tag_start(stripped).is_none() {
            stripped
                .bytes()
                .any(|b| b.is_ascii_digit() && b != b'0')
                .then(|| stripped.to_owned())
        } else {
            from_simple_version(stripped)
        }
    } else {
        from_simple_version(version)
    }
}
