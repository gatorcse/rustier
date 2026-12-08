/// Validates a Maven coordinate value (groupId, artifactId, or version),
/// rejecting `'/'` and `'\\'` characters.
pub fn validate_coordinate<'a>(value: &'a str, name: &str) -> Result<&'a str, String> {
    if value.contains('/') {
        Err(format!("{name} {value} contains invalid '/' character"))
    } else if value.contains('\\') {
        Err(format!("{name} {value} contains invalid '\\' character"))
    } else {
        Ok(value)
    }
}
