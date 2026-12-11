//! The registry: addresses, HTTP, saved credentials, and `login`, `logout`, `whoami`.

use crate::util::*;
use base64::Engine;
use rand::RngCore;
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const DEFAULT_REGISTRY: &str = "https://mods.avenue4.dev";
pub const REGISTRY_ENV: &str = "AVENUE_REGISTRY";
pub const TOKEN_ENV: &str = "AVENUE_API_TOKEN";
pub const TOKEN_REGISTRY_ENV: &str = "AVENUE_API_TOKEN_REGISTRY";
pub const CLI_API: &str = "/api/v1/cli";
pub const CLIENT_NAME: &str = "avenue-cli";
pub const OAUTH_METADATA: &str = "/.well-known/oauth-authorization-server";
pub const OAUTH_SCOPE: &str = "mods";
pub const OAUTH_CALLBACK: &str = "/callback";
pub const LOGIN_FIRST: &str = "Run 'avenue mod login' first.";
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const DEVICE_NAME_MAX: usize = 60;

pub type Json = Map<String, Value>;

/// The registry could not be reached.
#[derive(Debug)]
pub struct Unreachable(pub String);

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn safe_endpoint(value: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(value).ok()?;
    let host = parsed.host_str()?.to_owned();
    if host.is_empty() || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    (parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback(&host))).then_some(parsed)
}

/// The registry: `value` (`--registry`), else `$AVENUE_REGISTRY`, else the public one, without a trailing '/'.
/// Only `https://`, or `http://` on this machine.
pub fn registry_url(value: Option<&str>) -> Result<String, String> {
    let env = std::env::var(REGISTRY_ENV).unwrap_or_default();
    let raw = value
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| (!env.is_empty()).then_some(env))
        .unwrap_or_else(|| DEFAULT_REGISTRY.into());
    let url = raw.trim().trim_end_matches('/').to_owned();
    let Ok(parsed) = url::Url::parse(&url) else {
        return Err(format!("{} is not a registry address", repr_str(&url)));
    };
    if parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(format!(
            "{} is not a registry address such as {DEFAULT_REGISTRY}",
            repr_str(&url)
        ));
    }
    if safe_endpoint(&url).is_some() {
        Ok(url)
    } else {
        Err(format!(
            "{}: the registry must be an https:// address (http:// only for a registry on this machine), so the API token never travels in clear text",
            repr_str(&url)
        ))
    }
}

/// A response body as a JSON object: `{}` when empty, `{"detail": text}` when not JSON, `{"data": v}` otherwise.
pub fn json_body(raw: &[u8]) -> Json {
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Json::new();
    }
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        Ok(other) => {
            let mut m = Json::new();
            m.insert("data".into(), other);
            m
        }
        Err(_) => {
            let text: String = String::from_utf8_lossy(raw).trim().chars().take(200).collect();
            let mut m = Json::new();
            m.insert("detail".into(), Value::String(text));
            m
        }
    }
}

/// What the registry said went wrong, or the HTTP status.
pub fn error_text(status: u16, payload: &Json) -> String {
    for key in ["detail", "message", "error"] {
        match payload.get(key) {
            Some(Value::String(s)) if !s.is_empty() => return s.clone(),
            Some(Value::Null) | None => {}
            Some(Value::String(_)) => {}
            Some(other) => return other.to_string(),
        }
    }
    format!("HTTP {status}")
}

pub fn str_of<'a>(m: &'a Json, key: &str) -> &'a str {
    m.get(key).and_then(Value::as_str).unwrap_or("")
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .user_agent(&format!("{CLIENT_NAME}/{}", env!("CARGO_PKG_VERSION")))
        .build()
}

