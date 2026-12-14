#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flate2::Compression;
use flate2::write::GzEncoder;
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use rustier_cache::CacheLogger;
use rustier_core::Artifact;

#[derive(Clone, Debug)]
pub(crate) struct RecordedRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: BTreeMap<String, String>,
}

impl RecordedRequest {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum MockResponse {
    Full {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        delay: Option<Duration>,
    },
    RawBytes(Vec<u8>),
}

impl MockResponse {
    pub(crate) fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::Full {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
            delay: None,
        }
    }

    pub(crate) fn not_found() -> Self {
        Self::Full {
            status: 404,
            headers: Vec::new(),
            body: b"not found".to_vec(),
            delay: None,
        }
    }

    pub(crate) fn status(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self::Full {
            status,
            headers: Vec::new(),
            body: body.into(),
            delay: None,
        }
    }

    pub(crate) fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        if let Self::Full { headers, .. } = &mut self {
            headers.push((name.into(), value.into()));
        }
        self
    }

    pub(crate) fn with_delay(mut self, delay: Duration) -> Self {
        if let Self::Full { delay: d, .. } = &mut self {
            *d = Some(delay);
        }
        self
    }

    pub(crate) fn truncated_chunked(body: &[u8], truncate_at: usize) -> Self {
        let prefix = &body[..truncate_at.min(body.len())];
        let mut raw = Vec::new();
        raw.extend_from_slice(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
        raw.extend_from_slice(format!("{:x}\r\n", prefix.len()).as_bytes());
        raw.extend_from_slice(prefix);
        raw.extend_from_slice(b"\r\n");
        // Deliberately omit `0\r\n\r\n` so client sees premature EOF / incomplete chunked stream.
        Self::RawBytes(raw)
    }

    pub(crate) fn partial_content(full_body: &[u8], start: usize) -> Self {
        let slice = &full_body[start.min(full_body.len())..];
        let end = full_body.len().saturating_sub(1);
        let content_range = format!("bytes {start}-{end}/{}", full_body.len());
        Self::Full {
            status: 206,
            headers: vec![("Content-Range".to_owned(), content_range)],
            body: slice.to_vec(),
            delay: None,
        }
    }
}

pub(crate) struct MockServer {
    pub(crate) base_url: String,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    task: JoinHandle<()>,
}

impl MockServer {
    pub(crate) async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test HTTP listener");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");
        let log: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let log_clone = Arc::clone(&log);
        let handler = Arc::new(handler);

        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                let log = Arc::clone(&log_clone);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(4096);
                    let mut tmp = [0u8; 1024];
                    let header_end = loop {
                        match stream.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                    break pos;
                                }
                            }
                        }
                    };

                    let header_text = String::from_utf8_lossy(&buf[..header_end]);
                    let mut lines = header_text.lines();
                    let Some(req_line) = lines.next() else {
                        return;
                    };
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_owned();
                    let path = parts.next().unwrap_or("").to_owned();

                    let mut headers = BTreeMap::new();
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                        }
                    }

                    let req = RecordedRequest {
                        method: method.clone(),
                        path,
                        headers,
                    };
                    log.lock().unwrap().push(req.clone());

                    let resp = handler(&req);
                    match resp {
                        MockResponse::RawBytes(raw) => {
                            let _ = stream.write_all(&raw).await;
                            let _ = stream.shutdown().await;
                        }
                        MockResponse::Full {
                            status,
                            headers,
                            body,
                            delay,
                        } => {
                            if let Some(d) = delay {
                                tokio::time::sleep(d).await;
                            }
                            let reason = status_reason(status);
                            let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
                            let has_cl = headers
                                .iter()
                                .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
                            let has_conn = headers
                                .iter()
                                .any(|(k, _)| k.eq_ignore_ascii_case("connection"));
                            for (k, v) in &headers {
                                head.push_str(&format!("{k}: {v}\r\n"));
                            }
                            if !has_cl {
                                head.push_str(&format!("Content-Length: {}\r\n", body.len()));
                            }
                            if !has_conn {
                                head.push_str("Connection: close\r\n");
                            }
                            head.push_str("\r\n");
                            let _ = stream.write_all(head.as_bytes()).await;
                            if method != "HEAD" && !body.is_empty() {
                                let _ = stream.write_all(&body).await;
                            }
                            let _ = stream.shutdown().await;
                        }
                    }
                });
            }
        });

        Self {
            base_url,
            log,
            task,
        }
    }

    pub(crate) fn requests(&self) -> Vec<RecordedRequest> {
        self.log.lock().unwrap().clone()
    }

    pub(crate) fn methods(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.method).collect()
    }

    pub(crate) fn count(&self, method: &str, path: &str) -> usize {
        self.requests()
            .iter()
            .filter(|r| r.method == method && r.path == path)
            .count()
    }

    pub(crate) fn reset(&self) {
        self.log.lock().unwrap().clear();
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        203 => "Non-Authoritative Information",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        408 => "Request Timeout",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

#[derive(Default, Debug)]
pub(crate) struct RecordingLogger {
    pub(crate) removed_urls: Mutex<Vec<String>>,
    pub(crate) watched_urls: Mutex<Vec<String>>,
    pub(crate) found_locally: Mutex<Vec<String>>,
    pub(crate) checking_updates: Mutex<Vec<String>>,
    pub(crate) rate_limited: Mutex<Vec<(String, Duration)>>,
}

impl CacheLogger for RecordingLogger {
    fn found_locally(&self, url: &str) {
        self.found_locally.lock().unwrap().push(url.to_owned());
    }

    fn checking_artifact(&self, _url: &str, _artifact: &Artifact) {}

    fn checking_updates(&self, url: &str, _current_time_millis: Option<u64>) {
        self.checking_updates.lock().unwrap().push(url.to_owned());
    }

    fn download_length(
        &self,
        url: &str,
        _total_length: u64,
        _already_downloaded: u64,
        watching: bool,
    ) {
        if watching {
            self.watched_urls.lock().unwrap().push(url.to_owned());
        }
    }

    fn removed_corrupt_file(&self, url: &str, _reason: Option<&str>) {
        self.removed_urls.lock().unwrap().push(url.to_owned());
    }

    fn rate_limited(&self, url: &str, duration: Duration) {
        self.rate_limited
            .lock()
            .unwrap()
            .push((url.to_owned(), duration));
    }
}

pub(crate) fn sha1_hex(bytes: &[u8]) -> String {
    rustier_cache::digest_hex(&Sha1::digest(bytes))
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    rustier_cache::digest_hex(&Sha256::digest(bytes))
}

pub(crate) fn md5_hex(bytes: &[u8]) -> String {
    rustier_cache::digest_hex(&Md5::digest(bytes))
}

pub(crate) fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(bytes).unwrap();
    enc.finish().unwrap()
}

pub(crate) fn dir_layout(dir: &Path) -> Vec<String> {
    if !dir.exists() {
        return Vec::new();
    }
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
