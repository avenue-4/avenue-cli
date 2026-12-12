//! End-to-end tests of the `avenue` binary against a local mock registry.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

struct Seen {
    method: String,
    url: String,
    auth: String,
    body: Vec<u8>,
}

type Handler = dyn Fn(&str, &str, &[u8]) -> (u16, String) + Send + Sync;

/// A registry on 127.0.0.1 answering with `handler(method, url, body)`; it records every request.
fn mock(handler: Box<Handler>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", server.server_addr().to_ip().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut body = Vec::new();
            req.as_reader().read_to_end(&mut body).unwrap();
            let auth = req
                .headers()
                .iter()
                .find(|h| h.field.equiv("Authorization"))
                .map(|h| h.value.to_string())
                .unwrap_or_default();
            let (method, url) = (req.method().to_string(), req.url().to_owned());
            let (status, text) = handler(&method, &url, &body);
            log.lock().unwrap().push(Seen {
                method,
                url,
                auth,
                body,
            });
            let header = tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap();
            let _ = req.respond(
                tiny_http::Response::from_string(text)
                    .with_status_code(status)
                    .with_header(header),
            );
        }
    });
    (addr, seen)
}

fn avenue(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_avenue"));
    cmd.env("XDG_CONFIG_HOME", home.join("config"))
        .env_remove("AVENUE_API_TOKEN")
        .env_remove("AVENUE_REGISTRY")
        .env_remove("AVENUE_API_TOKEN_REGISTRY")
        .env("AVENUE_MODS", home.join("mods"))
        .stdin(Stdio::null());
    cmd
}

fn text(out: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn content_mod(home: &Path) -> std::path::PathBuf {
    let dir = home.join("demo");
    let out = avenue(home)
        .args(["mod", "new", "Demo", "--template", "content", "--dir"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", text(&out));
    dir
}

#[test]
fn version_and_self_update() {
    let home = tempfile::tempdir().unwrap();
    let out = avenue(home.path()).arg("--version").output().unwrap();
    assert_eq!(text(&out).0.trim(), "avenue 0.0.1");
    // No release folder answers: the update says so and changes nothing.
    let out = avenue(home.path())
        .env("AVENUE_CLI_BASE_URL", "http://127.0.0.1:9/")
        .args(["self", "update"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).1.contains("Cannot find the latest release"),
        "{:?}",
        text(&out)
    );
}

/// A release folder on 127.0.0.1: `VERSION` names `version`, the archive holds `binary`.
fn release_folder(version: &'static str, binary: Vec<u8>) -> String {
    use sha2::{Digest, Sha256};
    let target = if cfg!(target_os = "macos") {
        format!("{}-apple-darwin", std::env::consts::ARCH)
    } else {
        format!("{}-unknown-linux-musl", std::env::consts::ARCH)
    };
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    {
        let mut tar = tar::Builder::new(&mut gz);
        let mut h = tar::Header::new_gnu();
        h.set_size(binary.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        tar.append_data(&mut h, format!("avenue-{target}/avenue"), &binary[..])
            .unwrap();
        tar.finish().unwrap();
    }
    let archive = gz.finish().unwrap();
    let sum = format!("{:x}  avenue-{target}.tar.gz\n", Sha256::digest(&archive));
    let name = format!("/avenue-{target}.tar.gz");
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let addr = format!("http://{}/", server.server_addr().to_ip().unwrap());
    std::thread::spawn(move || {
        for req in server.incoming_requests() {
            let url = req.url().to_owned();
            let body: Vec<u8> = if url == "/VERSION" {
                format!("{version}\n").into_bytes()
            } else if url == name {
                archive.clone()
            } else if url == format!("{name}.sha256") {
                sum.clone().into_bytes()
            } else {
                let _ = req.respond(tiny_http::Response::empty(404));
                continue;
            };
            let _ = req.respond(tiny_http::Response::from_data(body));
        }
    });
    addr
}

#[cfg(unix)]
#[test]
fn self_update_replaces_the_binary_and_commands_tell_about_updates() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("avenue");
    std::fs::copy(env!("CARGO_BIN_EXE_avenue"), &bin).unwrap();
    let run = |args: &[&str], base: &str| {
        let mut cmd = Command::new(&bin);
        cmd.env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("AVENUE_CLI_BASE_URL", base)
            .env("AVENUE_UPDATE_CHECK", "1")
            .env_remove("CI")
            .stdin(Stdio::null())
            .args(args);
        cmd.output().unwrap()
    };

    let same = release_folder("0.0.1", b"never".to_vec());
    let out = run(&["self-update"], &same);
    assert!(out.status.success(), "{:?}", text(&out));
    assert!(text(&out).0.contains("avenue 0.0.1") && text(&out).0.contains("up to date"));

    // A newer release: any command ends with the notice (the check is cached for a day per folder).
    let newer = release_folder("0.0.2", b"#!/bin/sh\necho avenue 0.0.2\n".to_vec());
    let out = run(&["mod", "check", "/nonexistent"], &newer);
    assert!(
        text(&out)
            .1
            .contains("Update available: avenue 0.0.1 -> 0.0.2. Run `avenue self-update`"),
        "{:?}",
        text(&out)
    );
    let out = run(&["self-update", "--check"], &newer);
    assert!(text(&out).0.contains("Update available"), "{:?}", text(&out));
    assert!(std::fs::read(&bin).unwrap().len() > 100); // --check installs nothing

    let out = run(&["self-update"], &newer);
    assert!(out.status.success(), "{:?}", text(&out));
    assert!(text(&out).0.contains("Updated avenue 0.0.1 -> 0.0.2"));
    let after = Command::new(&bin).output().unwrap();
    assert_eq!(text(&after).0.trim(), "avenue 0.0.2");
}

#[test]
fn check_reports_problems_with_exit_1() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    let out = avenue(home.path()).args(["mod", "check"]).arg(&dir).output().unwrap();
    assert!(out.status.success(), "{:?}", text(&out));
    std::fs::write(
        dir.join("mod.toml"),
        "id = \"con\"\nname = \"x\"\nversion = \"1\"\napi = \"1.1\"\nkind = \"native\"\n",
    )
    .unwrap();
    let out = avenue(home.path()).args(["mod", "check"]).arg(&dir).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out).1;
    assert!(err.contains("not a valid mod id"), "{err}");
    assert!(err.contains("semantic version"));
    assert!(err.contains("\"native\" is no longer supported"));
}

#[test]
fn test_without_engine_is_a_clear_error() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    let out = avenue(home.path())
        .env_remove("AVENUE_ENGINE")
        .args(["mod", "test"])
        .arg(&dir)
        .arg("--lua")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = text(&out).1;
    assert!(err.contains("no Lua test found") || err.contains("--engine"), "{err}");
    let out = avenue(home.path())
        .env_remove("AVENUE_ENGINE")
        .args(["ui", "preview"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).1.contains("AVENUE_ENGINE"));
}

