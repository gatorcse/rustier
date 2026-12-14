use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use rustier_versions::{Latest, Version, VersionConstraint};

use crate::definitions::{Artifact, Module, Project};
use crate::error::{MetadataOperation, RepositoryError, RepositoryFailure, diagnostic_location};
use crate::repository::{ArtifactFetch, ArtifactSourceRef, BoxFuture, Repository, block_on_ready};
use crate::resolution::{ModuleVersionConstraint, Resolution, ResolutionInputs};

/// Default iteration cap for [`ResolutionProcess::run_async`] and [`ResolutionProcess::run_sync`].
pub const DEFAULT_MAX_ITERATIONS: usize = 100;

/// Metadata fetch result batch keyed by `(Module, VersionConstraint)`.
pub type FetchResult = Vec<(
    ModuleVersionConstraint,
    Result<(ArtifactSourceRef, Project), Vec<RepositoryFailure>>,
)>;

/// Step-by-step sans-IO resolution state machine.
#[derive(Clone, Debug)]
pub struct ResolutionProcess(Step);

// Keep the pending projects and the graph they belong to together. Callers
// drive transitions through next_with_results and advance.
#[derive(Clone, Debug)]
enum Step {
    /// Resolution reached a fixpoint (either clean or with recorded errors/conflicts).
    Done(Resolution),
    /// Metadata for `missing` modules must be fetched before continuing.
    Missing {
        missing: Vec<ModuleVersionConstraint>,
        current: Resolution,
        pending: Vec<(ModuleVersionConstraint, (ArtifactSourceRef, Project))>,
    },
    /// Intermediate pure state ready to advance without I/O.
    Continue(Resolution),
}

impl ResolutionProcess {
    /// Starts a fresh solve from the supplied inputs. No metadata I/O is performed here.
    #[must_use]
    pub fn new(inputs: ResolutionInputs) -> Self {
        Self::advance_graph(Resolution::empty(inputs))
    }

    /// Starts a new attempt for a rule with additional force decisions.
    /// Reuse the same metadata provider to share raw I/O across attempts.
    #[must_use]
    pub fn retry(
        previous: &Resolution,
        forces: impl IntoIterator<Item = ModuleVersionConstraint>,
    ) -> Self {
        Self::advance_graph(previous.retry(forces))
    }

    fn advance_graph(resolution: Resolution) -> Self {
        let current = resolution.next_if_no_missing();
        let mut missing: Vec<_> = current.missing_from_cache().into_iter().collect();
        if missing.is_empty() {
            Self(Step::Done(current))
        } else {
            missing.sort_by(|(m1, v1), (m2, v2)| {
                m1.cmp(m2).then_with(|| v1.as_str().cmp(v2.as_str()))
            });
            Self(Step::Missing {
                missing,
                current,
                pending: Vec::new(),
            })
        }
    }

    /// Returns the current graph for inspection, including partial results.
    #[must_use]
    pub fn current(&self) -> &Resolution {
        match &self.0 {
            Step::Done(r) | Step::Continue(r) | Step::Missing { current: r, .. } => r,
        }
    }

    /// Returns whether the solver has reached a fixpoint, possibly with errors.
    #[must_use]
    pub fn is_done(&self) -> bool {
        matches!(self.0, Step::Done(_))
    }

    /// Ordered metadata requests awaiting [`Self::next_with_results`]. When
    /// empty and not done, call [`Self::advance`] to perform pure solver work.
    #[must_use]
    pub fn missing(&self) -> &[ModuleVersionConstraint] {
        match &self.0 {
            Step::Missing { missing, .. } => missing,
            _ => &[],
        }
    }

    /// Feeds fetched metadata to the current request, including parent and BOM lookups.
    #[must_use]
    pub fn next_with_results(self, results: FetchResult) -> Self {
        let Step::Missing {
            mut current,
            pending,
            ..
        } = self.0
        else {
            return self;
        };

        let mut errors = Vec::new();
        let mut successes = pending;
        for (mod_ver, outcome) in results {
            match outcome {
                Ok(found) => successes.push((mod_ver, found)),
                Err(errs) => errors.push((mod_ver, errs)),
            }
        }

        current.add_to_error_cache_mut(errors);
        Self(add_ready_loop(current, successes))
    }

