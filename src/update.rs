//! `avenue self-update` and the "update available" notice after a command.
//!
//! The releases live where the install scripts take them from: `<base>/VERSION` (the latest version, one line),
//! `<base>/avenue-<target>.tar.gz` (`.zip` on Windows) and its `.sha256`. `<base>` is `$AVENUE_CLI_BASE_URL`,
//! else `https://avenue4.dev/cli/latest/`.

use crate::registry::safe_endpoint;
use sha2::{Digest, Sha256};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const BASE_URL_ENV: &str = "AVENUE_CLI_BASE_URL";
pub const DEFAULT_BASE_URL: &str = "https://avenue4.dev/cli/latest/";
/// `0` turns the notice off; `1` checks even when stderr is not a terminal.
pub const CHECK_ENV: &str = "AVENUE_UPDATE_CHECK";
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_ARCHIVE: u64 = 64 << 20;
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// The release folder: https, or http on this machine, ending in '/'.
pub fn base_url() -> Result<String, String> {
    let raw = std::env::var(BASE_URL_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.into());
    let mut url = raw.trim().to_owned();
    if !url.ends_with('/') {
        url.push('/');
    }
    match safe_endpoint(&url) {
        Some(u) if u.query().is_none() && u.fragment().is_none() => Ok(url),
        _ => Err(format!(
            "{BASE_URL_ENV}: {url} is not https:// (or http:// on this machine)"
        )),
    }
}

/// The Rust target the release archives are named after.
pub fn target() -> String {
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "macos") {
        format!("{arch}-apple-darwin")
    } else if cfg!(windows) {
        format!("{arch}-pc-windows-msvc")
    } else {
        format!("{arch}-unknown-linux-musl")
    }
}

fn archive_name() -> String {
    format!("avenue-{}.{}", target(), if cfg!(windows) { "zip" } else { "tar.gz" })
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .user_agent(&format!("avenue-cli/{CURRENT}"))
        .build()
}

fn fetch(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let response = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("{url}: HTTP {code}"),
        other => format!("{url}: {other}"),
    })?;
    let mut data = Vec::new();
    response
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("{url}: {e}"))?;
    if data.len() as u64 > limit {
        return Err(format!("{url}: larger than {limit} bytes"));
    }
    Ok(data)
}

/// The version `<base>/VERSION` names.
pub fn latest(base: &str, timeout: Duration) -> Result<semver::Version, String> {
    let url = format!("{base}VERSION");
    let text = fetch(&agent(timeout), &url, 256)?;
    let text = String::from_utf8_lossy(&text);
    let v = text.trim().trim_start_matches('v');
    semver::Version::parse(v).map_err(|_| format!("{url} does not name a version: {:?}", text.trim()))
}

fn current() -> semver::Version {
    semver::Version::parse(CURRENT).expect("the crate version is semver")
}

/// `latest` is newer than this build.
pub fn is_newer(latest: &semver::Version) -> bool {
    *latest > current()
}

// ---- the notice --------------------------------------------------------------------------------------------------

fn cache_path() -> PathBuf {
    crate::registry::credentials_path().with_file_name("update-check.json")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The latest version: from the cache when it was asked for in the last day, else from the release folder (a
/// short timeout; a failure is remembered too, so an offline machine is not slowed down on every command).
fn latest_cached(base: &str) -> Option<semver::Version> {
    let path = cache_path();
    let cached: serde_json::Value = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let checked = cached
        .get("checked_at")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let same_base = cached.get("base").and_then(serde_json::Value::as_str) == Some(base);
    if same_base && now().saturating_sub(checked) < CHECK_EVERY.as_secs() {
        return cached
            .get("latest")
            .and_then(serde_json::Value::as_str)
            .and_then(|v| semver::Version::parse(v).ok());
    }
    let found = latest(base, CHECK_TIMEOUT).ok();
    let record = serde_json::json!({
        "base": base,
        "checked_at": now(),
        "latest": found.as_ref().map(ToString::to_string),
    });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, serde_json::to_vec(&record).unwrap_or_default());
    found
}

/// After a command: "Update available" on stderr when a newer release is out. Only at a terminal (or with
/// `AVENUE_UPDATE_CHECK=1`); `AVENUE_UPDATE_CHECK=0` or `CI` turn it off.
pub fn notice() {
    let setting = std::env::var(CHECK_ENV).unwrap_or_default();
    let forced = setting == "1";
    if setting == "0" || (!forced && (std::env::var_os("CI").is_some() || !std::io::stderr().is_terminal())) {
        return;
    }
    let Ok(base) = base_url() else { return };
    if let Some(latest) = latest_cached(&base).filter(is_newer) {
        eprintln!();
        eprintln!("Update available: avenue {CURRENT} -> {latest}. Run `avenue self-update` to install it.");
    }
}

// ---- self-update -------------------------------------------------------------------------------------------------

/// `avenue self-update [--check]`: shows this version and the latest, and with a newer one (and no `--check`)
/// downloads it, checks its SHA-256 and puts it in place of the running binary.
pub fn cmd_self_update(check_only: bool) -> i32 {
    println!("avenue {CURRENT} ({})", target());
    let base = match base_url() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let latest = match latest(&base, Duration::from_secs(15)) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Cannot find the latest release: {e}");
            return 1;
        }
    };
    let _ = std::fs::write(
        cache_path(),
        serde_json::to_vec(&serde_json::json!({"base": base, "checked_at": now(), "latest": latest.to_string()}))
            .unwrap_or_default(),
    );
    println!("Latest release: {latest}");
    if !is_newer(&latest) {
        println!("avenue is up to date.");
        return 0;
    }
    if check_only {
        println!("Update available: run `avenue self-update` to install {latest}.");
        return 0;
    }
    let exe = match std::env::current_exe().and_then(|p| p.canonicalize()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Cannot find the running binary: {e}");
            return 1;
        }
    };
    match install(&base, &exe) {
        Ok(()) => {
            println!("Updated avenue {CURRENT} -> {latest} at {}", exe.display());
            0
        }
        Err(e) => {
            eprintln!("Update failed, avenue {CURRENT} is unchanged: {e}");
            1
        }
    }
}