#[test]
fn login_with_a_token_saves_credentials_and_whoami_uses_them() {
    let home = tempfile::tempdir().unwrap();
    let (registry, seen) = mock(Box::new(|_, url, _| match url {
        "/api/v1/cli/whoami" => (200, r#"{"username": "ana", "two_factor_enabled": true}"#.into()),
        _ => (404, "{}".into()),
    }));
    let out = avenue(home.path())
        .args(["mod", "login", "--token", "tok-1", "--registry", &registry])
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", text(&out));
    assert!(text(&out).0.contains("Logged in to"));
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.path().join("config/avenue/credentials.json")).unwrap()).unwrap();
    assert_eq!(saved["registries"][&registry]["token"], "tok-1");
    assert_eq!(saved["registries"][&registry]["username"], "ana");
    let out = avenue(home.path())
        .args(["mod", "whoami", "--registry", &registry])
        .output()
        .unwrap();
    assert!(text(&out).0.contains("as ana"), "{:?}", text(&out));
    assert!(seen.lock().unwrap().iter().all(|s| s.auth == "Bearer tok-1"));
    let out = avenue(home.path())
        .args(["mod", "logout", "--registry", &registry])
        .output()
        .unwrap();
    assert!(text(&out).0.contains("Logged out"));
    let out = avenue(home.path())
        .args(["mod", "whoami", "--registry", &registry])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn browser_login_exchanges_the_code_with_the_pkce_verifier() {
    let home = tempfile::tempdir().unwrap();
    let challenge = Arc::new(Mutex::new(String::new()));
    let (registry, seen) = {
        let challenge = challenge.clone();
        let base = Arc::new(Mutex::new(String::new()));
        let b2 = base.clone();
        let (registry, seen) = mock(Box::new(move |_, url, body| {
            let base = b2.lock().unwrap().clone();
            if url == "/.well-known/oauth-authorization-server" {
                let meta = serde_json::json!({
                    "authorization_endpoint": format!("{base}/oauth/authorize"),
                    "token_endpoint": format!("{base}/oauth/token"),
                    "code_challenge_methods_supported": ["S256"],
                });
                (200, meta.to_string())
            } else if url == "/oauth/token" {
                let form: std::collections::HashMap<String, String> =
                    url::form_urlencoded::parse(body).into_owned().collect();
                use base64::Engine;
                use sha2::Digest;
                let got = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(sha2::Sha256::digest(form["code_verifier"].as_bytes()));
                let ok = got == *challenge.lock().unwrap()
                    && form["code"] == "the-code"
                    && form["client_id"] == "avenue-cli"
                    && form["grant_type"] == "authorization_code";
                if ok {
                    (200, r#"{"access_token": "oauth-tok", "token_type": "Bearer"}"#.into())
                } else {
                    (
                        400,
                        r#"{"error": "invalid_grant", "error_description": "bad verifier"}"#.into(),
                    )
                }
            } else if url == "/api/v1/cli/whoami" {
                (200, r#"{"username": "bia", "two_factor_enabled": false}"#.into())
            } else {
                (404, "{}".into())
            }
        }));
        *base.lock().unwrap() = registry.clone();
        (registry, seen)
    };
    let mut child = avenue(home.path())
        .args(["mod", "login", "--no-browser", "--registry", &registry])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let address = loop {
        let line = lines.next().unwrap().unwrap();
        if line.trim_start().starts_with("http") {
            break line.trim().to_owned();
        }
    };
    let parsed = url::Url::parse(&address).unwrap();
    let q: std::collections::HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["client_id"], "avenue-cli");
    assert_eq!(q["scope"], "mods");
    *challenge.lock().unwrap() = q["code_challenge"].clone();
    let back = format!("{}?code=the-code&state={}", q["redirect_uri"], q["state"]);
    let page = ureq::get(&back).call().unwrap().into_string().unwrap();
    assert!(page.contains("Signed in to Avenue."), "{page}");
    let rest: Vec<String> = lines.map_while(Result::ok).collect();
    let status = child.wait().unwrap();
    assert!(status.success(), "{rest:?}");
    assert!(rest.iter().any(|l| l.contains("as bia")));
    assert!(rest.iter().any(|l| l.contains("NOT enabled")));
    let saved = std::fs::read_to_string(home.path().join("config/avenue/credentials.json")).unwrap();
    assert!(saved.contains("oauth-tok"));
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|s| s.url == "/oauth/token" && s.method == "POST")
    );
}