    /// Runs pure transitions until done or waiting for metadata.
    #[must_use]
    pub fn advance(self) -> Self {
        match self.0 {
            Step::Continue(res) => Self::advance_graph(res),
            _ => self,
        }
    }

    /// Drives the resolution process to completion using an asynchronous metadata batch fetcher.
    pub async fn run_async<F, Fut>(self, mut fetch: F, max_iterations: usize) -> Resolution
    where
        F: FnMut(Vec<ModuleVersionConstraint>) -> Fut,
        Fut: Future<Output = FetchResult>,
    {
        let mut state = self;
        for _ in 0..max_iterations {
            match state.0 {
                Step::Done(res) => return res,
                Step::Continue(res) => state = Self::advance_graph(res),
                Step::Missing { ref missing, .. } => {
                    let results = fetch_all_async(missing, &mut fetch).await;
                    state = state.next_with_results(results);
                }
            }
        }
        match state.0 {
            Step::Done(r) | Step::Continue(r) | Step::Missing { current: r, .. } => r,
        }
    }

    /// Drives the resolution process synchronously (useful for sans-IO or in-memory tests).
    pub fn run_sync<F>(self, mut fetch: F, max_iterations: usize) -> Resolution
    where
        F: FnMut(Vec<ModuleVersionConstraint>) -> FetchResult,
    {
        block_on_ready(self.run_async(|batch| std::future::ready(fetch(batch)), max_iterations))
    }

    /// Resolves `module` / `constraint` against `repositories` left-to-right across fetch passes
    /// (with cross-repository max selection when `constraint` uses [`Latest::Integration`]).
    pub fn fetch_one<'a>(
        repositories: &'a [Arc<dyn Repository>],
        module: &'a Module,
        constraint: &'a VersionConstraint,
        fetch: &'a dyn ArtifactFetch,
    ) -> BoxFuture<'a, Result<(ArtifactSourceRef, Project), Vec<RepositoryFailure>>> {
        Box::pin(async move {
            if constraint.latest() == Some(Latest::Integration) {
                return fetch_one_latest_integration(repositories, module, constraint, fetch).await;
            }

            let passes = fetch.fetch_passes();
            if passes == 0 {
                return Err(vec![
                    RepositoryError::Other(format!(
                        "No fetch passes configured for {}",
                        module.repr()
                    ))
                    .into(),
                ]);
            }

            let mut last_errors = Vec::new();
            for pass in 0..passes {
                let pass_fetch = PassArtifactFetch { inner: fetch, pass };
                let mut errors = Vec::with_capacity(repositories.len());
                for repo in repositories {
                    match repo
                        .find_from_version_constraint(module, constraint, &pass_fetch)
                        .await
                    {
                        Ok(found) => return Ok(found),
                        Err(err) => errors
                            .push(RepositoryFailure::from(err).at(repo.source_match(), Some(pass))),
                    }
                }
                last_errors = errors;
            }
            Err(last_errors)
        })
    }

    /// Convenience repository batch fetcher backed by `repositories` and `artifact_fetch`.
    pub async fn fetch_from_repositories(
        repositories: &[Arc<dyn Repository>],
        artifact_fetch: &dyn ArtifactFetch,
        mod_vers: Vec<ModuleVersionConstraint>,
    ) -> FetchResult {
        let mut results = Vec::with_capacity(mod_vers.len());
        for (module, constraint) in mod_vers {
            let outcome = Self::fetch_one(repositories, &module, &constraint, artifact_fetch).await;
            results.push(((module, constraint), outcome));
        }
        results
    }
}

struct PassArtifactFetch<'a> {
    inner: &'a dyn ArtifactFetch,
    pass: usize,
}

impl ArtifactFetch for PassArtifactFetch<'_> {
    fn current_pass(&self) -> Option<usize> {
        Some(self.pass)
    }

    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        self.inner.fetch_pass(self.pass, artifact)
    }
}

