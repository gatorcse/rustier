#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use rustier::cache::ArtifactError;
use rustier::core::{
    Artifact, ArtifactFetch, BoxFuture, Dependency, Module, RepositoryError, Resolution,
};
use rustier::parse::{parse_dependency, parse_module};
use rustier::{Cache, DEFAULT_SCALA_VERSION, ResolutionParams};
use tempfile::TempDir;
use url::Url;

pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

pub(crate) fn metadata_dir() -> PathBuf {
    let dir = workspace_root().join("tests/fixtures/metadata");
    assert!(
        dir.is_dir(),
        "Missing metadata fixtures at {}; run ./scripts/fetch-test-fixtures.sh",
        dir.display()
    );
    dir
}

pub(crate) fn handmade_metadata_dir() -> PathBuf {
    let dir = workspace_root().join("tests/fixtures/handmade-metadata/data");
    assert!(
        dir.is_dir(),
        "Missing handmade-metadata fixtures at {}; run ./scripts/fetch-test-fixtures.sh",
        dir.display()
    );
    dir
}

pub(crate) fn handmade_metadata_base() -> String {
    let dir = handmade_metadata_dir();
    let url = Url::from_directory_path(&dir).expect("handmade metadata dir URL");
    let s = url.to_string();
    if s.ends_with('/') { s } else { format!("{s}/") }
}

pub(crate) fn mod_(s: &str) -> Module {
    parse_module(s, DEFAULT_SCALA_VERSION).unwrap_or_else(|e| panic!("invalid module {s}: {e}"))
}

pub(crate) fn dep_(s: &str) -> Dependency {
    parse_dependency(s, DEFAULT_SCALA_VERSION).unwrap_or_else(|e| panic!("invalid dep {s}: {e}"))
}

fn mock_escape(input: &str) -> String {
    const UNSAFE: &str = " %$&+,:;=?@<>#";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b > 128 || UNSAFE.as_bytes().contains(&b) {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

pub(crate) fn url_as_path(url: &str) -> Result<String, String> {
    let (protocol, remaining) = url
        .split_once(':')
        .ok_or_else(|| format!("No protocol found in URL {url}"))?;
    let remaining0 = if let Some(s) = remaining.strip_prefix("///") {
        s
    } else if let Some(s) = remaining.strip_prefix('/') {
        s
    } else {
        return Err(format!("URL {url} doesn't contain an absolute path"));
    };
    let remaining1 = if remaining0.ends_with('/') {
        format!("{remaining0}.directory")
    } else {
        remaining0.to_owned()
    };
    let trimmed = remaining1.trim_start_matches('/');
    Ok(mock_escape(&format!("{protocol}/{trimmed}")))
}

#[derive(Clone)]
pub(crate) struct MockCache {
    pub(crate) base: PathBuf,
    pub(crate) base_changing: PathBuf,
    pub(crate) extra_data: Vec<PathBuf>,
    pub(crate) dummy_root: Arc<TempDir>,
    pub(crate) dummy_exts: Vec<String>,
    pub(crate) forbidden_substring: Option<String>,
}

impl MockCache {
    pub(crate) fn new() -> Self {
        let base = metadata_dir();
        let base_changing = base.join("changing");
        Self {
            base,
            base_changing,
            extra_data: Vec::new(),
            dummy_root: Arc::new(TempDir::new().expect("temp dir for dummy artifacts")),
            dummy_exts: vec![".jar".to_owned(), ".klib".to_owned(), ".aar".to_owned()],
            forbidden_substring: None,
        }
    }

    pub(crate) fn with_handmade_metadata(mut self) -> Self {
        self.extra_data.push(handmade_metadata_dir());
        self
    }

    pub(crate) fn no_dummy_artifacts(mut self) -> Self {
        self.dummy_exts.clear();
        self
    }

    pub(crate) fn with_forbidden_substring(mut self, substr: impl Into<String>) -> Self {
        self.forbidden_substring = Some(substr.into());
        self
    }

    fn resolve_fixture_file(&self, url: &str, changing: bool) -> Result<PathBuf, ArtifactError> {
        if let Some(sub) = &self.forbidden_substring
            && url.contains(sub.as_str())
        {
            return Err(ArtifactError::download_error(format!(
                "*{sub}* forbidden here"
            )));
        }

        if let Some(rest) = url.strip_prefix("file:")
            && let Ok(parsed) = Url::parse(url)
            && let Ok(local) = parsed.to_file_path()
        {
            let _ = rest;
            if local.exists() {
                return Ok(local);
            }
            return Err(ArtifactError::NotFound {
                file: url.to_owned(),
                permanent: Some(true),
                http_status: None,
            });
        }

        let rel = url_as_path(url).map_err(ArtifactError::download_error)?;
        let mut candidates = Vec::new();
        if changing {
            candidates.push(self.base_changing.join(&rel));
        }
        candidates.push(self.base.join(&rel));
        for extra in &self.extra_data {
            candidates.push(extra.join(&rel));
        }

        for candidate in candidates {
            if candidate.exists() {
                return Ok(candidate);
            }
        }

        if self.dummy_exts.iter().any(|ext| url.ends_with(ext)) {
            let dummy = self.dummy_root.path().join(&rel);
            if let Some(parent) = dummy.parent() {
                fs::create_dir_all(parent).map_err(ArtifactError::from)?;
            }
            if !dummy.exists() {
                fs::write(&dummy, format!("dummy:{url}")).map_err(ArtifactError::from)?;
            }
            return Ok(dummy);
        }

        Err(ArtifactError::NotFound {
            file: url.to_owned(),
            permanent: Some(true),
            http_status: None,
        })
    }
}

impl ArtifactFetch for MockCache {
    fn fetch<'a>(&'a self, artifact: Artifact) -> BoxFuture<'a, Result<String, RepositoryError>> {
        let url = artifact
            .url
            .strip_suffix("/.links")
            .unwrap_or(&artifact.url)
            .to_owned();
        let res = self
            .resolve_fixture_file(&url, artifact.changing)
            .map_err(|e| {
                if e.is_not_found() {
                    RepositoryError::NotFound(e.to_string())
                } else {
                    RepositoryError::Transport(e.to_string())
                }
            })
            .and_then(|p| {
                fs::read_to_string(&p).map_err(|e| {
                    RepositoryError::Other(format!("Failed reading {}: {e}", p.display()))
                })
            });
        Box::pin(std::future::ready(res))
    }
}

