use std::borrow::Cow;

/// Maps known ISO-8859-1 HTML entity references (like `&nbsp;` or `&copy;`) to
/// XML numeric character references so POMs without an HTML DTD parse cleanly.
#[must_use]
pub fn map_html_entity(s: &str) -> Option<&'static str> {
    let rep = match s {
        "&nbsp;" => "&#160;",
        "&iexcl;" => "&#161;",
        "&cent;" => "&#162;",
        "&pound;" => "&#163;",
        "&curren;" => "&#164;",
        "&yen;" => "&#165;",
        "&brvbar;" => "&#166;",
        "&sect;" => "&#167;",
        "&uml;" => "&#168;",
        "&copy;" => "&#169;",
        "&ordf;" => "&#170;",
        "&laquo;" => "&#171;",
        "&not;" => "&#172;",
        "&shy;" => "&#173;",
        "&reg;" => "&#174;",
        "&macr;" => "&#175;",
        "&deg;" => "&#176;",
        "&plusmn;" => "&#177;",
        "&acute;" => "&#180;",
        "&micro;" => "&#181;",
        "&para;" => "&#182;",
        "&middot;" => "&#183;",
        "&cedil;" => "&#184;",
        "&ordm;" => "&#186;",
        "&raquo;" => "&#187;",
        "&iquest;" => "&#191;",
        "&Agrave;" => "&#192;",
        "&Aacute;" => "&#193;",
        "&Acirc;" => "&#194;",
        "&Atilde;" => "&#195;",
        "&Auml;" => "&#196;",
        "&Aring;" => "&#197;",
        "&AElig;" => "&#198;",
        "&Ccedil;" => "&#199;",
        "&Egrave;" => "&#200;",
        "&Eacute;" => "&#201;",
        "&Ecirc;" => "&#202;",
        "&Euml;" => "&#203;",
        "&Igrave;" => "&#204;",
        "&Iacute;" => "&#205;",
        "&Icirc;" => "&#206;",
        "&Iuml;" => "&#207;",
        "&ETH;" => "&#208;",
        "&Ntilde;" => "&#209;",
        "&Ograve;" => "&#210;",
        "&Oacute;" => "&#211;",
        "&Ocirc;" => "&#212;",
        "&Otilde;" => "&#213;",
        "&Ouml;" => "&#214;",
        "&times;" => "&#215;",
        "&Oslash;" => "&#216;",
        "&Ugrave;" => "&#217;",
        "&Uacute;" => "&#218;",
        "&Ucirc;" => "&#219;",
        "&Uuml;" => "&#220;",
        "&Yacute;" => "&#221;",
        "&THORN;" => "&#222;",
        "&szlig;" => "&#223;",
        "&agrave;" => "&#224;",
        "&aacute;" => "&#225;",
        "&acirc;" => "&#226;",
        "&atilde;" => "&#227;",
        "&auml;" => "&#228;",
        "&aring;" => "&#229;",
        "&aelig;" => "&#230;",
        "&ccedil;" => "&#231;",
        "&egrave;" => "&#232;",
        "&eacute;" => "&#233;",
        "&ecirc;" => "&#234;",
        "&euml;" => "&#235;",
        "&igrave;" => "&#236;",
        "&iacute;" => "&#237;",
        "&icirc;" => "&#238;",
        "&iuml;" => "&#239;",
        "&eth;" => "&#240;",
        "&ntilde;" => "&#241;",
        "&ograve;" => "&#242;",
        "&oacute;" => "&#243;",
        "&ocirc;" => "&#244;",
        "&otilde;" => "&#245;",
        "&ouml;" => "&#246;",
        "&divide;" => "&#247;",
        "&oslash;" => "&#248;",
        "&ugrave;" => "&#249;",
        "&uacute;" => "&#250;",
        "&ucirc;" => "&#251;",
        "&uuml;" => "&#252;",
        "&yacute;" => "&#253;",
        "&thorn;" => "&#254;",
        "&yuml;" => "&#255;",
        _ => return None,
    };
    Some(rep)
}

/// Strips any leading UTF-8 BOM (`\u{FEFF}`) and replaces known undeclared HTML
/// entities (`&nbsp;`, `&copy;`, ...) with XML numeric character references.
#[must_use]
pub fn preprocess_xml(input: &str) -> Cow<'_, str> {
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
        let max_end = (amp_idx + 12).min(s.len());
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
                buf.push_str(rep);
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