async fn fetch_one_latest_integration(
    repositories: &[Arc<dyn Repository>],
    module: &Module,
    constraint: &VersionConstraint,
    fetch: &dyn ArtifactFetch,
) -> Result<(ArtifactSourceRef, Project), Vec<RepositoryFailure>> {
    let mut lookups = Vec::with_capacity(repositories.len());
    for repo in repositories {
        lookups.push(repo.fetch_versions(module, fetch).await);
    }

    let mut found: Vec<(Version, usize)> = Vec::new();
    for (idx, res) in lookups.iter().enumerate() {
        if let Ok(fetched) = res
            && let Some(ver) = fetched.versions.latest_for(Latest::Integration)
        {
            found.push((ver, idx));
        }
    }

    if found.is_empty() {
        let errs = lookups
            .into_iter()
            .map(|r| match r {
                Err(e) => e,
                Ok(fetched) => RepositoryError::NotFound(format!(
                    "No latest {} version found in {}",
                    Latest::Integration.as_str(),
                    diagnostic_location(&fetched.url)
                )),
            })
            .zip(repositories)
            .map(|(error, repo)| {
                RepositoryFailure::new(MetadataOperation::Versions, error)
                    .at(repo.source_match(), fetch.current_pass())
            })
            .collect();
        return Err(errs);
    }

    let (selected_ver, selected_repo_idx) = found
        .into_iter()
        .max_by(|(v1, i1), (v2, i2)| v1.cmp(v2).then_with(|| i2.cmp(i1)))
        .expect("found is non-empty");

    if !constraint.interval().contains(&selected_ver) {
        let errs = lookups
            .into_iter()
            .map(|r| match r {
                Err(e) => e,
                Ok(fetched) => match fetched.versions.latest_for(Latest::Integration) {
                    None => RepositoryError::NotFound(format!(
                        "No latest {} version found in {}",
                        Latest::Integration.as_str(),
                        diagnostic_location(&fetched.url)
                    )),
                    Some(v0) => {
                        if v0.as_str() == selected_ver.as_str() {
                            RepositoryError::Other(format!(
                                "Latest {} {} from {} not in {}",
                                Latest::Integration.as_str(),
                                v0.as_str(),
                                diagnostic_location(&fetched.url),
                                constraint.interval().repr()
                            ))
                        } else {
                            RepositoryError::Other(format!(
                                "Latest {} {} from {} not retained",
                                Latest::Integration.as_str(),
                                v0.as_str(),
                                diagnostic_location(&fetched.url)
                            ))
                        }
                    }
                },
            })
            .zip(repositories)
            .map(|(error, repo)| {
                RepositoryFailure::new(MetadataOperation::Versions, error)
                    .at(repo.source_match(), fetch.current_pass())
            })
            .collect();
        return Err(errs);
    }

    let passes = fetch.fetch_passes();
    let mut last_err = None;
    for pass in 0..passes {
        let pass_fetch = PassArtifactFetch { inner: fetch, pass };
        match repositories[selected_repo_idx]
            .find(module, &selected_ver, &pass_fetch)
            .await
        {
            Ok(found) => return Ok(found),
            Err(err) => last_err = Some(err),
        }
    }

    let err = last_err.unwrap_or_else(|| {
        RepositoryError::Other(format!("No fetch passes configured for {}", module.repr()))
    });
    // Only the selected repository attempted the POM. Retain real discovery
    // failures without manufacturing empty errors for successful listings.
    let mut failures: Vec<_> = lookups
        .into_iter()
        .zip(repositories)
        .filter_map(|(lookup, repo)| {
            lookup.err().map(|error| {
                RepositoryFailure::new(MetadataOperation::Versions, error)
                    .at(repo.source_match(), fetch.current_pass())
            })
        })
        .collect();
    failures.push(RepositoryFailure::from(err).at(
        repositories[selected_repo_idx].source_match(),
        passes.checked_sub(1),
    ));
    Err(failures)
}