impl Cache for MockCache {
    fn file<'a>(&'a self, artifact: &'a Artifact) -> BoxFuture<'a, Result<PathBuf, ArtifactError>> {
        let res = self.resolve_fixture_file(&artifact.url, artifact.changing);
        Box::pin(std::future::ready(res))
    }
}

pub(crate) fn check_dependencies_consistency(res: &Resolution) {
    let mut from_ordered: Vec<String> = res
        .ordered_dependencies(true)
        .into_iter()
        .map(|d| format!("{}:{}", d.module.repr(), d.version_constraint.as_str()))
        .collect();
    from_ordered.sort();
    from_ordered.dedup();

    let mut from_minimized: Vec<String> = res
        .minimized_dependencies(false, true, true)
        .into_iter()
        .map(|d| format!("{}:{}", d.module.repr(), d.version_constraint.as_str()))
        .collect();
    from_minimized.sort();
    from_minimized.dedup();

    assert_eq!(
        from_ordered, from_minimized,
        "ordered and minimized dependency lists differ"
    );
}

pub(crate) fn version_of(res: &Resolution, module: &Module) -> Option<String> {
    res.minimized_dependencies_loose(true, false, true)
        .into_iter()
        .find(|d| &d.module == module)
        .map(|d| d.version_constraint.as_str().to_owned())
}

pub(crate) fn assert_resolution_clean(res: &Resolution, params: &ResolutionParams) {
    assert!(res.is_done(), "resolution did not finish");
    assert!(
        res.errors().is_empty(),
        "unexpected resolution errors: {:?}",
        res.errors()
    );
    assert!(
        res.conflicts().is_empty(),
        "unexpected conflicts: {:?}",
        res.conflicts()
    );
    check_dependencies_consistency(res);
    let _ = params;
}

pub(crate) struct TestHttpServer {
    pub(crate) base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestHttpServer {
    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    pub(crate) fn start(routes: HashMap<String, (u16, Vec<u8>)>) -> Self {
        Self::with_handler(move |_, path, _| {
            let (status, body) = routes
                .get(path)
                .cloned()
                .unwrap_or_else(|| (404, b"Not Found".to_vec()));
            (status, String::new(), body)
        })
    }

    pub(crate) fn with_handler(
        respond: impl Fn(&str, &str, &str) -> (u16, String, Vec<u8>) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        listener
            .set_nonblocking(true)
            .expect("set_nonblocking on test HTTP listener");
        let port = listener.local_addr().expect("local_addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                        let mut buf = Vec::with_capacity(4096);
                        let mut tmp = [0u8; 1024];
                        loop {
                            match stream.read(&mut tmp) {
                                Ok(0) => break,
                                Ok(n) => {
                                    buf.extend_from_slice(&tmp[..n]);
                                    if buf.windows(4).any(|w| w == b"\r\n\r\n")
                                        || buf.len() >= 16 * 1024
                                    {
                                        break;
                                    }
                                }
                                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                        if buf.is_empty() {
                            continue;
                        }
                        let req = String::from_utf8_lossy(&buf);
                        let mut first_line = req.lines().next().unwrap_or("").split_whitespace();
                        let method = first_line.next().unwrap_or("GET");
                        let raw_path = first_line.next().unwrap_or("/");
                        log.lock().unwrap().push(format!("{method} {raw_path}"));
                        let path = raw_path.split('?').next().unwrap_or("/");

                        let (status, headers, body) = respond(method, path, &req);
                        let status_text = match status {
                            200 => "OK",
                            404 => "Not Found",
                            _ => "Error",
                        };
                        let resp_body = if method == "HEAD" {
                            &[]
                        } else {
                            body.as_slice()
                        };
                        let header = format!(
                            "HTTP/1.1 {status} {status_text}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        if !resp_body.is_empty() {
                            let _ = stream.write_all(resp_body);
                        }
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
            requests,
        }
    }
}

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(
            self.base_url
                .strip_prefix("http://")
                .expect("http:// prefix"),
        );
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub(crate) fn sha1_hex(bytes: &[u8]) -> String {
    use rustier::cache::{compute_digest, digest_hex};
    let mut tmp = tempfile::NamedTempFile::new().expect("temp file for SHA-1");
    tmp.write_all(bytes).expect("write bytes for SHA-1");
    tmp.flush().expect("flush temp file for SHA-1");
    let digest = compute_digest("SHA-1", tmp.path()).expect("SHA-1 digest");
    digest_hex(&digest)
}

pub(crate) fn unique_urls(artifacts: &rustier::ArtifactsResult) -> BTreeSet<String> {
    artifacts.downloaded().map(|r| r.url.clone()).collect()
}
