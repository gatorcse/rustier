use std::collections::BTreeMap;

use rustier_versions::VersionConstraint;

use crate::definitions::{
    Classifier, Configuration, Extension, Module, ModuleName, Organization, Type,
};
use crate::dependency::{
    BomDependency, Dependency, DependencyManagementKey, DependencyManagementValues,
};
use crate::error::ParseError;
use crate::exclusions::MinimizedExclusions;
use crate::parse::scala::{JavaOrScalaDependency, JavaOrScalaModule};
use crate::validation::validate_coordinate;

fn parse_module_attributes(raw_name: &str) -> Result<(&str, BTreeMap<String, String>), ParseError> {
    let mut parts = raw_name.split(';');
    let name = parts.next().unwrap_or("");
    let mut attrs = BTreeMap::new();
    for attr in parts {
        let Some((k, v)) = attr.split_once('=') else {
            return Err(ParseError::Message(format!(
                "Malformed module attribute '{attr}' in '{raw_name}'"
            )));
        };
        if k.is_empty() {
            return Err(ParseError::Message(format!(
                "Empty attribute key in '{raw_name}'"
            )));
        }
        attrs.insert(k.to_owned(), v.to_owned());
    }
    Ok((name, attrs))
}

/// Parses a module coordinate (`org:name`, `org::name`, or `org:::name`, optionally
/// with `;k=v` attributes).
pub fn parse_java_or_scala_module(s: &str) -> Result<JavaOrScalaModule, ParseError> {
    let Some((org_raw, after_first)) = s.split_once(':') else {
        return Err(ParseError::Message(format!("Malformed module: {s}")));
    };
    let (rest, full_cross_opt) = if let Some(r) = after_first.strip_prefix("::") {
        (r, Some(true))
    } else if let Some(r) = after_first.strip_prefix(':') {
        (r, Some(false))
    } else {
        (after_first, None)
    };

    if org_raw.is_empty() || rest.is_empty() || rest.contains(':') {
        return Err(ParseError::Message(format!("Malformed module: {s}")));
    }

    let (name_raw, attrs) = parse_module_attributes(rest)?;
    if name_raw.is_empty() {
        return Err(ParseError::Message(format!("Malformed module: {s}")));
    }

    let org_err = validate_coordinate(org_raw, "organization").err();
    let name_err = validate_coordinate(name_raw, "module name").err();
    match (org_err, name_err) {
        (Some(e1), Some(e2)) => return Err(ParseError::Message(format!("{e1}, {e2}"))),
        (Some(e), None) | (None, Some(e)) => return Err(ParseError::Message(e)),
        (None, None) => {}
    }

    let module = Module::with_attributes(
        Organization(org_raw.to_owned()),
        ModuleName(name_raw.to_owned()),
        attrs,
    );

    Ok(match full_cross_opt {
        None => JavaOrScalaModule::Java(module),
        Some(full_cross_version) => JavaOrScalaModule::Scala {
            base_module: module,
            full_cross_version,
        },
    })
}

/// Parses a module coordinate and resolves any Scala cross-version suffix against
/// `default_scala_version`.
pub fn parse_module(s: &str, default_scala_version: &str) -> Result<Module, ParseError> {
    parse_java_or_scala_module(s).map(|m| m.module_for_scala_version(default_scala_version))
}

/// Parses `org:name:version` or `org::name:version` into `(Module, VersionConstraint)`.
pub fn parse_module_version(
    input: &str,
    default_scala_version: &str,
) -> Result<(Module, VersionConstraint), ParseError> {
    let parts: Vec<&str> = input.splitn(4, ':').collect();
    match parts.as_slice() {
        [org, raw_name, version] => {
            let m = parse_module(&format!("{org}:{raw_name}"), default_scala_version)?;
            validate_coordinate(version, "version")?;
            Ok((m, VersionConstraint::new(*version)))
        }
        [org, "", raw_name, version] => {
            let m = parse_module(&format!("{org}::{raw_name}"), default_scala_version)?;
            validate_coordinate(version, "version")?;
            Ok((m, VersionConstraint::new(*version)))
        }
        _ => Err(ParseError::Message(format!(
            "Malformed dependency: {input}"
        ))),
    }
}

/// Splits `input` at top-level commas (outside `[...]` or `(...)` brackets).
fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (idx, ch) in input.char_indices() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

struct ParsedCoordinate<'a> {
    org: &'a str,
    raw_name: &'a str,
    version: &'a str,
    config: Option<&'a str>,
    scala_full_cross: Option<bool>,
    with_platform_suffix: bool,
}