/// The `Origin` for a request to `url`: its scheme, host and (non-default) port only, never credentials, path,
/// query or fragment. None unless `url` is a safe endpoint (https, or http on this machine, no userinfo).
fn origin_of(url: &str) -> Option<String> {
    let parsed = safe_endpoint(url)?;
    let origin = parsed.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// One HTTP exchange. A request with a body (form or multipart POST) carries the `Origin` of its own destination,
/// which server-side CSRF checks (Astro `checkOrigin`) require; it is derived from the actual URL being called, so
/// the OAuth token endpoint (e.g. avenue4.dev) and the registry (mods.avenue4.dev) each get their own.
fn send(registry: &str, req: ureq::Request, body: Option<(&str, &[u8])>) -> Result<(u16, Json), Unreachable> {
    let req = req.set("Accept", "application/json");
    let result = match body {
        Some((ctype, data)) => {
            let Some(origin) = origin_of(req.url()) else {
                return Err(Unreachable(format!(
                    "refusing to send to {}: not an https:// address (http:// only on this machine)",
                    repr_str(req.url())
                )));
            };
            req.set("Origin", &origin).set("Content-Type", ctype).send_bytes(data)
        }
        None => req.call(),
    };
    let response = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(ureq::Error::Transport(t)) => {
            return Err(Unreachable(format!("cannot reach the registry at {registry}: {t}")));
        }
    };
    let status = response.status();
    let mut raw = Vec::new();
    let _ = response.into_reader().take(16 << 20).read_to_end(&mut raw);
    Ok((status, json_body(&raw)))
}

/// One call to the CLI API: `<method> <registry>/api/v1/cli<path>` with an optional JSON body. The token is not
/// forwarded on a redirect (ureq drops auth headers on redirects).
pub fn request(
    registry: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Json), Unreachable> {
    let mut req = agent().request(method, &format!("{registry}{CLI_API}{path}"));
    if let Some(t) = token {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    let data = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
    send(registry, req, data.as_deref().map(|d| ("application/json", d)))
}

/// One call to an OAuth endpoint: a GET, or with `form` a form POST. No bearer token.
pub fn oauth_request(registry: &str, url: &str, form: Option<&[(&str, &str)]>) -> Result<(u16, Json), Unreachable> {
    match form {
        None => send(registry, agent().get(url), None),
        Some(fields) => {
            let body = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields)
                .finish();
            send(
                registry,
                agent().post(url),
                Some(("application/x-www-form-urlencoded", body.as_bytes())),
            )
        }
    }
}

/// A `multipart/form-data` body: one part per text field, then one `file_field` part per (name, bytes).
pub fn multipart_body(
    fields: &[(&str, String)],
    files: &[(String, Vec<u8>)],
    boundary: &str,
    file_field: &str,
) -> Vec<u8> {
    let quoted = |t: &str| t.replace('\\', "\\\\").replace('"', "\\\"").replace(['\r', '\n'], " ");
    let mut out = Vec::new();
    for (key, value) in fields {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n",
                quoted(key)
            )
            .as_bytes(),
        );
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    for (name, data) in files {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                quoted(file_field),
                quoted(name)
            )
            .as_bytes(),
        );
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

pub fn upload(
    registry: &str,
    path: &str,
    token: &str,
    fields: &[(&str, String)],
    files: &[(String, Vec<u8>)],
    file_field: &str,
) -> Result<(u16, Json), Unreachable> {
    let mut nonce = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);
    let boundary = format!("avenue-{}", hex(&nonce));
    let data = multipart_body(fields, files, &boundary, file_field);
    let req = agent()
        .post(&format!("{registry}{CLI_API}{path}"))
        .set("Authorization", &format!("Bearer {token}"));
    send(
        registry,
        req,
        Some((&format!("multipart/form-data; boundary={boundary}"), &data)),
    )
}

// --- credentials ------------------------------------------------------------------------------------------------

/// `~/.config/avenue/credentials.json` (`$XDG_CONFIG_HOME` in place of `~/.config` when set).
pub fn credentials_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"));
    base.join("avenue").join("credentials.json")
}

/// `{"registries": {<registry>: {"token", "username", "saved_at"}}}`; empty when absent or unreadable.
pub fn load_credentials() -> Json {
    let path = credentials_path();
    let empty = || {
        let mut m = Json::new();
        m.insert("registries".into(), Value::Object(Json::new()));
        m
    };
    let text = match std::fs::read(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(e) => {
            eprintln!("warning: ignoring unreadable {}: {e}", path.display());
            return empty();
        }
    };
    match serde_json::from_slice::<Value>(&text) {
        Ok(Value::Object(m)) if m.get("registries").is_some_and(Value::is_object) => m,
        Ok(_) => empty(),
        Err(e) => {
            eprintln!("warning: ignoring unreadable {}: {e}", path.display());
            empty()
        }
    }
}

/// Writes the saved logins atomically, mode 0600 in a 0700 folder. Same format as the Python CLI: indent 2,
/// sorted keys, a trailing newline.
pub fn save_credentials(data: &Json) -> std::io::Result<PathBuf> {
    let path = credentials_path();
    let parent = path.parent().unwrap_or(std::path::Path::new("."));
    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let temp = parent.join(format!(".credentials.json.{}.tmp", std::process::id()));
    let mut text = serde_json::to_string_pretty(&Value::Object(data.clone())).unwrap_or_default();
    text.push('\n');
    let write = || -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&temp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&temp, &path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })?;
    Ok(path)
}

