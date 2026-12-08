use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rustier_core::maven::parse_raw_pom;

fn build_pom(doctype: &str, description: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
{doctype}
<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.example</groupId>
  <artifactId>awesome-project</artifactId>
  <version>1.0</version>
  <description>{description}</description>
</project>
"#
    )
}

fn check_no_network_fetch<F>(make_doctype: F, description: &str, must_parse: bool)
where
    F: FnOnce(&str) -> String,
{
    let hit = Arc::new(AtomicBool::new(false));
    let listener_opt = TcpListener::bind("127.0.0.1:0").ok();
    let base_url = match &listener_opt {
        Some(listener) => {
            let port = listener.local_addr().unwrap().port();
            let hit_clone = Arc::clone(&hit);
            let cloned = listener.try_clone().unwrap();
            cloned.set_nonblocking(true).ok();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    if cloned.accept().is_ok() {
                        hit_clone.store(true, Ordering::SeqCst);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            });
            format!("http://127.0.0.1:{port}")
        }
        None => "http://127.0.0.1:1".to_owned(),
    };

    let content = build_pom(&make_doctype(&base_url), description);
    let res = parse_raw_pom(&content);
    drop(listener_opt);

    assert!(!hit.load(Ordering::SeqCst), "XML parser hit the network");
    assert!(
        !format!("{res:?}").contains("LEAKED"),
        "External entity content leaked"
    );
    if must_parse {
        assert!(res.is_ok(), "expected POM to parse cleanly, got {res:?}");
    } else {
        assert!(res.is_err(), "expected POM to fail safely, got {res:?}");
    }
}

#[test]
fn external_dtd() {
    check_no_network_fetch(
        |url| format!(r#"<!DOCTYPE project SYSTEM "{url}/project.dtd">"#),
        "Foo &nbsp; &copy;",
        true,
    );
}

#[test]
fn public_external_dtd() {
    check_no_network_fetch(
        |url| format!(r#"<!DOCTYPE project PUBLIC "-//Foo//DTD Project//EN" "{url}/project.dtd">"#),
        "Foo",
        true,
    );
}

#[test]
fn external_general_and_parameter_entities() {
    check_no_network_fetch(
        |url| format!(r#"<!DOCTYPE project [ <!ENTITY ext SYSTEM "{url}/entity"> ]>"#),
        "Foo &ext;",
        false,
    );
    check_no_network_fetch(
        |url| format!(r#"<!DOCTYPE project [ <!ENTITY % ext SYSTEM "{url}/param"> %ext; ]>"#),
        "Foo &leaked;",
        false,
    );
}

#[test]
fn local_dtd_file_not_read() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dtd_path = std::env::temp_dir().join(format!("rustier-pom-test-{nonce}.dtd"));
    std::fs::write(&dtd_path, r#"<!ENTITY leaked "LEAKED">"#).unwrap();

    let dtd_uri = format!("file://{}", dtd_path.display());
    let content = build_pom(
        &format!(r#"<!DOCTYPE project SYSTEM "{dtd_uri}">"#),
        "Foo &leaked;",
    );
    let res = parse_raw_pom(&content);
    let _ = std::fs::remove_file(&dtd_path);

    assert!(res.is_err());
    assert!(!format!("{res:?}").contains("LEAKED"));
}