fn parse_coordinate_part(coord: &str) -> Result<ParsedCoordinate<'_>, ParseError> {
    // Check `:::`, `::`, or `:` immediately after organization.
    let Some((org, after_first)) = coord.split_once(':') else {
        return Err(ParseError::Message(format!(
            "Malformed dependency: {coord}"
        )));
    };
    let (after_org, scala_full_cross) = if let Some(r) = after_first.strip_prefix("::") {
        (r, Some(true))
    } else if let Some(r) = after_first.strip_prefix(':') {
        (r, Some(false))
    } else {
        (after_first, None)
    };

    if org.is_empty() || after_org.is_empty() || after_org.starts_with(':') {
        return Err(ParseError::Message(format!(
            "Malformed dependency: {coord}"
        )));
    }

    // `after_org` can be:
    // - `name` (empty version, no config)
    // - `name::ver[:config]` (when scala_full_cross.is_some(), `::` indicates platform suffix)
    // - `name:ver[:config]`
    let (raw_name, after_name, with_platform_suffix) = match after_org.split_once(':') {
        Some((n, rest)) => {
            if scala_full_cross.is_some()
                && let Some(after_double) = rest.strip_prefix(':')
            {
                if after_double.starts_with(':') {
                    return Err(ParseError::Message(format!(
                        "Malformed dependency: {coord}"
                    )));
                }
                (n, Some(after_double), true)
            } else if rest.starts_with(':') {
                return Err(ParseError::Message(format!(
                    "Malformed dependency: {coord}"
                )));
            } else {
                (n, Some(rest), false)
            }
        }
        None => (after_org, None, false),
    };

    if raw_name.is_empty() {
        return Err(ParseError::Message(format!(
            "Malformed dependency: {coord}"
        )));
    }

    let (version, config) = match after_name {
        None => ("", None),
        Some(rest) => match rest.split_once(':') {
            Some((v, c)) => {
                if v.is_empty() || c.contains(':') {
                    return Err(ParseError::Message(format!(
                        "Malformed dependency: {coord}"
                    )));
                }
                (v.trim(), Some(c))
            }
            None => (rest.trim(), None),
        },
    };

    Ok(ParsedCoordinate {
        org,
        raw_name,
        version,
        config,
        scala_full_cross,
        with_platform_suffix,
    })
}

fn parse_excluded_module(raw: &str) -> Result<JavaOrScalaModule, ParseError> {
    let Some((org, after_first)) = raw.split_once('%') else {
        return Err(ParseError::Message(format!(
            "Unrecognized excluded module: {raw}"
        )));
    };
    let mod_str = if let Some(name) = after_first.strip_prefix("%%") {
        format!("{org}:::{name}")
    } else if let Some(name) = after_first.strip_prefix('%') {
        format!("{org}::{name}")
    } else {
        format!("{org}:{after_first}")
    };
    if mod_str.contains('%') {
        return Err(ParseError::Message(format!(
            "Unrecognized excluded module: {raw}"
        )));
    }
    parse_java_or_scala_module(&mod_str)
        .map_err(|_| ParseError::Message(format!("Unrecognized excluded module: {raw}")))
}

fn parse_bom_or_override_triple(
    raw: &str,
    kind: &str,
) -> Result<(Organization, ModuleName, VersionConstraint), ParseError> {
    let parts: Vec<&str> = raw.split('%').collect();
    if parts.len() != 3 || parts[0].is_empty() || parts[1].is_empty() {
        return Err(ParseError::Message(format!(
            "Invalid {kind} value '{raw}' (expected org%name%version)"
        )));
    }
    validate_coordinate(parts[0], "organization")?;
    validate_coordinate(parts[1], "module name")?;
    validate_coordinate(parts[2], "version")?;
    Ok((
        Organization(parts[0].to_owned()),
        ModuleName(parts[1].to_owned()),
        VersionConstraint::new(parts[2]),
    ))
}

fn validate_extra_attributes(
    attrs: &BTreeMap<String, String>,
    dep: &str,
    valid_keys: &[&str],
) -> Result<(), ParseError> {
    let extra: Vec<&String> = attrs
        .keys()
        .filter(|k| !k.starts_with("variant.") && !valid_keys.contains(&k.as_str()))
        .collect();
    if extra.is_empty() {
        Ok(())
    } else {
        let invalid_list: Vec<String> = extra.iter().map(|k| format!("{k} in {dep}")).collect();
        Err(ParseError::Message(format!(
            "The only attributes allowed are: {} and variant.* . The following are invalid: {}",
            valid_keys.join(", "),
            invalid_list.join(", ")
        )))
    }
}