fn registries(data: &mut Json) -> &mut Json {
    if !data.get("registries").is_some_and(Value::is_object) {
        data.insert("registries".into(), Value::Object(Json::new()));
    }
    data.get_mut("registries")
        .and_then(Value::as_object_mut)
        .expect("registries")
}

pub fn store_login(registry: &str, token: &str, username: &str) -> std::io::Result<PathBuf> {
    let mut data = load_credentials();
    registries(&mut data).insert(
        registry.into(),
        json!({"token": token, "username": username, "saved_at": utc_now()}),
    );
    save_credentials(&data)
}

/// Removes the saved login of `registry` (the file too, once it holds none). False when there was none.
pub fn forget_login(registry: &str) -> std::io::Result<bool> {
    let mut data = load_credentials();
    let regs = registries(&mut data);
    if regs.remove(registry).is_none() {
        return Ok(false);
    }
    if regs.is_empty() {
        std::fs::remove_file(credentials_path())?;
    } else {
        save_credentials(&data)?;
    }
    Ok(true)
}

/// Whether `$AVENUE_API_TOKEN` may go to `registry`: the public one, one on this machine, or the one
/// `$AVENUE_API_TOKEN_REGISTRY` names.
pub fn env_token_allowed(registry: &str) -> bool {
    let registry = registry.trim().trim_end_matches('/');
    let named = std::env::var(TOKEN_REGISTRY_ENV).unwrap_or_default();
    let named = named.trim().trim_end_matches('/');
    if registry == DEFAULT_REGISTRY || (!named.is_empty() && registry == named) {
        return true;
    }
    url::Url::parse(registry)
        .ok()
        .and_then(|u| u.host_str().map(is_loopback))
        .unwrap_or(false)
}

/// (token, where it came from): `$AVENUE_API_TOKEN` first when allowed, else the saved login.
pub fn api_token(registry: &str) -> Option<(String, String)> {
    let env = std::env::var(TOKEN_ENV).unwrap_or_default();
    let env = env.trim();
    if !env.is_empty() && env_token_allowed(registry) {
        return Some((env.to_owned(), TOKEN_ENV.into()));
    }
    let data = load_credentials();
    let token = data
        .get("registries")?
        .get(registry)?
        .get("token")?
        .as_str()
        .filter(|t| !t.is_empty())?;
    Some((token.to_owned(), credentials_path().display().to_string()))
}

pub fn two_factor_warning(registry: &str) -> String {
    format!(
        "Warning: two-factor authentication is off on this account. 2FA/Passkey must be enabled in Account Settings before publishing: {registry}/account/security"
    )
}

// --- OAuth ------------------------------------------------------------------------------------------------------

fn b64url(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

/// A PKCE pair (RFC 7636): an 86-character verifier and its `S256` challenge.
pub fn pkce_pair() -> (String, String) {
    let mut raw = [0u8; 64];
    rand::thread_rng().fill_bytes(&mut raw);
    let verifier = b64url(&raw);
    let challenge = pkce_challenge(&verifier);
    (verifier, challenge)
}

pub fn pkce_challenge(verifier: &str) -> String {
    use sha2::Digest;
    b64url(&sha2::Sha256::digest(verifier.as_bytes()))
}

pub fn random_state() -> String {
    let mut raw = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut raw);
    b64url(&raw)
}

fn device_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    let name = printable(&name, DEVICE_NAME_MAX);
    if name.is_empty() { "unknown".into() } else { name }
}

/// The registry's Authorize page address for one login, keeping any query the endpoint has.
pub fn authorize_url(endpoint: &str, redirect_uri: &str, challenge: &str, state: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", CLIENT_NAME)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .append_pair("scope", OAUTH_SCOPE)
        .append_pair("device_name", &device_name())
        .finish();
    let sep = if endpoint.ends_with('?') || endpoint.ends_with('&') {
        ""
    } else if endpoint.contains('?') {
        "&"
    } else {
        "?"
    };
    format!("{endpoint}{sep}{query}")
}

