mod common;

use std::collections::BTreeMap;
use std::env;
use std::sync::{Arc, Mutex};

use common::{MockResponse, MockServer, RecordedRequest};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use rustier_cache::{
    ArtifactError, CachePolicy, CertificateInput, FileCache, ProxyConfig, TlsConfig,
};
use rustier_core::{Artifact, Authentication};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use url::Url;

static ENV_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, val) in vars {
            saved.push((key, env::var(key).ok()));
            unsafe {
                match val {
                    Some(v) => env::set_var(key, v),
                    None => env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..).rev() {
            unsafe {
                match prev {
                    Some(v) => env::set_var(key, v),
                    None => env::remove_var(key),
                }
            }
        }
    }
}

struct MockProxyServer {
    proxy_url: String,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    task: JoinHandle<()>,
}

impl MockProxyServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test proxy listener");
        let addr = listener.local_addr().expect("proxy local addr");
        let proxy_url = format!("http://{addr}");
        let log = Arc::new(Mutex::new(Vec::new()));
        let log_clone = Arc::clone(&log);

        let task = tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                let log = Arc::clone(&log_clone);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(4096);
                    let mut tmp = [0u8; 1024];
                    let header_end = loop {
                        match client.read(&mut tmp).await {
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
                    let target = parts.next().unwrap_or("").to_owned();

                    let mut headers = BTreeMap::new();
                    let mut raw_headers = Vec::new();
                    for line in lines {
                        if let Some((k, v)) = line.split_once(':') {
                            let key = k.trim();
                            let val = v.trim();
                            headers.insert(key.to_ascii_lowercase(), val.to_owned());
                            if !key.eq_ignore_ascii_case("proxy-connection")
                                && !key.eq_ignore_ascii_case("connection")
                            {
                                raw_headers.push((key.to_owned(), val.to_owned()));
                            }
                        }
                    }

                    log.lock().unwrap().push(RecordedRequest {
                        method: method.clone(),
                        path: target.clone(),
                        headers,
                    });

                    if method == "CONNECT" {
                        let Ok(mut upstream) = tokio::net::TcpStream::connect(&target).await else {
                            let _ = client
                                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                                .await;
                            return;
                        };
                        if client
                            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                            .await
                            .is_err()
                        {
                            return;
                        }
                        let trailing = &buf[header_end + 4..];
                        if !trailing.is_empty() && upstream.write_all(trailing).await.is_err() {
                            return;
                        }
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                        return;
                    }

                    let Ok(parsed) = Url::parse(&target) else {
                        let _ = client
                            .write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    };
                    let Some(host) = parsed.host_str() else {
                        return;
                    };
                    let Some(port) = parsed.port_or_known_default() else {
                        return;
                    };
                    let origin_path = match parsed.query() {
                        Some(q) => format!("{}?{q}", parsed.path()),
                        None => parsed.path().to_owned(),
                    };

                    let Ok(mut upstream) =
                        tokio::net::TcpStream::connect(format!("{host}:{port}")).await
                    else {
                        let _ = client
                            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    };

                    let mut out = format!("{method} {origin_path} HTTP/1.1\r\n");
                    for (k, v) in raw_headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("Connection: close\r\n\r\n");
                    if upstream.write_all(out.as_bytes()).await.is_err() {
                        return;
                    }
                    let trailing = &buf[header_end + 4..];
                    if !trailing.is_empty() && upstream.write_all(trailing).await.is_err() {
                        return;
                    }
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                });
            }
        });

        Self {
            proxy_url,
            log,
            task,
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.log.lock().unwrap().clone()
    }

    fn reset(&self) {
        self.log.lock().unwrap().clear();
    }
}

impl Drop for MockProxyServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct TestCaBundle {
    ca_pem: Vec<u8>,
    ca_der: Vec<u8>,
    multi_ca_pem_bundle: Vec<u8>,
    wrong_ca_pem: Vec<u8>,
    server_cert_der: CertificateDer<'static>,
    server_key_der: PrivateKeyDer<'static>,
}

