use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::error::PomError;
use crate::maven::entities::preprocess_xml;
use crate::versions::DateTime;

/// Minimal XML DOM node for Maven POM and `maven-metadata.xml` parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XmlNode {
    Element {
        label: String,
        attributes: Vec<(String, String)>,
        children: Vec<XmlNode>,
    },
    Text(String),
}

impl XmlNode {
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Element { label, .. } => label,
            Self::Text(_) => "",
        }
    }

    #[must_use]
    pub fn is_element(&self) -> bool {
        matches!(self, Self::Element { .. })
    }

    #[must_use]
    pub fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }

    #[must_use]
    pub fn children(&self) -> &[Self] {
        match self {
            Self::Element { children, .. } => children,
            Self::Text(_) => &[],
        }
    }

    #[must_use]
    pub fn attributes(&self) -> &[(String, String)] {
        match self {
            Self::Element { attributes, .. } => attributes,
            Self::Text(_) => &[],
        }
    }

    /// Concatenates all descendant text nodes inside this node (ignoring comments).
    #[must_use]
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        match self {
            Self::Text(t) => out.push_str(t),
            Self::Element { children, .. } => {
                for c in children {
                    c.collect_text(out);
                }
            }
        }
    }

    /// Returns the first direct child element with `label`.
    #[must_use]
    pub fn child(&self, label: &str) -> Option<&Self> {
        self.children()
            .iter()
            .find(|c| c.is_element() && c.label() == label)
    }

    /// Returns the concatenated text content of the first direct child with `label`, if any.
    #[must_use]
    pub fn child_text(&self, label: &str) -> Option<String> {
        self.child(label).map(Self::text_content)
    }

    /// Same as [`XmlNode::child_text`], returning `Err(PomError::MissingField)` when missing.
    pub fn required_child_text(&self, label: &str, description: &str) -> Result<String, PomError> {
        self.child_text(label)
            .ok_or_else(|| PomError::MissingField(format!("{description} not found")))
    }
}

fn local_name(raw_name: &[u8]) -> Result<String, PomError> {
    let s = std::str::from_utf8(raw_name).map_err(|e| PomError::Xml(e.to_string()))?;
    // Strip optional XML namespace prefix if present (preserving local element name).
    let name = s.rsplit_once(':').map_or(s, |(_, local)| local);
    Ok(name.to_owned())
}

fn read_attributes(e: &BytesStart<'_>) -> Result<Vec<(String, String)>, PomError> {
    let mut attrs = Vec::new();
    for attr_res in e.attributes() {
        let attr = attr_res.map_err(|err| PomError::Xml(err.to_string()))?;
        let key = std::str::from_utf8(attr.key.as_ref())
            .map_err(|err| PomError::Xml(err.to_string()))?
            .to_owned();
        let val = attr
            .unescape_value()
            .map_err(|err| PomError::Xml(err.to_string()))?
            .into_owned();
        attrs.push((key, val));
    }
    Ok(attrs)
}

fn push_text(stack: &mut [XmlNode], text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(XmlNode::Element { children, .. }) = stack.last_mut() {
        if let Some(XmlNode::Text(prev)) = children.last_mut() {
            prev.push_str(text);
        } else {
            children.push(XmlNode::Text(text.to_owned()));
        }
    }
}

/// Parses XML into an [`XmlNode`] without resolving any external DTDs or entities.
pub fn parse_xml(input: &str) -> Result<XmlNode, PomError> {
    let preprocessed = preprocess_xml(input);
    let mut reader = Reader::from_str(&preprocessed);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let label = local_name(e.name().as_ref())?;
                let attributes = read_attributes(&e)?;
                stack.push(XmlNode::Element {
                    label,
                    attributes,
                    children: Vec::new(),
                });
            }
            Ok(Event::Empty(e)) => {
                let label = local_name(e.name().as_ref())?;
                let attributes = read_attributes(&e)?;
                let elem = XmlNode::Element {
                    label,
                    attributes,
                    children: Vec::new(),
                };
                if let Some(XmlNode::Element { children, .. }) = stack.last_mut() {
                    children.push(elem);
                } else if root.is_none() {
                    root = Some(elem);
                } else {
                    return Err(PomError::Xml("Multiple root XML elements".to_owned()));
                }
            }
            Ok(Event::End(_)) => {
                let finished = stack
                    .pop()
                    .ok_or_else(|| PomError::Xml("Unexpected closing XML tag".to_owned()))?;
                if let Some(XmlNode::Element { children, .. }) = stack.last_mut() {
                    children.push(finished);
                } else if root.is_none() {
                    root = Some(finished);
                } else {
                    return Err(PomError::Xml("Multiple root XML elements".to_owned()));
                }
            }
            Ok(Event::Text(e)) => {
                let text = e
                    .unescape()
                    .map_err(|err| PomError::UnresolvedEntity(err.to_string()))?;
                push_text(&mut stack, &text);
            }
            Ok(Event::CData(e)) => {
                let text = std::str::from_utf8(e.as_ref())
                    .map_err(|err| PomError::Xml(err.to_string()))?;
                push_text(&mut stack, text);
            }
            Ok(Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_)) => {}
            Ok(Event::Eof) => break,
            Err(err) => return Err(PomError::Xml(err.to_string())),
        }
    }

    if !stack.is_empty() {
        return Err(PomError::Xml("Unclosed XML element".to_owned()));
    }

    root.ok_or_else(|| PomError::Xml("Empty XML document".to_owned()))
}

/// Parses a 14-digit Maven metadata timestamp (`YYYYMMDDHHMMSS`).
#[must_use]
pub fn parse_date_time(s: &str) -> Option<DateTime> {
    let trimmed = s.trim();
    if trimmed.len() == 14 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        Some(DateTime {
            year: trimmed[0..4].parse().ok()?,
            month: trimmed[4..6].parse().ok()?,
            day: trimmed[6..8].parse().ok()?,
            hour: trimmed[8..10].parse().ok()?,
            minute: trimmed[10..12].parse().ok()?,
            second: trimmed[12..14].parse().ok()?,
        })
    } else {
        None
    }
}