fn oauth_endpoint(metadata: &Json, key: &str) -> Option<String> {
    let value = metadata.get(key)?.as_str()?.trim();
    let parsed = safe_endpoint(value)?;
    parsed.fragment().is_none().then(|| value.to_owned())
}

/// What came back to the loopback redirect.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Code(String),
    Error { error: String, description: String },
}

/// The CLI's end of the browser login: a listener on 127.0.0.1 at a port the system picks.
pub struct Loopback {
    listener: TcpListener,
    pub state: String,
    pub redirect_uri: String,
}

impl Loopback {
    pub fn new(state: String) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            state,
            redirect_uri: format!("http://127.0.0.1:{port}{OAUTH_CALLBACK}"),
        })
    }

    /// Waits for a `/callback` that carries this login's state, answering anything else at once. Returns the
    /// answer and the browser's connection, kept open to show the outcome.
    pub fn wait(&self, limit: Duration) -> Option<(Answer, TcpStream)> {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(found) = self.serve(stream) {
                        return Some(found);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        None
    }

    fn serve(&self, mut stream: TcpStream) -> Option<(Answer, TcpStream)> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        // Drain the headers.
        let mut header = String::new();
        while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
            header.clear();
        }
        let target = line.split_whitespace().nth(1).unwrap_or("/");
        let parsed = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
        if parsed.path() != OAUTH_CALLBACK {
            reply(
                &mut stream,
                404,
                "Not found.",
                "The Avenue CLI listens here only for the browser to come back from signing in.",
            );
            return None;
        }
        let get = |k: &str| {
            parsed
                .query_pairs()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        };
        if !constant_eq(get("state").as_bytes(), self.state.as_bytes()) {
            reply(
                &mut stream,
                400,
                "Sign-in not recognized.",
                "This page does not belong to the sign-in the terminal is waiting for, so it was ignored.",
            );
            return None;
        }
        let answer = if !get("error").is_empty() {
            Answer::Error {
                error: get("error"),
                description: get("error_description"),
            }
        } else if !get("code").is_empty() {
            Answer::Code(get("code"))
        } else {
            Answer::Error {
                error: "invalid_request".into(),
                description: "the browser came back without a code".into(),
            }
        };
        Some((answer, stream))
    }
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Answers the browser with a small self-contained page.
pub fn reply(stream: &mut TcpStream, status: u16, title: &str, text: &str) {
    let page = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>Avenue CLI</title><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:34rem;margin:20vh auto;padding:0 1.5rem}}h1{{font-size:1.3rem}}</style></head><body><h1>{}</h1><p>{}</p></body></html>\n",
        html_escape(title),
        html_escape(text)
    );
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        page.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(page.as_bytes());
    let _ = stream.flush();
}

pub const OAUTH_WAIT: Duration = Duration::from_secs(600);

