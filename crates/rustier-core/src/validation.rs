use crate::error::ParseError;

/// Validates a Maven coordinate value (groupId, artifactId, or version),
/// rejecting `'/'` and `'\\'` characters.
pub(crate) fn validate_coordinate<'a>(value: &'a str, name: &str) -> Result<&'a str, ParseError> {
    if value.contains('/') {
        Err(ParseError::Message(format!(
            "{name} {value} contains invalid '/' character"
        )))
    } else if value.contains('\\') {
        Err(ParseError::Message(format!(
            "{name} {value} contains invalid '\\' character"
        )))
    } else {
        Ok(value)
    }
}
