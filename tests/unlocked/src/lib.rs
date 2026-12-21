//! Pinned loopback Maven fixture. No workspace test features or remote repositories.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use sha1::{Digest, Sha1};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Read a saved fetch without constructing any repository, cache or runtime.
#[cfg(feature = "serde")]
pub fn read_snapshot(
    reader: impl std::io::Read,
) -> Result<rustier::lock::LockedFetch, serde_json::Error> {
    serde_json::from_reader(reader)
}

#[derive(Default)]
struct State {
    routes: HashMap<String, (u16, Vec<u8>)>,
    once: HashMap<String, u16>,
    requests: Vec<String>,
}

pub struct Repository {
    url: String,
    state: Arc<Mutex<State>>,
    listener: JoinHandle<()>,
}

impl Drop for Repository {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

impl Repository {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/maven", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let server = state.clone();
        let listener = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let state = server.clone();
                tokio::spawn(async move {
                    // A client may close early after a status response.
                    let _ = serve(socket, state).await;
                });
            }
        });
        let repo = Self {
            url,
            state,
            listener,
        };
        repo.populate();
        repo
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn requests(&self) -> Vec<String> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn publish(&self, path: &str, body: &str) {
        let mut state = self.state.lock().unwrap();
        let sha1 = rustier::cache::digest_hex(&Sha1::digest(body.as_bytes()));
        state
            .routes
            .insert(path.to_owned(), (200, body.as_bytes().to_vec()));
        state
            .routes
            .insert(format!("{path}.sha1"), (200, sha1.into_bytes()));
    }

    pub fn status(&self, path: &str, code: u16) {
        self.state
            .lock()
            .unwrap()
            .routes
            .insert(path.to_owned(), (code, Vec::new()));
    }

    pub fn status_once(&self, path: &str, code: u16) {
        self.state
            .lock()
            .unwrap()
            .once
            .insert(path.to_owned(), code);
    }

    fn module(&self, name: &str, version: &str, file_version: &str, extra: &str) {
        let prefix = format!("/maven/org/{name}/{version}/{name}-{file_version}");
        self.publish(&format!("{prefix}.pom"), &format!(
            "<project><modelVersion>4.0.0</modelVersion><groupId>org</groupId><artifactId>{name}</artifactId><version>{version}</version><packaging>jar</packaging>{extra}</project>"
        ));
        // Empty ZIP. Only the resolver and downloader are under test.
        self.publish(
            &format!("{prefix}.jar"),
            "PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
        );
    }

    fn populate(&self) {
        self.publish("/maven/org/shared/maven-metadata.xml", "<metadata><groupId>org</groupId><artifactId>shared</artifactId><versioning><latest>4</latest><release>4</release><versions><version>1</version><version>2</version><version>3</version><version>4</version></versions></versioning></metadata>");
        for (name, version) in [("app", "1"), ("test", "2"), ("plugin", "3"), ("boot", "4")] {
            self.module("shared", version, version, "");
            self.module(name, "1", "1", &dependency("shared", version));
        }
        let mut profiles = String::from("<profiles>");
        for (id, activation) in [
            ("linux", "<os><family>Linux</family><arch>amd64</arch></os>"),
            ("mac", "<os><family>Mac</family><arch>aarch64</arch></os>"),
            ("modern", "<jdk>[17,)</jdk>"),
            ("optin", ""),
        ] {
            self.module(id, "1", "1", "");
            profiles.push_str(&format!(
                "<profile><id>{id}</id><activation>{activation}</activation>{}</profile>",
                dependency(id, "1")
            ));
        }
        profiles.push_str("</profiles>");
        self.module("platform", "1", "1", &profiles);
        self.snapshot(1);
    }

    pub fn snapshot(&self, build: u8) {
        let timestamp = format!("2026010{build}.000000");
        let concrete = format!("1-{timestamp}-{build}");
        self.module("snap", "1-SNAPSHOT", &concrete, "");
        self.publish("/maven/org/snap/1-SNAPSHOT/maven-metadata.xml",&format!(
            "<metadata><groupId>org</groupId><artifactId>snap</artifactId><version>1-SNAPSHOT</version><versioning><snapshot><timestamp>{timestamp}</timestamp><buildNumber>{build}</buildNumber></snapshot><snapshotVersions><snapshotVersion><extension>pom</extension><value>{concrete}</value></snapshotVersion><snapshotVersion><extension>jar</extension><value>{concrete}</value></snapshotVersion></snapshotVersions></versioning></metadata>"
        ));
    }
}

fn dependency(name: &str, version: &str) -> String {
    format!(
        "<dependencies><dependency><groupId>org</groupId><artifactId>{name}</artifactId><version>{version}</version></dependency></dependencies>"
    )
}

async fn serve(mut socket: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut socket);
    let mut first = String::new();
    reader.read_line(&mut first).await?;
    let mut parts = first.split_whitespace();
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        return Ok(());
    };
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
    }
    let (status, body) = {
        let mut state = state.lock().unwrap();
        state.requests.push(path.to_owned());
        if let Some(code) = state.once.remove(path) {
            (code, Vec::new())
        } else {
            state.routes.get(path).cloned().unwrap_or((404, Vec::new()))
        }
    };
    let retry = if status == 429 {
        "Retry-After: 1\r\n"
    } else {
        ""
    };
    let headers = format!(
        "HTTP/1.1 {status} Fixture\r\nConnection: close\r\n{retry}Content-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(headers.as_bytes()).await?;
    if method != "HEAD" {
        socket.write_all(&body).await?;
    }
    socket.shutdown().await
}

#[cfg(feature = "serde")]
pub mod evidence;