fn add_ready_loop(
    mut res: Resolution,
    successes: Vec<(ModuleVersionConstraint, (ArtifactSourceRef, Project))>,
) -> Step {
    loop {
        let remaining_successes: Vec<_> = successes
            .iter()
            .filter(|(mod_ver, _)| !res.project_cache().contains_key(mod_ver))
            .cloned()
            .collect();

        if remaining_successes.is_empty() {
            return Step::Continue(res);
        }

        let dep_mgmt_missing0: Vec<_> = remaining_successes
            .iter()
            .map(|elem| {
                let missing = res.dependency_management_missing(&elem.1.1);
                (elem, missing)
            })
            .collect();

        let ready: Vec<_> = dep_mgmt_missing0
            .iter()
            .filter(|(_, missing)| missing.is_empty())
            .map(|(elem, _)| (*elem).clone())
            .collect();

        if !ready.is_empty() {
            res.add_to_project_cache_mut(ready);
            continue;
        }

        let remaining_mod_vers: HashSet<ModuleVersionConstraint> =
            remaining_successes.iter().map(|(k, _)| k.clone()).collect();
        let mut dep_mgmt_missing: HashSet<ModuleVersionConstraint> = HashSet::new();
        for (_, missing) in dep_mgmt_missing0 {
            for k in missing {
                if !remaining_mod_vers.contains(&k) {
                    dep_mgmt_missing.insert(k);
                }
            }
        }

        if dep_mgmt_missing.is_empty() {
            // Remaining projects only wait for each other (parent or BOM cycle): break the cycle
            // by adding the first one; Resolution::errors later reports parent cycles.
            let first = remaining_successes.into_iter().next().expect("non-empty");
            res.add_to_project_cache_mut([first]);
            continue;
        }

        let mut missing_vec: Vec<ModuleVersionConstraint> = dep_mgmt_missing.into_iter().collect();
        missing_vec
            .sort_by(|(m1, v1), (m2, v2)| m1.cmp(m2).then_with(|| v1.as_str().cmp(v2.as_str())));
        return Step::Missing {
            missing: missing_vec,
            current: res,
            pending: remaining_successes,
        };
    }
}

/// Splits `mod_vers` into batches with at most one entry per [`Module`] per batch
/// (mirroring `ResolutionProcess.fetchAll` / `uniqueModules`).
fn unique_module_batches(
    mod_vers: &[ModuleVersionConstraint],
) -> Vec<Vec<ModuleVersionConstraint>> {
    let mut batches = Vec::new();
    let mut current_pool: Vec<ModuleVersionConstraint> = mod_vers.to_vec();

    while !current_pool.is_empty() {
        let mut by_module: HashMap<Module, Vec<ModuleVersionConstraint>> = HashMap::new();
        let mut module_order: Vec<Module> = Vec::new();
        for item in current_pool {
            by_module
                .entry(item.0.clone())
                .or_insert_with(|| {
                    module_order.push(item.0.clone());
                    Vec::new()
                })
                .push(item);
        }

        let mut batch = Vec::with_capacity(module_order.len());
        let mut rest = Vec::new();
        for module in module_order {
            let group = by_module.remove(&module).expect("present");
            if group.len() == 1 {
                batch.push(group.into_iter().next().expect("len 1"));
            } else {
                let best = group
                    .iter()
                    .max_by(|a, b| {
                        a.1.compare(&b.1)
                            .then_with(|| a.1.as_str().cmp(b.1.as_str()))
                    })
                    .expect("non-empty")
                    .clone();
                for item in group {
                    if item != best {
                        rest.push(item);
                    }
                }
                batch.push(best);
            }
        }
        batches.push(batch);
        current_pool = rest;
    }

    batches
}

async fn fetch_all_async<F, Fut>(mod_vers: &[ModuleVersionConstraint], fetch: &mut F) -> FetchResult
where
    F: FnMut(Vec<ModuleVersionConstraint>) -> Fut,
    Fut: Future<Output = FetchResult>,
{
    let batches = unique_module_batches(mod_vers);
    let mut all = Vec::with_capacity(mod_vers.len());
    for batch in batches {
        let res = fetch(batch).await;
        all.extend(res);
    }
    all
}
