use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rustier_core::{
    Configuration, Conflict, Conflicted, Dependency, DependencyTreeNode, Module,
    ModuleVersionConstraint, Project, Resolution, ReverseModuleTree,
};
use rustier_versions::{Version, VersionConstraint, VersionInterval};

use crate::tree::{Tree, TreeRenderOptions};

/// Custom module+version formatter callback used in tree and conflict output.
pub type RenderModuleVersionFn = Arc<dyn Fn(&Module, &str) -> String + Send + Sync>;

/// ANSI color palette used by [`Print`] (`coursier.util.Print.Colors`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Colors {
    pub red: &'static str,
    pub yellow: &'static str,
    pub reset: &'static str,
}

impl Colors {
    #[must_use]
    pub const fn get(enabled: bool) -> Self {
        if enabled {
            Self {
                red: "\x1b[31m",
                yellow: "\x1b[33m",
                reset: "\x1b[0m",
            }
        } else {
            Self {
                red: "",
                yellow: "",
                reset: "",
            }
        }
    }
}

/// Returns `true` when `selected` is considered compatible with `compatible_with`
/// for tree highlighting (`coursier.util.Print.compatibleVersions`).
#[must_use]
pub fn compatible_versions(compatible_with: &VersionConstraint, selected: &Version) -> bool {
    if *compatible_with.interval() == VersionInterval::zero() {
        compatible_with.preferred().is_some_and(|v| {
            v.as_str()
                .split('.')
                .take(2)
                .eq(selected.as_str().split('.').take(2))
        })
    } else {
        compatible_with.interval().contains(selected)
    }
}

/// Options for [`Print::dependency_tree`].
#[derive(Clone, Default)]
pub struct TreeOptions {
    pub roots: Option<Vec<Dependency>>,
    pub print_exclusions: bool,
    pub reverse: bool,
    pub colors: bool,
    pub render_module_version: Option<RenderModuleVersionFn>,
    pub reverse_deduplicate_nodes: bool,
}

fn format_version_or_empty(v: &str) -> &str {
    if v.is_empty() { "\"\"" } else { v }
}

fn default_render_module_version(module: &Module, version: &str) -> String {
    format!("{}:{version}", module.repr())
}

/// Formatting utilities for dependencies, trees, and conflicts (`coursier.util.Print`).
pub struct Print;

impl Print {
    #[must_use]
    pub fn dependency(dep: &Dependency, print_exclusions: bool) -> String {
        let base = format!(
            "{}:{}:{}",
            dep.module.repr(),
            dep.version_constraint.as_str(),
            dep.configuration.as_str()
        );
        if !print_exclusions {
            return base;
        }

        let mut excl: Vec<(String, String)> = dep
            .minimized_exclusions
            .to_set()
            .into_iter()
            .map(|(org, name)| (org.0, name.0))
            .collect();
        excl.sort();

        let mut out = base;
        for (org, name) in excl {
            out.push_str(&format!("\n  exclude({org}, {name})"));
        }
        out
    }

    #[must_use]
    pub fn dependencies_unknown_configs(
        deps: &[Dependency],
        projects: &HashMap<ModuleVersionConstraint, Project>,
        print_exclusions: bool,
        use_final_versions: bool,
        reorder: bool,
    ) -> String {
        let deps0: Vec<Dependency> = if use_final_versions {
            deps.iter()
                .map(|dep| match projects.get(&dep.module_version_constraint()) {
                    Some(proj) => dep.with_version_constraint_conserve(
                        VersionConstraint::from_version(proj.actual_version_or_version().clone()),
                    ),
                    None => dep.clone(),
                })
                .collect()
        } else {
            deps.to_vec()
        };

        let deps1: Vec<Dependency> = if reorder {
            let mut grouped: HashMap<Dependency, Vec<Configuration>> = HashMap::new();
            for dep in deps0 {
                let mut key = dep.clone();
                key.configuration = Configuration::empty();
                key.publication.ty = rustier_core::Type::empty();
                key.publication.classifier = rustier_core::Classifier::empty();
                key.publication.ext = rustier_core::Extension::empty();
                grouped.entry(key).or_default().push(dep.configuration);
            }
            let mut merged: Vec<Dependency> = grouped
                .into_iter()
                .filter_map(|(mut key, mut confs)| {
                    if confs.is_empty() {
                        return None;
                    }
                    confs.sort();
                    confs.dedup();
                    key.configuration = Configuration::join(&confs);
                    Some(key)
                })
                .collect();
            merged.sort_by(|a, b| {
                a.module
                    .organization
                    .cmp(&b.module.organization)
                    .then_with(|| a.module.name.cmp(&b.module.name))
                    .then_with(|| a.module.repr().cmp(&b.module.repr()))
                    .then_with(|| a.version_constraint.compare(&b.version_constraint))
            });
            merged
        } else {
            deps0
        };

        let mut lines: Vec<String> = deps1
            .iter()
            .map(|d| Self::dependency(d, print_exclusions))
            .collect();
        if reorder {
            let mut seen = HashSet::new();
            lines.retain(|l| seen.insert(l.clone()));
        }
        lines.join("\n")
    }

