use std::collections::{BTreeMap, BTreeSet};

use crate::definitions::Configuration;

/// Computes the transitive closure of configuration inheritance for each key
/// in `configurations`.
#[must_use]
pub fn all_configurations(
    configurations: &BTreeMap<Configuration, Vec<Configuration>>,
) -> BTreeMap<Configuration, BTreeSet<Configuration>> {
    configurations
        .keys()
        .map(|config| {
            let mut visited = BTreeSet::new();
            let mut stack = vec![config.clone()];
            while let Some(c) = stack.pop() {
                if !visited.insert(c.clone()) {
                    continue;
                }
                if let Some(parents) = configurations.get(&c) {
                    for parent in parents {
                        if !visited.contains(parent) {
                            stack.push(parent.clone());
                        }
                    }
                }
            }
            (config.clone(), visited)
        })
        .collect()
}

/// Parses a fallback configuration such as `"default(compile)"` into `("default", "compile")`.
#[must_use]
pub fn with_fallback_config(config: &Configuration) -> Option<(Configuration, Configuration)> {
    let s = config.as_str();
    let open = s.find('(')?;
    let rest = &s[open + 1..];
    let close_rel = rest.find(')')?;
    if open + 1 + close_rel + 1 != s.len() {
        return None;
    }
    let main = &s[..open];
    let fallback = &rest[..close_rel];
    if main.contains('(') || main.contains(')') || fallback.contains('(') || fallback.contains(')')
    {
        return None;
    }
    Some((Configuration::new(main), Configuration::new(fallback)))
}

/// Resolves a configuration with optional fallback (e.g. `default(compile)`) against
/// the set of configurations declared on a project.
#[must_use]
pub fn actual_configuration(
    config: &Configuration,
    configurations: &BTreeSet<Configuration>,
) -> Configuration {
    match with_fallback_config(config) {
        Some((main, fallback)) => {
            if configurations.contains(&main) {
                main
            } else if configurations.contains(&fallback) {
                fallback
            } else {
                config.clone()
            }
        }
        None => config.clone(),
    }
}

/// Computes the parent configuration set of `actual_config` using `configurations`.
#[must_use]
pub fn parent_configurations(
    actual_config: &Configuration,
    configurations: &BTreeMap<Configuration, Vec<Configuration>>,
) -> BTreeSet<Configuration> {
    let mut configs: BTreeSet<Configuration> = BTreeSet::new();
    configs.insert(actual_config.clone());
    let mut acc: BTreeSet<Configuration> = BTreeSet::new();

    while !configs.is_empty() {
        configs.retain(|c| !acc.contains(c));
        if configs.is_empty() {
            break;
        }
        let mut next_configs = BTreeSet::new();
        for c in &configs {
            acc.insert(c.clone());
            if let Some(parents) = configurations.get(c) {
                for p in parents {
                    if !acc.contains(p) {
                        next_configs.insert(p.clone());
                    }
                }
            }
        }
        configs = next_configs;
    }

    acc
}