/// The browser login: OAuth 2.0 authorization code + PKCE S256 + loopback redirect. Ok(token) or Err(exit code)
/// with the reason printed.
pub fn browser_login(registry: &str, open_browser: bool, wait: Duration) -> Result<String, i32> {
    let (status, metadata) = oauth_request(registry, &format!("{registry}{OAUTH_METADATA}"), None).map_err(|e| {
        eprintln!("{e}");
        1
    })?;
    if matches!(status, 404 | 405 | 501) {
        return prompt_for_token(registry);
    }
    if status != 200 {
        eprintln!(
            "The registry could not start a login: {}",
            error_text(status, &metadata)
        );
        return Err(1);
    }
    let (Some(authorize), Some(token_endpoint)) = (
        oauth_endpoint(&metadata, "authorization_endpoint"),
        oauth_endpoint(&metadata, "token_endpoint"),
    ) else {
        eprintln!(
            "{registry}{OAUTH_METADATA} names no https:// authorization and token endpoints, so the browser login cannot start; nothing was sent. Pass --token <token> instead."
        );
        return Err(1);
    };
    if let Some(methods) = metadata
        .get("code_challenge_methods_supported")
        .and_then(Value::as_array)
        && !methods.iter().any(|m| m.as_str() == Some("S256"))
    {
        eprintln!(
            "{registry} does not take PKCE S256 challenges, which the browser login needs. Pass --token <token> instead."
        );
        return Err(1);
    }
    let (verifier, challenge) = pkce_pair();
    let redirect = Loopback::new(random_state()).map_err(|e| {
        eprintln!("cannot listen on 127.0.0.1 for the browser to come back: {e}. Pass --token <token> instead.");
        1
    })?;
    let url = authorize_url(&authorize, &redirect.redirect_uri, &challenge, &redirect.state);
    let mut opened = false;
    if open_browser {
        println!("Opening your browser to sign in to {registry}...");
        opened = webbrowser::open(&url).is_ok();
    }
    if opened {
        println!("If your browser did not open, visit:");
    } else {
        println!("Open this address in a browser on this machine to sign in to {registry}:");
    }
    println!("  {url}");
    println!("Waiting for you to authorize the Avenue CLI in the browser (Ctrl-C to cancel)...");
    let Some((answer, mut stream)) = redirect.wait(wait) else {
        eprintln!(
            "The browser did not come back within {} minutes; nothing was saved. Run 'avenue mod login' again.",
            wait.as_secs() / 60
        );
        return Err(1);
    };
    let tail = " You can close this tab and return to the terminal.";
    let code = match answer {
        Answer::Code(code) => code,
        Answer::Error { error, description } => {
            if error == "access_denied" {
                eprintln!("The login was denied in the browser; nothing was saved.");
                reply(
                    &mut stream,
                    200,
                    "Sign-in failed.",
                    &format!("The sign-in was denied.{tail}"),
                );
            } else {
                let why = if description.is_empty() { error } else { description };
                let reason = printable(&why, 300).trim_end_matches('.').to_owned();
                eprintln!("The registry refused the login: {reason}. Nothing was saved.");
                reply(&mut stream, 200, "Sign-in failed.", &format!("{reason}.{tail}"));
            }
            return Err(1);
        }
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect.redirect_uri.as_str()),
        ("client_id", CLIENT_NAME),
        ("code_verifier", verifier.as_str()),
    ];
    let (status, granted) = match oauth_request(registry, &token_endpoint, Some(&form)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            reply(
                &mut stream,
                200,
                "Sign-in failed.",
                &format!("The CLI could not reach {registry} to finish signing in.{tail}"),
            );
            return Err(1);
        }
    };
    let token = str_of(&granted, "access_token").trim();
    if status == 200 && !token.is_empty() {
        reply(&mut stream, 200, "Signed in to Avenue.", tail.trim());
        return Ok(token.to_owned());
    }
    let why = match str_of(&granted, "error_description") {
        "" => error_text(status, &granted),
        d => d.to_owned(),
    };
    let reason = printable(&why, 300).trim_end_matches('.').to_owned();
    eprintln!("The registry refused the login: {reason}. Nothing was saved; run 'avenue mod login' again.");
    reply(
        &mut stream,
        200,
        "Sign-in failed.",
        &format!("The registry refused the login: {reason}.{tail}"),
    );
    Err(1)
}

fn prompt_for_token(registry: &str) -> Result<String, i32> {
    println!(
        "{registry} has no browser login, which `avenue mod login` needs. Paste a personal API token the registry's operator issued to you."
    );
    print!("API token: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
        println!();
        return Err(1);
    }
    let token = line.trim();
    if token.is_empty() {
        eprintln!("No token given; nothing was saved.");
        return Err(2);
    }
    Ok(token.to_owned())
}

/// `whoami` with `token`: Ok(account) or Err(exit code) with the reason printed.
pub fn fetch_account(registry: &str, token: &str) -> Result<Json, i32> {
    let (status, account) = request(registry, "GET", "/whoami", Some(token), None).map_err(|e| {
        eprintln!("{e}");
        1
    })?;
    if matches!(status, 401 | 403) {
        eprintln!("{registry} refused the token (wrong, expired or revoked). {LOGIN_FIRST}");
        return Err(2);
    }
    if status != 200 || str_of(&account, "username").is_empty() {
        eprintln!(
            "{registry} could not say who the token belongs to: {}",
            error_text(status, &account)
        );
        return Err(1);
    }
    Ok(account)
}

/// The longest team slug the CLI accepts or shows.
pub const TEAM_SLUG_MAX: usize = 100;
const TEAM_NAME_MAX: usize = 80;

/// Whether `slug` looks like a team slug: a letter or digit, then letters, digits, '-' or '_'.
pub fn is_team_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && slug.len() <= TEAM_SLUG_MAX
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The teams `whoami` says the account may publish for, as (slug, name), in the registry's order. Entries
/// without a usable slug, duplicates and the reserved `personal` are dropped; a missing name falls back to
/// the slug. Names are made safe to print.
pub fn publish_teams(account: &Json) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for item in account
        .get("publish_teams")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        let slug = str_of(item, "slug").trim();
        if !is_team_slug(slug) || slug.eq_ignore_ascii_case("personal") || out.iter().any(|(s, _)| s == slug) {
            continue;
        }
        let name = printable(str_of(item, "name"), TEAM_NAME_MAX);
        let name = if name.is_empty() { slug.to_owned() } else { name };
        out.push((slug.to_owned(), name));
    }
    out
}