    #[must_use]
    pub fn dependency_tree(resolution: &Resolution, options: &TreeOptions) -> String {
        let colors = Colors::get(options.colors);
        let render_mv = |m: &Module, v: &str| match &options.render_module_version {
            Some(f) => f(m, v),
            None => default_render_module_version(m, v),
        };

        if options.reverse {
            let explicit_modules: Option<Vec<Module>> = options.roots.as_ref().map(|explicit| {
                let mut seen_mods = HashSet::new();
                let mut roots_vec = Vec::new();
                for dep in explicit {
                    if seen_mods.insert(dep.module.clone()) {
                        roots_vec.push(dep.module.clone());
                    }
                }
                roots_vec.sort_by(|a, b| {
                    a.organization
                        .0
                        .cmp(&b.organization.0)
                        .then_with(|| a.name.0.cmp(&b.name.0))
                        .then_with(|| a.name_with_attributes().cmp(&b.name_with_attributes()))
                });
                roots_vec
            });

            let rev_roots = ReverseModuleTree::new(
                resolution,
                explicit_modules.as_deref(),
                options.print_exclusions,
            );

            let tree = Tree::new(rev_roots, |node: &ReverseModuleTree| {
                node.dependees()
                    .into_iter()
                    .filter(|dep_tree| {
                        dep_tree.module != node.module || !dep_tree.dependees().is_empty()
                    })
                    .collect()
            });

            tree.custom_render(
                &TreeRenderOptions {
                    deduplicate_nodes: options.reverse_deduplicate_nodes,
                    ..TreeRenderOptions::default()
                },
                |node| {
                    if node.excluded_depends_on {
                        format!(
                            "{}(excluded by){} {}",
                            colors.yellow,
                            colors.reset,
                            render_mv(&node.module, node.retained_version.as_str())
                        )
                    } else if node.depends_on_version_constraint.as_str()
                        == node.depends_on_retained_version.as_str()
                    {
                        render_mv(&node.module, node.retained_version.as_str())
                    } else {
                        let compat = compatible_versions(
                            &node.depends_on_version_constraint,
                            &node.depends_on_retained_version,
                        );
                        let color = if compat { colors.yellow } else { colors.red };
                        format!(
                            "{} {color}{} -> {}{}",
                            render_mv(&node.module, node.retained_version.as_str()),
                            render_mv(
                                &node.depends_on_module,
                                node.depends_on_version_constraint.as_str()
                            ),
                            node.depends_on_retained_version.as_str(),
                            colors.reset
                        )
                    }
                },
            )
        } else {
            let roots0 = options
                .roots
                .as_deref()
                .unwrap_or(&resolution.root_dependencies);
            let t = DependencyTreeNode::roots_from(resolution, roots0, options.print_exclusions);
            let retained_map = resolution.retained_versions_loose();
            let tree = Tree::new(t, |node: &DependencyTreeNode| {
                node.children(resolution, options.print_exclusions)
                    .into_iter()
                    .filter(|c| !c.endorsed)
                    .collect()
            });

            tree.render(|node| {
                render_forward_node(
                    &node.dependency.module,
                    &node.dependency.version_constraint,
                    node.excluded,
                    retained_map.get(&node.dependency.module),
                    &colors,
                    &render_mv,
                )
            })
        }
    }

