//! Compare offline answers with the originating fetch using only public APIs.
//! Intended for bounded validation fixtures, outside timed sections.

use rustier::FetchResult;
use rustier::lock::{Coordinate, LockedFetch, PathLimits};

pub fn check_capture(fetch: &FetchResult, captured: &LockedFetch) {
    let bytes = serde_json::to_vec(captured).unwrap();
    let decoded: LockedFetch = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(captured, &decoded);
    assert!(captured.diff(&decoded).is_empty());
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), bytes);
    let saved = decoded.resolution();
    let live = fetch.resolution().graph();
    assert_eq!(saved.roots().len(), live.roots().len());
    assert_eq!(saved.selections().len(), live.selected_modules().len());
    assert_eq!(saved.evictions().count(), live.evictions().count());
    assert_eq!(saved.edges().count(), live.edges().count());
    for (step, edge) in saved.edges().zip(live.edges()) {
        check_request(&step, edge);
    }
    let records = fetch.artifacts().records();
    assert_eq!(decoded.publications().len(), records.len());
    for (record, publication) in records.iter().zip(decoded.publications()) {
        let info = record.selection.as_ref().unwrap();
        let selected = &saved.selections()[publication.selection.0];
        assert_eq!(selected.module, Coordinate::from(&info.dependency.module));
        assert_eq!(selected.version, info.version.as_str());
        assert_eq!(publication.publication, (&info.publication).into());
        assert_eq!(publication.file_version, info.file_version.as_str());
        assert_eq!(publication.optional, record.optional);
        assert_eq!(
            publication.parent.map(|id| records[id.0].request),
            record.parent
        );
    }
    let limits = PathLimits {
        max_paths: 50,
        max_steps: 100_000,
    };
    for (module, selection) in live.selected_modules() {
        let why = saved.explain(module, limits);
        let selected = why.selection.unwrap();
        assert_eq!(selected.version, selection.version.as_str());
        assert_eq!(selected.source, selection.source);
        assert_eq!(selected.version_scheme, selection.version_scheme);
        assert_eq!(selected.constraint, selection.constraint.as_str());
        assert!(!why.step_limit_hit, "{module} exceeded the fixture budget");
        let mut paths = live.paths_to(module);
        for path in &why.paths {
            let expected = paths.next().unwrap();
            assert_eq!(path.len(), expected.len());
            for (step, edge) in path.iter().zip(expected) {
                check_request(step, edge);
            }
        }
        assert_eq!(paths.count(), why.omitted);
        assert!(why.omitted == 0 || why.paths.len() == limits.max_paths);
    }
}

fn check_request(step: &rustier::lock::Request<'_>, edge: &rustier::core::DependencyEdge) {
    assert_eq!(
        step.selection.module,
        Coordinate::from(&edge.requested.module)
    );
    assert_eq!(step.edge.target.0, edge.target.index());
    match (step.requester, edge.requester) {
        (rustier::lock::Requester::Root(a), rustier::core::Requester::Root(b)) => {
            assert_eq!(a, b)
        }
        (
            rustier::lock::Requester::Dependency { parent, .. },
            rustier::core::Requester::Dependency(id),
        ) => assert_eq!(parent.0, id.index()),
        _ => panic!("requester changed"),
    }
    assert_eq!(step.edge.satisfaction, edge.satisfaction);
    assert_eq!(step.edge.declared_version, edge.declared_version.as_str());
    assert_eq!(
        step.edge.requested_version,
        edge.requested.version_constraint.as_str()
    );
    assert_eq!(
        step.edge.requested_version_scheme,
        edge.requested_version_scheme
    );
    assert_eq!(
        step.edge.management.as_ref().map(|m| m.constraint.as_str()),
        edge.management.as_ref().map(|m| m.constraint.as_str())
    );
}