fn print_account(registry: &str, account: &Json) {
    let teams = publish_teams(account);
    if !teams.is_empty() {
        println!("  Teams you can publish for (--owner TEAM_SLUG):");
        for (slug, name) in &teams {
            println!("    {slug}  {name}");
        }
    }
    let two_factor = account.get("two_factor_enabled") == Some(&Value::Bool(true));
    println!(
        "  Two-factor authentication (2FA / Passkey): {}",
        if two_factor { "enabled" } else { "NOT enabled" }
    );
    let github = account
        .get("github_connected")
        .is_some_and(|v| v.as_bool() == Some(true));
    println!("  GitHub: {}", if github { "connected" } else { "not connected" });
    if !two_factor {
        println!("{}", two_factor_warning(registry));
    }
}

pub fn interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

pub fn cmd_login(registry: Option<&str>, token: Option<&str>, no_browser: bool) -> i32 {
    let registry = match registry_url(registry) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let mut token = token.unwrap_or("").trim().to_owned();
    if token == "-" {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        token = line.trim().to_owned();
        if token.is_empty() {
            eprintln!("--token -: no token on stdin; nothing was saved.");
            return 2;
        }
    }
    let env = std::env::var(TOKEN_ENV).unwrap_or_default();
    if token.is_empty() && !env.trim().is_empty() {
        if !env_token_allowed(&registry) {
            eprintln!(
                "{TOKEN_ENV} is set, but {registry} is not the public registry: the token is not sent there. Set {TOKEN_REGISTRY_ENV}={registry} to use it with this registry, or pass --token."
            );
            return 2;
        }
        token = env.trim().to_owned();
        println!("Using the token in {TOKEN_ENV}.");
    }
    if token.is_empty() {
        if !interactive() && !no_browser {
            eprintln!(
                "No terminal to approve a browser login: pass --token <token> (or --token - to read it from stdin) or set {TOKEN_ENV}. Run `avenue mod login` once on a machine with a browser; the CLI keeps the token it gets, and CI can reuse it through {TOKEN_ENV}."
            );
            return 2;
        }
        match browser_login(&registry, !no_browser, OAUTH_WAIT) {
            Ok(t) => token = t,
            Err(code) => return code,
        }
    }
    let account = match fetch_account(&registry, &token) {
        Ok(a) => a,
        Err(code) => return code,
    };
    let username = str_of(&account, "username").to_owned();
    match store_login(&registry, &token, &username) {
        Ok(path) => {
            println!("Logged in to {registry} as {username}.");
            println!("Credentials saved to {} (readable only by you).", path.display());
        }
        Err(e) => {
            eprintln!("cannot save the credentials: {e}");
            return 1;
        }
    }
    print_account(&registry, &account);
    0
}

pub fn cmd_logout(registry: Option<&str>) -> i32 {
    let registry = match registry_url(registry) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    match forget_login(&registry) {
        Ok(true) => println!(
            "Logged out of {registry}: removed the saved token from {}.",
            credentials_path().display()
        ),
        Ok(false) => println!("Not logged in to {registry}: no saved token to remove."),
        Err(e) => {
            eprintln!("cannot update {}: {e}", credentials_path().display());
            return 1;
        }
    }
    if !std::env::var(TOKEN_ENV).unwrap_or_default().trim().is_empty() {
        println!("Note: {TOKEN_ENV} is still set in this environment, and the CLI uses it.");
    }
    0
}