fn generate_test_pki() -> TestCaBundle {
    let mut ca_params = CertificateParams::default();
    let mut ca_dn = DistinguishedName::new();
    ca_dn.push(DnType::CommonName, "rustier-test-ca");
    ca_params.distinguished_name = ca_dn;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::CrlSign,
    ];
    let ca_key = KeyPair::generate().expect("generate CA key");
    let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("self-signed CA");

    let mut other_ca_params = CertificateParams::default();
    let mut other_dn = DistinguishedName::new();
    other_dn.push(DnType::CommonName, "rustier-unrelated-ca");
    other_ca_params.distinguished_name = other_dn;
    other_ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    other_ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let other_ca_key = KeyPair::generate().expect("generate unrelated CA key");
    let other_ca = CertifiedIssuer::self_signed(other_ca_params, other_ca_key)
        .expect("self-signed unrelated CA");

    let mut leaf_params =
        CertificateParams::new(vec!["127.0.0.1".to_owned(), "localhost".to_owned()])
            .expect("leaf params");
    let mut leaf_dn = DistinguishedName::new();
    leaf_dn.push(DnType::CommonName, "127.0.0.1");
    leaf_params.distinguished_name = leaf_dn;
    leaf_params.is_ca = IsCa::NoCa;
    leaf_params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("generate leaf key");
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca).expect("sign leaf");

    let ca_pem = ca.pem().into_bytes();
    let wrong_ca_pem = other_ca.pem().into_bytes();
    let mut multi_ca_pem_bundle = wrong_ca_pem.clone();
    multi_ca_pem_bundle.push(b'\n');
    multi_ca_pem_bundle.extend_from_slice(&ca_pem);

    TestCaBundle {
        ca_pem,
        ca_der: ca.der().to_vec(),
        multi_ca_pem_bundle,
        wrong_ca_pem,
        server_cert_der: leaf_cert.der().clone(),
        server_key_der: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
    }
}

struct MockHttpsServer {
    base_url: String,
    log: Arc<Mutex<Vec<RecordedRequest>>>,
    task: JoinHandle<()>,
}