    #[must_use]
    pub fn conflicts(conflicts: &[Conflict]) -> Vec<String> {
        let mut indices: HashMap<&Module, usize> = HashMap::new();
        for (idx, c) in conflicts.iter().enumerate() {
            indices.insert(&c.module, idx);
        }

        let mut grouped: HashMap<&Module, Vec<&Conflict>> = HashMap::new();
        for c in conflicts {
            grouped.entry(&c.module).or_default().push(c);
        }

        let mut entries: Vec<(&Module, Vec<&Conflict>)> = grouped.into_iter().collect();
        entries.sort_by_key(|(m, _)| indices[m]);

        entries
            .into_iter()
            .map(|(mod0, list)| {
                let messages: Vec<(String, String)> = list
                    .iter()
                    .map(|c| {
                        let extra = if c.was_excluded {
                            " (and excluded it)"
                        } else {
                            ""
                        };
                        (
                            format!(
                                "{}:{}",
                                c.dependee_module.repr(),
                                c.dependee_version_constraint.as_str()
                            ),
                            format!(
                                "wanted version {}{extra}",
                                c.wanted_version_constraint.as_str()
                            ),
                        )
                    })
                    .collect();

                let body: String = aligned(&messages)
                    .into_iter()
                    .map(|line| format!("  {line}\n"))
                    .collect();
                format!(
                    "{}:{} was selected, but\n{body}",
                    mod0.repr(),
                    list[0].version.as_str()
                )
            })
            .collect()
    }

    #[must_use]
    pub fn conflicted_repr(conflicted: &Conflicted, colors: &Colors) -> String {
        let tree = Tree::new(vec![conflicted.tree.clone()], |node: &ReverseModuleTree| {
            node.dependees()
        });
        let tree_repr = tree.render(|node| {
            if node.excluded_depends_on {
                format!(
                    "{}(excluded by){} {}:{}",
                    colors.yellow,
                    colors.reset,
                    node.module.repr(),
                    format_version_or_empty(node.retained_version.as_str())
                )
            } else if node.depends_on_version_constraint.as_str()
                != node.depends_on_retained_version.as_str()
            {
                let compat = compatible_versions(
                    &node.depends_on_version_constraint,
                    &node.depends_on_retained_version,
                );
                let color = if compat { colors.yellow } else { colors.red };
                format!(
                    "{}:{} {color}wants {}:{}{}",
                    node.module.repr(),
                    format_version_or_empty(node.retained_version.as_str()),
                    node.depends_on_module.repr(),
                    format_version_or_empty(node.depends_on_version_constraint.as_str()),
                    colors.reset
                )
            } else {
                format!(
                    "{}:{}",
                    node.module.repr(),
                    format_version_or_empty(node.retained_version.as_str())
                )
            }
        });

        let compat = compatible_versions(
            &conflicted.tree.depends_on_version_constraint,
            &conflicted.tree.depends_on_retained_version,
        );
        let color = if compat { colors.yellow } else { colors.red };
        format!(
            "\n{}:{color}{}{} ({} wanted)\n{tree_repr}",
            conflicted.tree.depends_on_module.repr(),
            format_version_or_empty(conflicted.tree.depends_on_retained_version.as_str()),
            colors.reset,
            format_version_or_empty(conflicted.tree.depends_on_version_constraint.as_str())
        )
    }