/// Parses a dependency coordinate and its comma-separated parameters without resolving
/// Scala cross-version suffixes.
pub fn parse_java_or_scala_dependency_params(
    input: &str,
    default_configuration: Configuration,
) -> Result<(JavaOrScalaDependency, BTreeMap<String, String>), ParseError> {
    let mut parts = split_top_level_commas(input);
    let coord_str = parts.remove(0);
    let coord = parse_coordinate_part(coord_str)?;

    let (name_raw, mod_attrs) = parse_module_attributes(coord.raw_name)?;
    if name_raw.is_empty() {
        return Err(ParseError::Message(format!(
            "Malformed dependency: {input}"
        )));
    }

    validate_coordinate(coord.org, "organization")?;
    validate_coordinate(name_raw, "module name")?;
    validate_coordinate(coord.version, "version")?;

    let base_module = Module::with_attributes(
        Organization(coord.org.to_owned()),
        ModuleName(name_raw.to_owned()),
        mod_attrs,
    );

    let config = coord
        .config
        .map_or(default_configuration, Configuration::new);
    let mut dep = Dependency::new(base_module, VersionConstraint::new(coord.version))
        .with_configuration(config);

    let mut excludes: Vec<JavaOrScalaModule> = Vec::new();
    let mut extra_params: BTreeMap<String, String> = BTreeMap::new();
    let mut errors: Vec<String> = Vec::new();

    for param in parts {
        let (key, val_opt) = match param.split_once('=') {
            Some((k, v)) if !v.is_empty() => (k, Some(v)),
            Some((k, _)) => (k, None),
            None => (param, None),
        };
        match key {
            "classifier" => match val_opt {
                Some(v) => dep.publication.classifier = Classifier(v.to_owned()),
                None => errors.push("Invalid empty classifier attribute".to_owned()),
            },
            "ext" => match val_opt {
                Some(v) => dep.publication.ext = Extension(v.to_owned()),
                None => errors.push("Invalid empty classifier attribute".to_owned()),
            },
            "type" => match val_opt {
                Some(v) => dep.publication.ty = Type(v.to_owned()),
                None => errors.push("Invalid empty classifier attribute".to_owned()),
            },
            "exclude" => match val_opt {
                Some(v) => match parse_excluded_module(v) {
                    Ok(excl) => excludes.push(excl),
                    Err(e) => errors.push(e.to_string()),
                },
                None => errors.push("Unrecognized excluded module: ".to_owned()),
            },
            "bom" => match val_opt {
                Some(v) => match parse_bom_or_override_triple(v, "BOM") {
                    Ok((org, name, ver)) => {
                        dep.bom_dependencies
                            .push(BomDependency::new(Module::new(org, name), ver));
                    }
                    Err(e) => errors.push(e.to_string()),
                },
                None => errors.push("Invalid empty bom parameter".to_owned()),
            },
            "override" => match val_opt {
                Some(v) => match parse_bom_or_override_triple(v, "override") {
                    Ok((org, name, ver)) => {
                        let dm_key = DependencyManagementKey {
                            organization: org,
                            name,
                            ty: Type::jar(),
                            classifier: Classifier::empty(),
                        };
                        let dm_val = DependencyManagementValues {
                            config: Configuration::empty(),
                            version_constraint: ver,
                            minimized_exclusions: MinimizedExclusions::zero(),
                            optional: None,
                            global: false,
                        };
                        dep.overrides.extend_entries([(dm_key, dm_val)], true);
                    }
                    Err(e) => errors.push(e.to_string()),
                },
                None => errors.push("Invalid empty override parameter".to_owned()),
            },
            _ => {
                extra_params.insert(key.to_owned(), val_opt.unwrap_or("").to_owned());
            }
        }
    }

    if !errors.is_empty() {
        return Err(ParseError::Message(errors.join(", ")));
    }

    validate_extra_attributes(&extra_params, input, &["url"])?;

    let java_or_scala = match coord.scala_full_cross {
        None => JavaOrScalaDependency::Java {
            dependency: dep,
            exclude: excludes,
        },
        Some(full_cross_version) => JavaOrScalaDependency::Scala {
            base_dependency: dep,
            full_cross_version,
            with_platform_suffix: coord.with_platform_suffix,
            exclude: excludes,
        },
    };

    Ok((java_or_scala, extra_params))
}

/// Parses a dependency coordinate and its comma-separated parameters, resolving Scala
/// cross-version suffixes against `default_scala_version`.
pub fn parse_dependency_params(
    input: &str,
    default_scala_version: &str,
    default_configuration: Configuration,
) -> Result<(Dependency, BTreeMap<String, String>), ParseError> {
    let (dep, params) = parse_java_or_scala_dependency_params(input, default_configuration)?;
    Ok((
        dep.dependency_for_scala_version(default_scala_version),
        params,
    ))
}

/// Parses a dependency coordinate (rejecting trailing extra parameters such as `url=...`).
pub fn parse_dependency(
    input: &str,
    default_scala_version: &str,
) -> Result<Dependency, ParseError> {
    parse_dependency_with_config(input, default_scala_version, Configuration::empty())
}

/// Parses a dependency coordinate with an explicit `default_configuration` (rejecting
/// trailing extra parameters such as `url=...`).
pub fn parse_dependency_with_config(
    input: &str,
    default_scala_version: &str,
    default_configuration: Configuration,
) -> Result<Dependency, ParseError> {
    let (dep, params) =
        parse_dependency_params(input, default_scala_version, default_configuration)?;
    if params.is_empty() {
        Ok(dep)
    } else {
        let params_str: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        Err(ParseError::Message(format!(
            "Unexpected parameter(s) not accepted at this point: {}",
            params_str.join(", ")
        )))
    }
}