impl MockHttpsServer {
    async fn start<F>(pki: &TestCaBundle, handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
    {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("TLS protocol versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![pki.server_cert_der.clone()],
                pki.server_key_der.clone_key(),
            )
            .expect("server TLS config");
        let acceptor = TlsAcceptor::from(Arc::new(server_config));

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test HTTPS listener");
        let addr = listener.local_addr().expect("HTTPS local addr");
        let base_url = format!("https://{addr}");
        let log = Arc::new(Mutex::new(Vec::new()));
        let log_clone = Arc::clone(&log);
        let handler = Arc::new(handler);

        let task = tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let handler = Arc::clone(&handler);
                let log = Arc::clone(&log_clone);
                tokio::spawn(async move {
                    let Ok(mut stream) = acceptor.accept(tcp).await else {
                        return;
                    };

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
                            let mut head = format!("HTTP/1.1 {status} Status\r\n");
                            for (k, v) in &headers {
                                head.push_str(&format!("{k}: {v}\r\n"));
                            }
                            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
                            head.push_str("Connection: close\r\n\r\n");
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
    fn count(&self, method: &str, path: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == method && r.path == path)
            .count()
    }
}

impl Drop for MockHttpsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn cache_for_test(dir: &std::path::Path) -> FileCache {
    FileCache::with_location(dir)
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry(0)
}

#[tokio::test]
async fn disabled_proxy_ignores_env_and_system_env_reads_env() {
    let origin = MockServer::start(|req| match req.path.as_str() {
        "/artifact.jar" => MockResponse::ok(b"origin payload".to_vec()),
        _ => MockResponse::not_found(),
    })
    .await;
    let proxy = MockProxyServer::start().await;

    let tmp = tempfile::tempdir().unwrap();
    let env_cache_dir = tmp.path().join("env-cache");

    let _lock = ENV_LOCK.write().await;
    let _env = EnvGuard::set(&[
        ("HTTP_PROXY", Some("http://127.0.0.1:9")),
        ("HTTPS_PROXY", Some("http://127.0.0.1:9")),
        ("http_proxy", Some("http://127.0.0.1:9")),
        ("https_proxy", Some("http://127.0.0.1:9")),
        ("NO_PROXY", None),
        ("no_proxy", None),
        ("COURSIER_CACHE", Some(env_cache_dir.to_str().unwrap())),
    ]);

    // `FileCache::with_location` defaults to `ProxyConfig::Disabled` and ignores hostile env proxies.
    let isolated_cache = cache_for_test(&tmp.path().join("isolated"));
    let path = isolated_cache
        .file(&Artifact::new(format!("{}/artifact.jar", origin.base_url)))
        .await
        .expect("with_location should bypass hostile HTTP_PROXY env var");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "origin payload");

    // `FileCache::from_env` defaults to `ProxyConfig::SystemEnv` and routes via HTTP_PROXY.
    drop(_env);
    let _env_with_mock_proxy = EnvGuard::set(&[
        ("HTTP_PROXY", Some(&proxy.proxy_url)),
        ("http_proxy", Some(&proxy.proxy_url)),
        ("NO_PROXY", None),
        ("no_proxy", None),
        ("COURSIER_CACHE", Some(env_cache_dir.to_str().unwrap())),
    ]);

    let sys_cache = FileCache::from_env()
        .with_checksums(Vec::new())
        .with_cache_policies(vec![CachePolicy::FetchMissing])
        .with_retry(0);
    let sys_path = sys_cache
        .file(&Artifact::new(format!("{}/artifact.jar", origin.base_url)))
        .await
        .expect("FileCache::from_env should route through HTTP_PROXY");
    assert_eq!(std::fs::read_to_string(sys_path).unwrap(), "origin payload");
    assert!(!proxy.requests().is_empty());
}

#[tokio::test]
async fn explicit_proxy_routes_traffic_and_honors_no_proxy() {
    let _env_read = ENV_LOCK.read().await;
    let origin = MockServer::start(|req| match req.path.as_str() {
        "/via-proxy.jar" => MockResponse::ok(b"proxied bytes".to_vec()),
        "/bypass.jar" => MockResponse::ok(b"direct bytes".to_vec()),
        _ => MockResponse::not_found(),
    })
    .await;
    let proxy = MockProxyServer::start().await;

    let tmp = tempfile::tempdir().unwrap();
    let proxied_cache = cache_for_test(&tmp.path().join("c1"))
        .with_proxy_config(ProxyConfig::explicit_http(&proxy.proxy_url));

    let f1 = proxied_cache
        .file(&Artifact::new(format!("{}/via-proxy.jar", origin.base_url)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f1).unwrap(), "proxied bytes");
    assert!(
        proxy
            .requests()
            .iter()
            .any(|r| r.path.ends_with("/via-proxy.jar")),
        "expected request to pass through explicit proxy"
    );

    proxy.reset();
    let bypass_cache = proxied_cache
        .with_proxy_config(ProxyConfig::explicit_http(&proxy.proxy_url).with_no_proxy("127.0.0.1"));
    let f2 = bypass_cache
        .file(&Artifact::new(format!("{}/bypass.jar", origin.base_url)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(f2).unwrap(), "direct bytes");
    assert!(
        proxy.requests().is_empty(),
        "expected no_proxy host to bypass explicit proxy, got {:?}",
        proxy.requests()
    );
    assert_eq!(origin.count("GET", "/bypass.jar"), 1);
}

#[tokio::test]
async fn custom_proxy_routes_matching_origin_and_bypasses_others() {
    let _env_read = ENV_LOCK.read().await;
    let origin_proxied = MockServer::start(|req| match req.path.as_str() {
        "/a.jar" => MockResponse::ok(b"from proxied origin".to_vec()),
        _ => MockResponse::not_found(),
    })
    .await;
    let origin_direct = MockServer::start(|req| match req.path.as_str() {
        "/b.jar" => MockResponse::ok(b"from direct origin".to_vec()),
        _ => MockResponse::not_found(),
    })
    .await;
    let proxy = MockProxyServer::start().await;

    let target_authority = origin_proxied.base_url.clone();
    let proxy_url = proxy.proxy_url.clone();

    let tmp = tempfile::tempdir().unwrap();
    let cache = cache_for_test(&tmp.path().join("cache")).with_proxy_config(ProxyConfig::custom(
        move |url| {
            if url.starts_with(&target_authority) {
                Some(proxy_url.clone())
            } else {
                None
            }
        },
    ));

    let f_proxied = cache
        .file(&Artifact::new(format!("{}/a.jar", origin_proxied.base_url)))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(f_proxied).unwrap(),
        "from proxied origin"
    );
    assert_eq!(proxy.requests().len(), 1);
    assert!(
        proxy
            .requests()
            .iter()
            .any(|r| r.method == "GET" && r.path.ends_with("/a.jar"))
    );

    proxy.reset();
    let f_direct = cache
        .file(&Artifact::new(format!("{}/b.jar", origin_direct.base_url)))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(f_direct).unwrap(),
        "from direct origin"
    );
    assert!(
        proxy.requests().is_empty(),
        "non-matching origin must bypass custom proxy"
    );
    assert_eq!(origin_direct.count("GET", "/b.jar"), 1);
}

#[tokio::test]
async fn tls_trust_modes_merge_only_pem_bundle_and_der() {
    let _env_read = ENV_LOCK.read().await;
    let pki = generate_test_pki();
    let https_server = MockHttpsServer::start(&pki, |req| match req.path.as_str() {
        "/secure.jar" => MockResponse::ok(b"tls verified".to_vec()),
        _ => MockResponse::not_found(),
    })
    .await;
    let artifact = Artifact::new(format!("{}/secure.jar", https_server.base_url));
    let tmp = tempfile::tempdir().unwrap();

    // 1. PlatformDefault rejects self-signed test CA.
    let default_cache = cache_for_test(&tmp.path().join("default"));
    let default_err = default_cache.file(&artifact).await.unwrap_err();
    assert!(matches!(default_err, ArtifactError::DownloadError { .. }));

    // 2. Updating via builder resets cached client OnceCell so TLS now succeeds.
    let only_pem_cache = default_cache.with_tls_certs_only_pem(pki.ca_pem.clone());
    let p1 = only_pem_cache.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(p1).unwrap(), "tls verified");