fn install(base: &str, exe: &Path) -> Result<(), String> {
    let name = archive_name();
    let url = format!("{base}{name}");
    println!("Downloading {url}");
    let agent = agent(DOWNLOAD_TIMEOUT);
    let archive = fetch(&agent, &url, MAX_ARCHIVE)?;
    let sums = fetch(&agent, &format!("{url}.sha256"), 4096)?;
    let expected = String::from_utf8_lossy(&sums)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if expected.len() != 64 {
        return Err(format!("{url}.sha256 holds no SHA-256"));
    }
    let actual = format!("{:x}", Sha256::digest(&archive));
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch for {name} (expected {expected}, got {actual})"
        ));
    }
    let binary = unpack(&archive)?;
    replace(exe, &binary)
}

/// The `avenue` (`avenue.exe`) binary inside a release archive.
fn unpack(archive: &[u8]) -> Result<Vec<u8>, String> {
    let wanted = if cfg!(windows) { "avenue.exe" } else { "avenue" };
    let is_it = |p: &Path| p.file_name().and_then(|n| n.to_str()) == Some(wanted);
    if cfg!(windows) {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).map_err(|e| format!("bad zip: {e}"))?;
        for i in 0..zip.len() {
            let file = zip.by_index(i).map_err(|e| format!("bad zip: {e}"))?;
            if file.is_file() && file.enclosed_name().is_some_and(|p| is_it(&p)) {
                let mut out = Vec::new();
                file.take(MAX_ARCHIVE)
                    .read_to_end(&mut out)
                    .map_err(|e| e.to_string())?;
                return Ok(out);
            }
        }
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        for entry in tar.entries().map_err(|e| format!("bad archive: {e}"))? {
            let mut entry = entry.map_err(|e| format!("bad archive: {e}"))?;
            let path = entry.path().map_err(|e| e.to_string())?.into_owned();
            if entry.header().entry_type().is_file() && is_it(&path) {
                let mut out = Vec::new();
                entry
                    .by_ref()
                    .take(MAX_ARCHIVE)
                    .read_to_end(&mut out)
                    .map_err(|e| e.to_string())?;
                return Ok(out);
            }
        }
    }
    Err(format!("the archive holds no {wanted}"))
}

/// Writes `binary` next to `exe`, then renames it over `exe` (Windows moves the running one aside first).
fn replace(exe: &Path, binary: &[u8]) -> Result<(), String> {
    let dir = exe.parent().ok_or("the binary has no folder")?;
    let fresh = dir.join(format!(".avenue-update-{}", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&fresh)?;
        f.write_all(binary)?;
        f.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&fresh);
        return Err(format!("cannot write in {}: {e}", dir.display()));
    }
    if cfg!(windows) {
        let old = exe.with_extension("old.exe");
        let _ = std::fs::remove_file(&old);
        if let Err(e) = std::fs::rename(exe, &old) {
            let _ = std::fs::remove_file(&fresh);
            return Err(format!("cannot move {} aside: {e}", exe.display()));
        }
    }
    std::fs::rename(&fresh, exe).map_err(|e| {
        let _ = std::fs::remove_file(&fresh);
        format!("cannot replace {}: {e}", exe.display())
    })
}

/// Windows: the binary a previous update moved aside.
pub fn clean_leftover() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::fs::remove_file(exe.with_extension("old.exe"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_versions() {
        assert!(archive_name().starts_with("avenue-") && archive_name().contains(std::env::consts::ARCH));
        assert!(is_newer(&semver::Version::parse("999.0.0").unwrap()));
        assert!(!is_newer(&current()));
        assert!(!is_newer(&semver::Version::parse("0.0.0").unwrap()));
    }

    #[test]
    fn unpacks_the_binary_from_a_release_archive() {
        if cfg!(windows) {
            return;
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut tar = tar::Builder::new(&mut gz);
            for (path, body) in [("avenue-x/README", &b"r"[..]), ("avenue-x/avenue", &b"BIN"[..])] {
                let mut h = tar::Header::new_gnu();
                h.set_size(body.len() as u64);
                h.set_mode(0o755);
                h.set_cksum();
                tar.append_data(&mut h, path, body).unwrap();
            }
            tar.finish().unwrap();
        }
        let data = gz.finish().unwrap();
        assert_eq!(unpack(&data).unwrap(), b"BIN");
        assert!(unpack(b"not gzip").is_err());
    }
}