fn publish_registry(
    publish_status: u16,
    publish_body: &'static str,
    build: &'static str,
) -> (String, Arc<Mutex<Vec<Seen>>>) {
    mock(Box::new(move |_, url, _| match url {
        "/api/v1/cli/preflight" => (
            200,
            r#"{"ok": true, "two_factor_enabled": true, "checks": [{"label": "version", "ok": true}], "blockers": []}"#
                .into(),
        ),
        "/api/v1/cli/publish" => (publish_status, publish_body.into()),
        "/api/v1/cli/builds/7" => (200, build.into()),
        _ => (404, "{}".into()),
    }))
}

#[test]
fn publish_uploads_the_source_and_reports_a_failed_build() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    std::fs::write(dir.join("assets/a.dat"), "DBPF").unwrap();
    let (registry, seen) = publish_registry(
        201,
        r#"{"build_id": 7, "build_url": "x/builds/7", "poll_interval": 0}"#,
        r#"{"status": "failed", "error": "cargo failed", "log": "line 1\nline 2\nerror: boom"}"#,
    );
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "ci-tok")
        .args(["mod", "publish", "-y", "--wait", "--registry", &registry])
        .arg(&dir)
        .output()
        .unwrap();
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(1), "{stdout}\n{stderr}");
    assert!(stdout.contains("checking it:"), "{stdout}");
    assert!(stderr.contains("cargo failed"), "{stderr}");
    assert!(stderr.contains("error: boom"));
    assert!(stderr.contains("same version (0.0.1)"));
    let seen = seen.lock().unwrap();
    let upload = seen.iter().find(|s| s.url == "/api/v1/cli/publish").unwrap();
    assert_eq!(upload.auth, "Bearer ci-tok");
    let body = String::from_utf8_lossy(&upload.body);
    assert!(body.contains("name=\"archive\"; filename=\"demo-0.0.1.tar.gz\""));
    assert!(body.contains("name=\"mod_id\"\r\n\r\ndemo\r\n"));
    assert!(body.contains("name=\"kind\"\r\n\r\ncontent\r\n"));
    // The archive in the upload holds the source.
    let gz_at = upload.body.windows(2).position(|w| w == [0x1f, 0x8b]).unwrap();
    let mut names = Vec::new();
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&upload.body[gz_at..]));
    for e in tar.entries().unwrap().flatten() {
        names.push(e.path().unwrap().to_string_lossy().into_owned());
    }
    assert_eq!(names, ["README.md", "assets/.gitkeep", "assets/a.dat", "mod.toml"]);
}