pub fn cmd_whoami(registry: Option<&str>) -> i32 {
    let registry = match registry_url(registry) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let Some((token, source)) = api_token(&registry) else {
        eprintln!("Not logged in to {registry}. {LOGIN_FIRST}");
        return 2;
    };
    match fetch_account(&registry, &token) {
        Ok(account) => {
            println!(
                "Logged in to {registry} as {} (token from {source})",
                str_of(&account, "username")
            );
            print_account(&registry, &account);
            0
        }
        Err(code) => code,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Tests that change the process environment run one at a time.
    pub static ENV: Mutex<()> = Mutex::new(());

    #[test]
    fn registry_addresses() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            registry_url(Some("https://r.example.com/")).unwrap(),
            "https://r.example.com"
        );
        assert!(registry_url(Some("http://127.0.0.1:8000")).is_ok());
        assert!(registry_url(Some("http://localhost:8000")).is_ok());
        assert!(registry_url(Some("http://evil.com")).is_err());
        assert!(registry_url(Some("https://u:p@r.com")).is_err());
        assert!(registry_url(Some("https://r.com/?q=1")).is_err());
        assert!(registry_url(Some("ftp://r.com")).is_err());
    }

    #[test]
    fn pkce_is_s256_of_the_verifier() {
        let (verifier, challenge) = pkce_pair();
        assert_eq!(verifier.len(), 86);
        assert!(
            verifier
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(challenge, pkce_challenge(&verifier));
        assert_ne!(random_state(), random_state());
        assert_eq!(random_state().len(), 32);
    }

    #[test]
    fn authorize_url_keeps_the_endpoint_query() {
        let url = authorize_url(
            "https://r.com/oauth/authorize?x=1",
            "http://127.0.0.1:5/callback",
            "ch",
            "st",
        );
        assert!(url.starts_with("https://r.com/oauth/authorize?x=1&response_type=code&client_id=avenue-cli"));
        let parsed = url::Url::parse(&url).unwrap();
        let q: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["redirect_uri"], "http://127.0.0.1:5/callback");
        assert_eq!(q["state"], "st");
        assert_eq!(q["scope"], "mods");
        assert!(!q["device_name"].is_empty());
    }

    #[test]
    fn json_bodies_and_errors() {
        assert!(json_body(b"  ").is_empty());
        assert_eq!(str_of(&json_body(b"<html>"), "detail"), "<html>");
        assert!(json_body(b"[1]").contains_key("data"));
        let m = json_body(br#"{"error": "nope"}"#);
        assert_eq!(error_text(409, &m), "nope");
        assert_eq!(error_text(500, &Json::new()), "HTTP 500");
    }

    #[test]
    fn publish_teams_from_whoami() {
        let account = json_body(
            br#"{"username": "ana", "publish_teams": [
                {"slug": "orbit-team", "name": "Orbit\u001b[31m Team"},
                {"slug": "no-name"},
                {"slug": "orbit-team", "name": "dup"},
                {"slug": "personal", "name": "reserved"},
                {"slug": "bad slug", "name": "x"},
                {"name": "no slug"},
                "not an object"
            ]}"#,
        );
        assert_eq!(
            publish_teams(&account),
            [
                ("orbit-team".to_owned(), "Orbit[31m Team".to_owned()),
                ("no-name".to_owned(), "no-name".to_owned())
            ]
        );
        assert!(publish_teams(&json_body(br#"{"username": "ana"}"#)).is_empty());
        assert!(publish_teams(&json_body(br#"{"publish_teams": null}"#)).is_empty());
        assert!(is_team_slug("a_b-9"));
        assert!(!is_team_slug("-a"));
        assert!(!is_team_slug(""));
        assert!(!is_team_slug(&"a".repeat(TEAM_SLUG_MAX + 1)));
    }

    #[test]
    fn multipart_layout() {
        let body = multipart_body(
            &[("mod_id", "x".into())],
            &[("a\"b.tar.gz".into(), b"DATA".to_vec())],
            "BOUND",
            "archive",
        );
        let text = String::from_utf8(body).unwrap();
        assert_eq!(
            text,
            "--BOUND\r\nContent-Disposition: form-data; name=\"mod_id\"\r\n\r\nx\r\n--BOUND\r\nContent-Disposition: form-data; name=\"archive\"; filename=\"a\\\"b.tar.gz\"\r\nContent-Type: application/octet-stream\r\n\r\nDATA\r\n--BOUND--\r\n"
        );
    }

    #[test]
    fn credentials_round_trip_in_the_python_format() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        // SAFETY: tests that touch the environment hold the ENV lock.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", d.path());
            std::env::remove_var(TOKEN_ENV);
        }
        assert_eq!(credentials_path(), d.path().join("avenue/credentials.json"));
        // A file the Python CLI wrote is read as it is.
        std::fs::create_dir_all(d.path().join("avenue")).unwrap();
        std::fs::write(
            credentials_path(),
            "{\n  \"registries\": {\n    \"https://r.example.com\": {\n      \"saved_at\": \"2026-01-01T00:00:00Z\",\n      \"token\": \"py-token\",\n      \"username\": \"ana\"\n    }\n  }\n}\n",
        )
        .unwrap();
        assert_eq!(api_token("https://r.example.com").unwrap().0, "py-token");
        let path = store_login("https://b.example.com", "tok", "bob").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["registries"]["https://b.example.com"]["username"], "bob");
        assert_eq!(value["registries"]["https://r.example.com"]["token"], "py-token");
        assert!(text.ends_with("}\n"));
        assert!(text.find("https://b.example.com").unwrap() < text.find("https://r.example.com").unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(forget_login("https://b.example.com").unwrap());
        assert!(!forget_login("https://b.example.com").unwrap());
        assert!(forget_login("https://r.example.com").unwrap());
        assert!(!credentials_path().exists());
        unsafe { std::env::remove_var("XDG_CONFIG_HOME") };
    }

    #[test]
    fn env_token_goes_only_to_trusted_registries() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::remove_var(TOKEN_REGISTRY_ENV) };
        assert!(env_token_allowed(DEFAULT_REGISTRY));
        assert!(env_token_allowed("http://127.0.0.1:9000"));
        assert!(!env_token_allowed("https://evil.example.com"));
        unsafe { std::env::set_var(TOKEN_REGISTRY_ENV, "https://evil.example.com/") };
        assert!(env_token_allowed("https://evil.example.com"));
        unsafe { std::env::remove_var(TOKEN_REGISTRY_ENV) };
    }

    #[test]
    fn loopback_checks_path_and_state() {
        let lb = Loopback::new("good-state".into()).unwrap();
        let uri = lb.redirect_uri.clone();
        let port: u16 = uri
            .split(':')
            .nth(2)
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let client = std::thread::spawn(move || {
            let get = |path: &str| {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                out
            };
            let a = get("/other");
            let b = get("/callback?code=c&state=bad");
            let c = get("/callback?code=the-code&state=good-state");
            (a, b, c)
        });
        let (answer, mut stream) = lb.wait(Duration::from_secs(10)).unwrap();
        assert_eq!(answer, Answer::Code("the-code".into()));
        reply(&mut stream, 200, "Signed in to Avenue.", "ok");
        drop(stream);
        let (a, b, c) = client.join().unwrap();
        assert!(a.starts_with("HTTP/1.1 404"));
        assert!(b.starts_with("HTTP/1.1 400"));
        assert!(c.starts_with("HTTP/1.1 200") && c.contains("Signed in to Avenue."));
    }

    #[test]
    fn origin_is_the_destination_origin_only() {
        // The token endpoint and the registry live on different hosts; each POST gets its own origin.
        assert_eq!(
            origin_of("https://avenue4.dev/oauth/token").as_deref(),
            Some("https://avenue4.dev")
        );
        assert_eq!(
            origin_of("https://mods.avenue4.dev/api/v1/cli/mods/x/versions?a=1#f").as_deref(),
            Some("https://mods.avenue4.dev")
        );
        assert_eq!(
            origin_of("https://avenue4.dev:443/oauth/token").as_deref(),
            Some("https://avenue4.dev")
        );
        assert_eq!(
            origin_of("https://r.example.com:8443/x").as_deref(),
            Some("https://r.example.com:8443")
        );
        assert_eq!(
            origin_of("http://127.0.0.1:8000/oauth/token").as_deref(),
            Some("http://127.0.0.1:8000")
        );
        assert_eq!(
            origin_of("https://MODS.Avenue4.dev/").as_deref(),
            Some("https://mods.avenue4.dev")
        );
        // Never for unsafe destinations, and never carrying credentials.
        assert_eq!(origin_of("http://avenue4.dev/oauth/token"), None);
        assert_eq!(origin_of("https://u:p@avenue4.dev/oauth/token"), None);
        assert_eq!(origin_of("ftp://avenue4.dev/"), None);
        assert_eq!(origin_of("not a url"), None);
    }

    #[test]
    fn bodied_request_to_unsafe_destination_is_refused_before_sending() {
        // Refused locally: no connection is attempted for a plain-http remote host.
        let req = agent().post("http://avenue4.dev/oauth/token");
        let err = send(
            DEFAULT_REGISTRY,
            req,
            Some(("application/x-www-form-urlencoded", b"a=b")),
        )
        .unwrap_err();
        assert!(err.0.contains("refusing to send"), "{err}");
    }
}