    // 3. TlsConfig::Only with DER cert.
    let only_der_cache =
        cache_for_test(&tmp.path().join("only-der")).with_tls_certs_only_der(pki.ca_der.clone());
    let p2 = only_der_cache.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(p2).unwrap(), "tls verified");

    // 4. TlsConfig::Merge with single PEM cert.
    let merge_pem_cache =
        cache_for_test(&tmp.path().join("merge-pem")).add_root_certificates_pem(pki.ca_pem.clone());
    let p3 = merge_pem_cache.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(p3).unwrap(), "tls verified");

    // 5. TlsConfig::Merge with multi-cert PEM bundle (corporate CA bundle style).
    let merge_bundle_cache = cache_for_test(&tmp.path().join("merge-bundle"))
        .with_tls_config(TlsConfig::merge_pem(pki.multi_ca_pem_bundle.clone()));
    let p4 = merge_bundle_cache.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(p4).unwrap(), "tls verified");

    // 6. TlsConfig::Merge with DER cert.
    let merge_der_cache =
        cache_for_test(&tmp.path().join("merge-der")).add_root_certificates_der(pki.ca_der.clone());
    let p5 = merge_der_cache.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(p5).unwrap(), "tls verified");

    // 7. TlsConfig::Only with wrong CA rejects server.
    let wrong_ca_cache = cache_for_test(&tmp.path().join("wrong-ca"))
        .with_tls_certs_only_pem(pki.wrong_ca_pem.clone());
    let wrong_err = wrong_ca_cache.file(&artifact).await.unwrap_err();
    assert!(matches!(wrong_err, ArtifactError::DownloadError { .. }));

    // 8. Adding root certificates onto TlsConfig::Only preserves Only mode and appends certs.
    let extended_only = wrong_ca_cache.add_root_certificates_pem(pki.ca_pem.clone());
    let p6 = extended_only.file(&artifact).await.unwrap();
    assert_eq!(std::fs::read_to_string(p6).unwrap(), "tls verified");
}

