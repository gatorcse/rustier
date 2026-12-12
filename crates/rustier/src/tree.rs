use std::collections::HashSet;
use std::fmt;
use std::hash::Hash;

/// Child-expansion callback type used by [`Tree`].
pub type TreeChildrenFn<'a, T> = Box<dyn Fn(&T) -> Vec<T> + 'a>;

/// ASCII/Unicode tree renderer ported from `coursier.util.Tree`.
pub struct Tree<'a, T> {
    roots: Vec<T>,
    children: TreeChildrenFn<'a, T>,
}

impl<'a, T> Tree<'a, T> {
    /// Returns the top-level root nodes of the tree.
    #[must_use]
    pub fn roots(&self) -> &[T] {
        &self.roots
    }

    /// Computes child nodes for `node` using the tree's expansion callback.
    #[must_use]
    pub fn children_of(&self, node: &T) -> Vec<T> {
        (self.children)(node)
    }
}

impl<T: fmt::Debug> fmt::Debug for Tree<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tree")
            .field("roots", &self.roots)
            .field("children", &"<fn>")
            .finish()
    }
}

/// Options controlling [`Tree::custom_render`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeRenderOptions<'a> {
    pub assume_top_root: bool,
    pub extra_prefix: &'a str,
    pub extra_separator: Option<&'a str>,
    pub deduplicate_nodes: bool,
}

impl Default for TreeRenderOptions<'_> {
    fn default() -> Self {
        Self {
            assume_top_root: true,
            extra_prefix: "",
            extra_separator: None,
            deduplicate_nodes: false,
        }
    }
}

impl<'a, T> Tree<'a, T>
where
    T: Clone + Eq + Hash,
{
    #[must_use]
    pub fn new<F>(roots: Vec<T>, children: F) -> Self
    where
        F: Fn(&T) -> Vec<T> + 'a,
    {
        Self {
            roots,
            children: Box::new(children),
        }
    }

    #[must_use]
    pub fn render<S>(&self, show: S) -> String
    where
        S: Fn(&T) -> String,
    {
        self.custom_render(&TreeRenderOptions::default(), show)
    }

    #[must_use]
    pub fn custom_render<S>(&self, options: &TreeRenderOptions<'_>, show: S) -> String
    where
        S: Fn(&T) -> String,
    {
        let mut visited: Option<HashSet<T>> = options.deduplicate_nodes.then(HashSet::new);
        let mut out = Vec::new();
        let ancestors = HashSet::new();
        self.recursive_print(
            &self.roots,
            &ancestors,
            options.extra_prefix,
            true,
            options,
            &mut visited,
            &show,
            &mut out,
        );
        out.join("\n")
    }

    #[allow(clippy::too_many_arguments)]
    fn recursive_print<S>(
        &self,
        elems: &[T],
        ancestors: &HashSet<T>,
        prefix: &str,
        is_root: bool,
        options: &TreeRenderOptions<'_>,
        visited: &mut Option<HashSet<T>>,
        show: &S,
        acc: &mut Vec<String>,
    ) where
        S: Fn(&T) -> String,
    {
        let unseen: Vec<&T> = elems.iter().filter(|e| !ancestors.contains(*e)).collect();
        let unseen_len = unseen.len();
        for (idx, elem) in unseen.into_iter().enumerate() {
            let is_last = idx + 1 == unseen_len;
            let tee = if !options.assume_top_root && is_root {
                ""
            } else if is_last {
                "└─ "
            } else {
                "├─ "
            };
            let first_visit = match visited.as_mut() {
                None => true,
                Some(set) => set.insert(elem.clone()),
            };
            let suffix = if first_visit { "" } else { " (*)" };
            acc.push(format!("{prefix}{tee}{}{suffix}", show(elem)));

            if first_visit {
                let extra = if !options.assume_top_root && is_root {
                    ""
                } else if is_last {
                    "   "
                } else {
                    "│  "
                };
                let next_prefix = format!("{prefix}{extra}");
                let mut next_ancestors = ancestors.clone();
                next_ancestors.insert(elem.clone());
                let children = (self.children)(elem);
                self.recursive_print(
                    &children,
                    &next_ancestors,
                    &next_prefix,
                    false,
                    options,
                    visited,
                    show,
                    acc,
                );
            }

            if let Some(sep) = options.extra_separator
                && !options.assume_top_root
                && is_root
            {
                acc.push(sep.to_owned());
            }
        }
    }
}
