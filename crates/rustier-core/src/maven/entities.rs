use std::borrow::Cow;
use std::fmt::Write as _;

/// Maps known HTML named character references (like `&nbsp;`, `&copy;`, `&odash;`) to
/// XML numeric character references so POMs without an HTML DTD parse cleanly.
#[must_use]
fn map_html_entity(s: &str) -> Option<String> {
    if matches!(s, "&lt;" | "&gt;" | "&amp;" | "&quot;" | "&apos;") {
        return None;
    }
    let inner = s.strip_prefix('&')?.strip_suffix(';')?;
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }

    match html_escape::decode_html_entities(s) {
        Cow::Owned(decoded) => {
            let mut out = String::new();
            for ch in decoded.chars() {
                let _ = write!(out, "&#{};", u32::from(ch));
            }
            Some(out)
        }
        Cow::Borrowed(_) => None,
    }
}

/// Strips any leading UTF-8 BOM (`\u{FEFF}`) and replaces known undeclared HTML
/// entities (`&nbsp;`, `&copy;`, ...) with XML numeric character references.
#[must_use]
pub(crate) fn preprocess_xml(input: &str) -> Cow<'_, str> {
    let s = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let Some(first_amp) = s.find('&') else {
        return if s.len() == input.len() {
            Cow::Borrowed(input)
        } else {
            Cow::Borrowed(s)
        };
    };

    let mut out: Option<String> = None;
    let mut read_ptr = 0usize;
    let mut next_amp = Some(first_amp);

    while let Some(amp_idx) = next_amp {
        let search_start = amp_idx + 1;
        let max_end = (amp_idx + 36).min(s.len());
        let replaced = if let Some(rel_semi) = s.as_bytes()[search_start..max_end]
            .iter()
            .position(|&b| b == b';')
        {
            let semi_idx = search_start + rel_semi;
            if let Some(rep) = map_html_entity(&s[amp_idx..=semi_idx]) {
                let buf = out.get_or_insert_with(|| String::with_capacity(s.len()));
                if read_ptr < amp_idx {
                    buf.push_str(&s[read_ptr..amp_idx]);
                }
                buf.push_str(&rep);
                read_ptr = semi_idx + 1;
                true
            } else {
                false
            }
        } else {
            false
        };

        if !replaced && let Some(buf) = out.as_mut() {
            buf.push_str(&s[read_ptr..=amp_idx]);
            read_ptr = amp_idx + 1;
        }

        let scan_from = if replaced { read_ptr } else { amp_idx + 1 };
        next_amp = s[scan_from..].find('&').map(|rel| scan_from + rel);
    }

    match out {
        None => Cow::Borrowed(s),
        Some(mut buf) => {
            if read_ptr < s.len() {
                buf.push_str(&s[read_ptr..]);
            }
            Cow::Owned(buf)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_entities_map_and_preprocess() {
        assert_eq!(map_html_entity("&nbsp;").as_deref(), Some("&#160;"));
        assert_eq!(map_html_entity("&odash;").as_deref(), Some("&#8861;"));
        assert_eq!(map_html_entity("&lt;"), None);
        assert_eq!(map_html_entity("&gt;"), None);
        assert_eq!(map_html_entity("&amp;"), None);
        assert_eq!(map_html_entity("&quot;"), None);
        assert_eq!(map_html_entity("&apos;"), None);
        assert_eq!(map_html_entity("&#160;"), None);
        assert_eq!(map_html_entity("&notanentity;"), None);

        let xml = "\u{FEFF}<p>hello&nbsp;world &amp; &odash; &#160; &bogus;</p>";
        assert_eq!(
            preprocess_xml(xml).as_ref(),
            "<p>hello&#160;world &amp; &#8861; &#160; &bogus;</p>"
        );
        assert_eq!(
            preprocess_xml("&中文字符中文字符 &nbsp;ok").as_ref(),
            "&中文字符中文字符 &#160;ok"
        );
    }
}