#[tokio::test]
async fn manual_redirect_policy_enforced_with_custom_tls_and_proxy() {
    let _env_read = ENV_LOCK.read().await;
    let pki = generate_test_pki();
    let https_server = MockHttpsServer::start(&pki, |req| match req.path.as_str() {
        "/redir/start.jar" => {
            MockResponse::status(302, Vec::new()).with_header("Location", "/redir/final.jar")
        }
        "/redir/final.jar" => {
            if req.header("authorization").is_some() {
                MockResponse::status(400, b"leaked auth header")
            } else {
                MockResponse::ok(b"https redirected".to_vec())
            }
        }
        "/redir/downgrade.jar" => MockResponse::status(302, Vec::new())
            .with_header("Location", "http://example.com/blocked.jar"),
        _ => MockResponse::not_found(),
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let tls_cache =
        cache_for_test(&tmp.path().join("tls")).with_tls_certs_only_pem(pki.ca_pem.clone());

    let mut auth_redir = Artifact::new(format!("{}/redir/start.jar", https_server.base_url));
    auth_redir.authentication = Some(Authentication::from_user_pass("user", "pass"));
    let p = tls_cache.file(&auth_redir).await.unwrap();
    assert_eq!(std::fs::read_to_string(p).unwrap(), "https redirected");
    assert_eq!(https_server.count("GET", "/redir/start.jar"), 1);
    assert_eq!(https_server.count("GET", "/redir/final.jar"), 1);

    let downgrade_err = tls_cache
        .file(&Artifact::new(format!(
            "{}/redir/downgrade.jar",
            https_server.base_url
        )))
        .await
        .unwrap_err();
    assert!(
        matches!(
            downgrade_err,
            ArtifactError::HttpError {
                response_code: 302,
                ..
            }
        ),
        "expected HTTPS->HTTP redirect to be refused by manual redirect policy, got {downgrade_err:?}"
    );

    // Also verify manual redirects work through an explicit HTTP proxy.
    let http_origin = MockServer::start(|req| match req.path.as_str() {
        "/p-redir/start.jar" => {
            MockResponse::status(302, Vec::new()).with_header("Location", "/p-redir/final.jar")
        }
        "/p-redir/final.jar" => {
            if req.header("authorization").is_some() {
                MockResponse::status(400, b"leaked auth header")
            } else {
                MockResponse::ok(b"proxied redirected".to_vec())
            }
        }
        _ => MockResponse::not_found(),
    })
    .await;
    let proxy = MockProxyServer::start().await;
    let proxy_cache = cache_for_test(&tmp.path().join("proxy"))
        .with_proxy_config(ProxyConfig::explicit_http(&proxy.proxy_url));
    let mut proxy_redir = Artifact::new(format!("{}/p-redir/start.jar", http_origin.base_url));
    proxy_redir.authentication = Some(Authentication::from_user_pass("user", "pass"));
    let p2 = proxy_cache.file(&proxy_redir).await.unwrap();
    assert_eq!(std::fs::read_to_string(p2).unwrap(), "proxied redirected");
}

#[tokio::test]
async fn invalid_certificates_and_proxy_urls_return_download_error() {
    let _env_read = ENV_LOCK.read().await;
    let tmp = tempfile::tempdir().unwrap();
    let target = Artifact::new("https://127.0.0.1:1/unreachable.jar");

    // 1. Non-PEM text in Pem input.
    let bad_pem = cache_for_test(&tmp.path().join("bad-pem"))
        .with_tls_certs_only_pem(b"not a pem certificate".to_vec());
    let err = bad_pem.file(&target).await.unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));

    // 2. Corrupt base64 inside PEM delimiters.
    let corrupt_pem =
        cache_for_test(&tmp.path().join("corrupt-pem")).with_tls_config(TlsConfig::Merge(vec![
            CertificateInput::pem(
                b"-----BEGIN CERTIFICATE-----\n!!!invalid!!!\n-----END CERTIFICATE-----\n".to_vec(),
            ),
        ]));
    let err = corrupt_pem.file(&target).await.unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));

    // 3. Invalid DER bytes (both Merge and Only).
    let bad_der_merge = cache_for_test(&tmp.path().join("bad-der-merge"))
        .add_root_certificates_der(b"not valid der".to_vec());
    let err = bad_der_merge.file(&target).await.unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));

    let bad_der_only =
        cache_for_test(&tmp.path().join("bad-der-only")).with_tls_certs_only_der(Vec::new());
    let err = bad_der_only.file(&target).await.unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));

    // 4. Invalid explicit HTTP and HTTPS proxy URLs.
    let bad_http_proxy = cache_for_test(&tmp.path().join("bad-http-proxy"))
        .with_proxy_config(ProxyConfig::explicit_http("://not-a-valid-proxy"));
    let err = bad_http_proxy.file(&target).await.unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));

    let bad_https_proxy = cache_for_test(&tmp.path().join("bad-https-proxy"))
        .with_proxy_config(ProxyConfig::explicit_https("https://"));
    let err = bad_https_proxy.file(&target).await.unwrap_err();
    assert!(matches!(
        err,
        ArtifactError::DownloadError {
            retryable: false,
            ..
        }
    ));

    // 5. Proxy credentials are redacted in Debug output and invalid proxy URL errors.
    let secret_proxy_cfg = ProxyConfig::explicit_http("http://alice:super-secret@proxy.local:8080");
    let dbg = format!("{secret_proxy_cfg:?}");
    assert!(!dbg.contains("super-secret"));
    assert!(!dbg.contains("alice"));

    let bad_secret_proxy = cache_for_test(&tmp.path().join("bad-secret-proxy")).with_proxy_config(
        ProxyConfig::explicit_http("http://alice:super-secret@[invalid"),
    );
    let err = bad_secret_proxy.file(&target).await.unwrap_err();
    let msg = err.to_string();
    assert!(!msg.contains("super-secret"));
    assert!(!msg.contains("alice"));
}