#[test]
fn publish_sends_the_owner_only_when_given() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    // --owner TEAM_SLUG goes into the preflight and the upload (the immediate, build-less publish too).
    let (registry, seen) = publish_registry(201, r#"{"mod_url": "x/mods/demo"}"#, "{}");
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "ci-tok")
        .args(["mod", "publish", "-y", "--owner", "orbit-team", "--registry", &registry])
        .arg(&dir)
        .output()
        .unwrap();
    let (stdout, stderr) = text(&out);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("team orbit-team"), "{stdout}");
    assert!(!stdout.contains("ci-tok") && !stderr.contains("ci-tok"));
    {
        let seen = seen.lock().unwrap();
        let pre = seen.iter().find(|s| s.url == "/api/v1/cli/preflight").unwrap();
        let pre: serde_json::Value = serde_json::from_slice(&pre.body).unwrap();
        assert_eq!(pre["owner"], "orbit-team");
        let upload = seen.iter().find(|s| s.url == "/api/v1/cli/publish").unwrap();
        assert!(String::from_utf8_lossy(&upload.body).contains("name=\"owner\"\r\n\r\norbit-team\r\n"));
    }
    // --owner personal, any case.
    let (registry, seen) = publish_registry(201, r#"{"mod_url": "x/mods/demo"}"#, "{}");
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "ci-tok")
        .args([
            "mod",
            "publish",
            "--dry-run",
            "--owner",
            "Personal",
            "--registry",
            &registry,
        ])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", text(&out));
    {
        let seen = seen.lock().unwrap();
        let pre = seen.iter().find(|s| s.url == "/api/v1/cli/preflight").unwrap();
        let pre: serde_json::Value = serde_json::from_slice(&pre.body).unwrap();
        assert_eq!(pre["owner"], "personal");
    }
    // Unattended without --owner: no question, no whoami, no owner field; the registry decides as before.
    let (registry, seen) = publish_registry(201, r#"{"mod_url": "x/mods/demo"}"#, "{}");
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "ci-tok")
        .args(["mod", "publish", "-y", "--registry", &registry])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", text(&out));
    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|s| s.url != "/api/v1/cli/whoami"));
    let pre = seen.iter().find(|s| s.url == "/api/v1/cli/preflight").unwrap();
    let pre: serde_json::Value = serde_json::from_slice(&pre.body).unwrap();
    assert!(pre.get("owner").is_none());
    let upload = seen.iter().find(|s| s.url == "/api/v1/cli/publish").unwrap();
    assert!(!String::from_utf8_lossy(&upload.body).contains("name=\"owner\""));
}

#[test]
fn publish_rejects_a_bad_owner_before_sending_anything() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    let (registry, seen) = publish_registry(201, "{}", "{}");
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "ci-tok")
        .args(["mod", "publish", "-y", "--owner", "bad slug", "--registry", &registry])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).1.contains("team slug"), "{:?}", text(&out));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn whoami_lists_the_teams_one_can_publish_for() {
    let home = tempfile::tempdir().unwrap();
    let (registry, _) = mock(Box::new(|_, url, _| {
        match url {
        "/api/v1/cli/whoami" => (
            200,
            r#"{"username": "ana", "two_factor_enabled": true, "publish_teams": [{"slug": "orbit-team", "name": "Orbit Team"}]}"#
                .into(),
        ),
        _ => (404, "{}".into()),
    }
    }));
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "tok-1")
        .env("AVENUE_API_TOKEN_REGISTRY", &registry)
        .args(["mod", "whoami", "--registry", &registry])
        .output()
        .unwrap();
    let stdout = text(&out).0;
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains("as ana"), "{stdout}");
    assert!(stdout.contains("orbit-team  Orbit Team"), "{stdout}");
    assert!(!stdout.contains("tok-1"));
}

#[test]
fn publish_explains_conflicts() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    for (code, expect) in [
        ("build_in_progress", "still being checked; wait for it"),
        ("version_exists", "bump the version in mod.toml"),
        ("version_not_greater", "bump the version in mod.toml"),
    ] {
        let body: &'static str = Box::leak(format!(r#"{{"error": "conflict", "code": "{code}"}}"#).into_boxed_str());
        let (registry, _) = publish_registry(409, body, "{}");
        let out = avenue(home.path())
            .env("AVENUE_API_TOKEN", "ci-tok")
            .args(["mod", "publish", "-y", "--no-wait", "--registry", &registry])
            .arg(&dir)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(text(&out).1.contains(expect), "{code}: {:?}", text(&out));
    }
}

#[test]
fn publish_dry_run_stops_after_the_preflight_and_needs_a_login() {
    let home = tempfile::tempdir().unwrap();
    let dir = content_mod(home.path());
    let (registry, seen) = publish_registry(500, "{}", "{}");
    let out = avenue(home.path())
        .args(["mod", "publish", "--dry-run", "--registry", &registry])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).1.contains("Not logged in"));
    let out = avenue(home.path())
        .env("AVENUE_API_TOKEN", "t")
        .args(["mod", "publish", "--dry-run", "--registry", &registry])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", text(&out));
    assert!(text(&out).0.contains("Dry run passed"));
    assert!(seen.lock().unwrap().iter().all(|s| s.url != "/api/v1/cli/publish"));
}