    #[must_use]
    pub fn conflicting_dependencies_error_message(
        resolution: &Resolution,
        render_module_version: Option<&RenderModuleVersionFn>,
        colors: &Colors,
    ) -> String {
        let render_mv = |m: &Module, v: &str| match render_module_version {
            Some(f) => f(m, v),
            None => default_render_module_version(m, v),
        };

        let mut roots: Vec<Module> = resolution
            .conflicts
            .iter()
            .map(|d| d.module.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        roots.sort_by(|a, b| {
            a.organization
                .0
                .cmp(&b.organization.0)
                .then_with(|| a.name.0.cmp(&b.name.0))
                .then_with(|| a.name_with_attributes().cmp(&b.name_with_attributes()))
        });

        let trees = ReverseModuleTree::new(resolution, Some(&roots), false);
        let mut rendered_trees = Vec::with_capacity(trees.len());

        for t in trees {
            let dependees = t.dependees();
            let tree = Tree::new(dependees.clone(), |node: &ReverseModuleTree| {
                node.dependees()
                    .into_iter()
                    .filter(|d| !d.endorsed_depends_on)
                    .collect()
            });
            let rendered = tree.custom_render(
                &TreeRenderOptions {
                    assume_top_root: false,
                    extra_prefix: "  ",
                    extra_separator: Some(""),
                    deduplicate_nodes: false,
                },
                |node| {
                    if node.excluded_depends_on {
                        format!(
                            "{}(excluded by){} {}",
                            colors.yellow,
                            colors.reset,
                            render_mv(
                                &node.module,
                                format_version_or_empty(node.retained_version.as_str())
                            )
                        )
                    } else if node.depends_on_module == t.module {
                        let (retained_ver, compat) = if node.retained_version.as_str().is_empty()
                            && node.module == node.depends_on_module
                        {
                            (node.reconciled_version_constraint.as_str(), true)
                        } else {
                            (
                                node.retained_version.as_str(),
                                compatible_versions(
                                    &node.depends_on_version_constraint,
                                    &node.depends_on_retained_version,
                                ),
                            )
                        };
                        let color = if compat { colors.yellow } else { colors.red };
                        let endorsed = if node.endorsed_depends_on {
                            " (endorsed dependency)"
                        } else {
                            ""
                        };
                        format!(
                            "{} {color}wants {}{endorsed}{}",
                            render_mv(&node.module, retained_ver),
                            format_version_or_empty(node.depends_on_version_constraint.as_str()),
                            colors.reset
                        )
                    } else if node.depends_on_version_constraint.as_str()
                        != node.depends_on_retained_version.as_str()
                    {
                        let compat = compatible_versions(
                            &node.depends_on_version_constraint,
                            &node.depends_on_retained_version,
                        );
                        let color = if compat { colors.yellow } else { colors.red };
                        let endorsed = if node.endorsed_depends_on {
                            " (endorsed dependency)"
                        } else {
                            ""
                        };
                        format!(
                            "{} {color}wants {}{endorsed}{}",
                            render_mv(
                                &node.module,
                                format_version_or_empty(node.retained_version.as_str())
                            ),
                            render_mv(
                                &node.depends_on_module,
                                format_version_or_empty(
                                    node.depends_on_version_constraint.as_str()
                                )
                            ),
                            colors.reset
                        )
                    } else {
                        render_mv(
                            &node.module,
                            format_version_or_empty(node.retained_version.as_str()),
                        )
                    }
                },
            );

            let mut want_versions: Vec<VersionConstraint> = Vec::new();
            for d in &dependees {
                if !want_versions.contains(&d.depends_on_version_constraint) {
                    want_versions.push(d.depends_on_version_constraint.clone());
                }
            }
            want_versions.sort_by(|a, b| {
                let key = |vc: &VersionConstraint| {
                    let sort_with = vc
                        .preferred()
                        .cloned()
                        .or_else(|| vc.interval().from.clone())
                        .unwrap_or_else(Version::zero);
                    (vc.preferred().is_none(), sort_with)
                };
                key(a).cmp(&key(b))
            });

            let wants_str: String = want_versions
                .iter()
                .map(|v| format_version_or_empty(v.as_str()))
                .collect::<Vec<_>>()
                .join(" or ");
            let header = render_mv(&t.module, &wants_str);
            rendered_trees.push(format!("{header} wanted by\n\n{rendered}\n"));
        }

        format!("Conflicting dependencies:\n{}", rendered_trees.join("\n"))
    }
}

fn render_forward_node<F>(
    module: &Module,
    version: &VersionConstraint,
    excluded: bool,
    retained_opt: Option<&Version>,
    colors: &Colors,
    render_mv: &F,
) -> String
where
    F: Fn(&Module, &str) -> String,
{
    if excluded {
        match retained_opt {
            None => format!(
                "{}(excluded){} {}:{}",
                colors.yellow,
                colors.reset,
                module.repr(),
                version.as_str()
            ),
            Some(v0) => {
                let version_msg = if v0.as_str() == version.as_str() {
                    "this version".to_owned()
                } else {
                    format!("version {}", v0.as_str())
                };
                format!(
                    "{} {}(excluded, {version_msg} present anyway){}",
                    render_mv(module, version.as_str()),
                    colors.red,
                    colors.reset
                )
            }
        }
    } else {
        let Some(retained) = retained_opt else {
            return render_mv(module, version.as_str());
        };
        let version_str = if retained.as_str() == version.as_str() {
            version.as_str().to_owned()
        } else {
            let compat = compatible_versions(version, retained);
            let color = if compat { colors.yellow } else { colors.red };
            let incompat = if compat {
                ""
            } else {
                " (possible incompatibility)"
            };
            format!(
                "{color}{} -> {}{incompat}{}",
                version.as_str(),
                retained.as_str(),
                colors.reset
            )
        };
        render_mv(module, &version_str)
    }
}

fn aligned(pairs: &[(String, String)]) -> Vec<String> {
    let Some(max_len) = pairs.iter().map(|(a, _)| a.len()).max() else {
        return Vec::new();
    };
    pairs
        .iter()
        .map(|(a, b)| format!("{a}{}{b}", " ".repeat(max_len - a.len() + 1)))
        .collect()
}
