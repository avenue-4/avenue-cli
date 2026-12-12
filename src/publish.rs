//! `mod publish`: local checks, the registry's preflight, the source `.tar.gz` upload and the build.

use crate::check::{external_path_problems, lockfile_problem, validate_manifest};
use crate::registry::{self, Json, error_text, str_of};
use crate::util::*;
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const SOURCE_FILES: &[&str] = &[
    "mod.toml",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "build.rs",
    "README.md",
    "LICENSE",
];
const SOURCE_FOLDERS: &[&str] = &["src", "locales", "assets", "shaders", "ui", "theme"];
const SOURCE_SKIP_DIRS: &[&str] = &["target", ".git", "__pycache__", "node_modules"];
const SOURCE_SKIP_FILES: &[&str] = &[".DS_Store"];
pub const SOURCE_ARCHIVE_MAX: usize = 64 * 1024 * 1024;
const README_LOCALES: &[&str] = &["en", "pt-BR", "es", "de", "ru", "zh-CN"];
const SERVER_SCORE_NOTE: &str =
    "Note: Official Avenue Quality Score (0-100) is always computed by the server when it checks the upload.";
const BUILD_WAIT_LIMIT: Duration = Duration::from_secs(3600);
const BUILD_POLL_RETRIES: u32 = 3;
const BUILD_DONE: &[&str] = &[
    "published",
    "pending_review",
    "failed",
    "rejected",
    "cancelled",
    "error",
];
const LOG_TAIL_LINES: usize = 30;

static LICENSE_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(LICEN[CS]E|COPYING)([-._].*)?$").unwrap());
static SPDX_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"SPDX-License-Identifier:\s*([^\s*/#]+(?:\s+(?:OR|AND|WITH)\s+[^\s*/#]+)*)").unwrap());

fn build_state(state: &str) -> String {
    match state {
        "queued" => "Queued",
        "building" => "Building",
        "scanning" => "Scanning",
        "published" => "Published",
        "failed" | "error" => "Failed",
        "rejected" => "Rejected",
        "cancelled" => "Cancelled",
        "pending_review" => "Waiting for review",
        "" => "Unknown",
        other => return title_case(other),
    }
    .into()
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase())
        .unwrap_or_default()
}

/// The license files at the top of the mod folder.
pub fn license_files(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(root)
        .map(|d| {
            d.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && LICENSE_FILE.is_match(&p.file_name().unwrap_or_default().to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// The SPDX id a license file stands for: its `SPDX-License-Identifier:` line, else its wording; `""` otherwise.
pub fn license_of_text(text: &str) -> String {
    if let Some(m) = SPDX_TAG.captures(text) {
        return m[1].trim().to_owned();
    }
    let words = text.to_uppercase().split_whitespace().collect::<Vec<_>>().join(" ");
    // The GNU licenses quote each other (the GPL's text names the LGPL and the AGPL): a file is the one it names first.
    const GNU: &[(&str, &str)] = &[
        ("AGPL-3.0-only", "GNU AFFERO GENERAL PUBLIC LICENSE"),
        ("LGPL-3.0-only", "GNU LESSER GENERAL PUBLIC LICENSE"),
        ("GPL-3.0-only", "GNU GENERAL PUBLIC LICENSE"),
    ];
    if let Some((_, id)) = GNU
        .iter()
        .filter_map(|(id, title)| words.find(title).map(|at| (at, *id)))
        .min()
    {
        return if words.contains("VERSION 3") {
            id.to_owned()
        } else {
            String::new()
        };
    }
    const PHRASES: &[(&str, &[&str])] = &[
        ("Apache-2.0", &["APACHE LICENSE", "VERSION 2.0"]),
        ("MPL-2.0", &["MOZILLA PUBLIC LICENSE", "2.0"]),
        (
            "Unlicense",
            &["FREE AND UNENCUMBERED SOFTWARE RELEASED INTO THE PUBLIC DOMAIN"],
        ),
        (
            "ISC",
            &["PERMISSION TO USE, COPY, MODIFY, AND/OR DISTRIBUTE THIS SOFTWARE FOR ANY PURPOSE"],
        ),
        ("Zlib", &["ALTERED SOURCE VERSIONS MUST BE PLAINLY MARKED"]),
        (
            "BSD-3-Clause",
            &["REDISTRIBUTION AND USE IN SOURCE AND BINARY FORMS", "NEITHER THE NAME"],
        ),
        ("BSD-2-Clause", &["REDISTRIBUTION AND USE IN SOURCE AND BINARY FORMS"]),
        ("MIT", &["PERMISSION IS HEREBY GRANTED, FREE OF CHARGE"]),
        ("MIT", &["MIT LICENSE"]),
    ];
    PHRASES
        .iter()
        .find(|(_, p)| p.iter().all(|x| words.contains(x)))
        .map(|(id, _)| (*id).to_owned())
        .unwrap_or_default()
}

/// The languages the mod has a README in besides README.md, in the registry's order.
pub fn readme_locales(root: &Path) -> Vec<&'static str> {
    let top = Regex::new(r"^readme\.([a-z]{2}(?:[-_][a-z]{2})?)\.(?:md|markdown)$").unwrap();
    let sub = Regex::new(r"^([a-z]{2}(?:[-_][a-z]{2})?)\.(?:md|markdown)$").unwrap();
    let mut found = std::collections::BTreeSet::new();
    let mut scan = |dir: PathBuf, rule: &Regex| {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if let Some(m) = rule.captures(&name)
                && e.path().is_file()
            {
                found.insert(m[1].replace('_', "-"));
            }
        }
    };
    scan(root.to_path_buf(), &top);
    scan(root.join("readme"), &sub);
    README_LOCALES
        .iter()
        .copied()
        .filter(|c| found.contains(&c.to_lowercase()))
        .collect()
}

fn inside(path: &Path, root: &Path) -> bool {
    std::fs::canonicalize(path).is_ok_and(|p| p.starts_with(root))
}

/// (file, archive name) of the project's source, sorted by name, and the skipped links that leave the folder.
pub fn source_entries(root: &Path) -> (Vec<(PathBuf, String)>, Vec<String>) {
    let root = absolute(root);
    let mut found: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut skipped = Vec::new();
    let is_link = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    let add = |path: PathBuf, found: &mut BTreeMap<String, PathBuf>, skipped: &mut Vec<String>| {
        let rel = rel_posix(&root, &path);
        if is_link(&path) && !inside(&path, &root) {
            skipped.push(rel);
            return;
        }
        if path.is_file() {
            found.insert(rel, path);
        }
    };
    let mut names: std::collections::BTreeSet<String> = SOURCE_FILES.iter().map(|s| (*s).to_owned()).collect();
    names.extend(
        license_files(&root)
            .iter()
            .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()),
    );
    for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("README") && n.ends_with(".md") {
            names.insert(n);
        }
    }
    for name in names {
        if root.join(&name).is_file() {
            add(root.join(&name), &mut found, &mut skipped);
        }
    }
    for folder in SOURCE_FOLDERS {
        let base = root.join(folder);
        if is_link(&base) && !inside(&base, &root) {
            skipped.push((*folder).to_owned());
            continue;
        }
        if !base.is_dir() {
            continue;
        }
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_dir() {
                    if SOURCE_SKIP_DIRS.contains(&name.as_str()) {
                        continue;
                    }
                    if is_link(&p) && !inside(&p, &root) {
                        skipped.push(rel_posix(&root, &p));
                        continue;
                    }
                    stack.push(p);
                } else if !SOURCE_SKIP_FILES.contains(&name.as_str()) {
                    add(p, &mut found, &mut skipped);
                }
            }
        }
    }
    skipped.sort();
    (found.into_iter().map(|(rel, p)| (p, rel)).collect(), skipped)
}

/// The source as a deterministic `.tar.gz` (sorted names, mtime 0, mode 0644, owner 0): (archive, names, skipped).
/// A source archive: (bytes, names in it, skipped links).
pub type SourceArchive = (Vec<u8>, Vec<String>, Vec<String>);

pub fn pack_source(root: &Path) -> Result<SourceArchive, String> {
    let (entries, skipped) = source_entries(root);
    let gz = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::best());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    for (path, name) in &entries {
        let data = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_entry_type(tar::EntryType::Regular);
        tar.append_data(&mut header, name, data.as_slice())
            .map_err(|e| format!("{name}: {e}"))?;
    }
    let gz = tar.into_inner().map_err(|e| e.to_string())?;
    let archive = gz.finish().map_err(|e| e.to_string())?;
    if archive.len() > SOURCE_ARCHIVE_MAX {
        return Err(format!(
            "the source archive is {} MiB; the limit is {} MiB (is a build output or a data folder in it?)",
            archive.len() / (1024 * 1024),
            SOURCE_ARCHIVE_MAX / (1024 * 1024)
        ));
    }
    Ok((archive, entries.into_iter().map(|(_, n)| n).collect(), skipped))
}

/// How many compiler warnings `cargo check` reports for the mod crate itself, or None when it fails.
fn cargo_check_warnings(root: &Path) -> Option<usize> {
    let mut cmd = std::process::Command::new("cargo");
    cmd.args(["check", "--quiet", "--message-format=json"])
        .current_dir(root);
    if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        cmd.env("CARGO_BUILD_JOBS", "2");
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let own = absolute(&root.join("Cargo.toml"));
    let mut seen = std::collections::BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if str_of(&m, "reason") != "compiler-message" || absolute(Path::new(str_of(&m, "manifest_path"))) != own {
            continue;
        }
        let msg = m.get("message").cloned().unwrap_or_default();
        if msg.get("level").and_then(Value::as_str) == Some("warning") {
            let key = msg
                .get("rendered")
                .or_else(|| msg.get("message"))
                .map(Value::to_string)
                .unwrap_or_else(|| seen.len().to_string());
            seen.insert(key);
        }
    }
    Some(seen.len())
}

/// The optional link to the mod's public source page: `--repo`, else Cargo.toml `repository`, when public https.
fn optional_repository(root: &Path, repo: Option<&str>) -> String {
    let link = repo
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            toml_key(&root.join("Cargo.toml"), "repository", "package")
                .trim()
                .to_owned()
        });
    if is_public_repo_url(&link) { link } else { String::new() }
}

fn line(state: &str, text: &str) {
    println!("  {state:<5} {text}");
}

/// A release that passed the local checks.
pub struct Plan {
    pub mod_id: String,
    pub version: String,
    pub kind: String,
    pub manifest: Value,
    pub repository: String,
}

impl Plan {
    /// The preflight body; `owner` only when one was chosen (left out, the registry decides).
    fn payload(&self, owner: Option<&str>) -> Value {
        let mut body = serde_json::json!({"mod_id": self.mod_id, "version": self.version, "kind": self.kind, "manifest": self.manifest});
        if let Some(owner) = owner {
            body["owner"] = Value::String(owner.to_owned());
        }
        body
    }
}

/// The `--owner` value that publishes a new mod under the signed-in account.
pub const OWNER_PERSONAL: &str = "personal";
const OWNER_PROMPT_TRIES: usize = 3;

/// `--owner`: `personal` (any case) or a team slug, trimmed.
pub fn parse_owner(value: &str) -> Result<String, String> {
    let v = value.trim();
    if v.eq_ignore_ascii_case(OWNER_PERSONAL) {
        return Ok(OWNER_PERSONAL.into());
    }
    if registry::is_team_slug(v) {
        return Ok(v.to_owned());
    }
    Err(format!(
        "{} is neither '{OWNER_PERSONAL}' nor a team slug (letters, digits, '-' and '_', at most {} characters)",
        repr_str(v),
        registry::TEAM_SLUG_MAX
    ))
}

/// How an owner reads in the CLI's output.
fn owner_label(owner: &str) -> String {
    if owner == OWNER_PERSONAL {
        "personal (your account)".into()
    } else {
        format!("team {owner}")
    }
}

/// The owner an answer to the chooser names: Ok(None) for Enter (the registry decides), Ok(Some(owner)) for a
/// number of the list, `personal` or a listed team slug, Err(()) otherwise. Numbers win over slugs.
pub fn owner_choice(answer: &str, teams: &[(String, String)]) -> Result<Option<String>, ()> {
    let a = answer.trim();
    if a.is_empty() {
        return Ok(None);
    }
    if let Ok(n) = a.parse::<usize>() {
        return match n {
            1 => Ok(Some(OWNER_PERSONAL.into())),
            n if n >= 2 && n - 2 < teams.len() => Ok(Some(teams[n - 2].0.clone())),
            _ => Err(()),
        };
    }
    if a.eq_ignore_ascii_case(OWNER_PERSONAL) {
        return Ok(Some(OWNER_PERSONAL.into()));
    }
    teams
        .iter()
        .find(|(slug, _)| slug.eq_ignore_ascii_case(a))
        .map(|(slug, _)| Some(slug.clone()))
        .ok_or(())
}

/// At a terminal without `--owner`: asks whether a new mod is personal or one of the teams `whoami` lists.
/// Ok(None) when there is no team to choose (or `whoami` does not answer): nothing is sent and the registry
/// decides, as before. Err(exit code) when the user gives up.
fn choose_owner(registry: &str, token: &str) -> Result<Option<String>, i32> {
    let account = match registry::request(registry, "GET", "/whoami", Some(token), None) {
        Ok((200, account)) => account,
        // The preflight reports a refused token or an unreachable registry.
        _ => return Ok(None),
    };
    let teams = registry::publish_teams(&account);
    if teams.is_empty() {
        return Ok(None);
    }
    let username = printable(str_of(&account, "username"), 60);
    println!("Who owns the mod if it is new? An existing mod keeps its owner: this choice never changes it.");
    println!(
        "  1) {OWNER_PERSONAL}  your account{}",
        if username.is_empty() {
            String::new()
        } else {
            format!(" ({username})")
        }
    );
    for (i, (slug, name)) in teams.iter().enumerate() {
        println!("  {}) {slug}  team {name}", i + 2);
    }
    for _ in 0..OWNER_PROMPT_TRIES {
        print!(
            "Owner [1-{}, a team slug, or Enter to let the registry decide]: ",
            teams.len() + 1
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).unwrap_or(0) == 0 {
            println!();
            eprintln!("Aborted: nothing was published.");
            return Err(1);
        }
        match owner_choice(&answer, &teams) {
            Ok(owner) => return Ok(owner),
            Err(()) => eprintln!("{} is not one of the choices.", repr_str(&printable(&answer, 60))),
        }
    }
    eprintln!("No owner chosen: nothing was published. Pass --owner {OWNER_PERSONAL}|TEAM_SLUG to skip the question.");
    Err(2)
}

fn toml_to_json(v: &toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s.clone()),
        toml::Value::Integer(i) => Value::from(*i),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
        toml::Value::Boolean(b) => Value::Bool(*b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => Value::Object(t.iter().map(|(k, v)| (k.clone(), toml_to_json(v))).collect()),
    }
}

/// The mandatory local checks of a release, then a preview. None when a mandatory check fails.
pub fn publish_gate(root: &Path, repo: Option<&str>, dry_run: bool) -> Option<Plan> {
    let manifest = read_manifest_table(root).unwrap_or_default();
    let kind = manifest
        .get("kind")
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .to_owned();
    if kind == "native" {
        eprintln!("{}", crate::check::NATIVE_REFUSAL);
        return None;
    }
    println!("Checking {} before publishing (mandatory):", root.display());
    let mut failed = false;
    let mut check = |ok: bool, text: &str, problems: &[String]| {
        if ok {
            line("ok", text);
            return;
        }
        failed = true;
        if problems.is_empty() {
            line("FAIL", text);
        }
        for p in problems {
            line("FAIL", p);
        }
    };
    let errors = validate_manifest(root);
    let mod_id = manifest
        .get("id")
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let version = manifest
        .get("version")
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let api = repr(manifest.get("api"));
    check(
        errors.is_empty(),
        &format!("{MANIFEST_FILE}: {mod_id} {version} (kind {kind}, api {api})"),
        &errors
            .iter()
            .map(|e| format!("{MANIFEST_FILE}: {e}"))
            .collect::<Vec<_>>(),
    );
    let summary = manifest
        .get("description")
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let short: String = summary.chars().take(72).collect();
    let more = if summary.chars().count() > 72 { "..." } else { "" };
    check(
        !summary.is_empty(),
        &format!("summary: {short}{more}"),
        &[format!(
            "{MANIFEST_FILE}: description is empty; it is the summary the registry shows under the mod's name"
        )],
    );
    let cargo = root.join("Cargo.toml");
    if kind == "wasm" && cargo.is_file() {
        let paths = external_path_problems(root);
        check(paths.is_empty(), "dependencies: none outside the mod folder", &paths);
        let lock = lockfile_problem(root);
        check(lock.is_none(), "Cargo.lock", &lock.into_iter().collect::<Vec<_>>());
    }
    match pack_source(root) {
        Ok((archive, names, skipped)) => {
            check(
                true,
                &format!("source archive: {} files, {} bytes", names.len(), archive.len()),
                &[],
            );
            for link in skipped {
                line(
                    "warn",
                    &format!("{link} is a link that leaves the mod folder: it is not in the archive"),
                );
            }
        }
        Err(e) => check(false, "source archive", &[format!("source archive: {e}")]),
    }
    let repository = optional_repository(root, repo);
    if !repository.is_empty() {
        line("info", &format!("repository link: {repository}"));
    }
    let files = license_files(root);
    let named = manifest.get("license").and_then(|v| v.as_str()).unwrap_or_default();
    if !named.is_empty() {
        // The registry takes the manifest's `license` before the LICENSE file's text.
        line("info", &format!("license: {named} (mod.toml)"));
    } else if let Some(first) = files.first() {
        let text = String::from_utf8_lossy(&std::fs::read(first).unwrap_or_default()).into_owned();
        let name = first.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let id = license_of_text(&text);
        let shown = if id.is_empty() { format!("see {name}") } else { id };
        line("info", &format!("license: {shown} ({name})"));
    } else {
        line("info", "no LICENSE file: the release is published as closed source");
    }
    println!("Preview (not mandatory):");
    if root.join("README.md").is_file() {
        line("ok", "README.md");
    } else {
        line("warn", "no README.md: the mod page would show only the summary");
    }
    let locales = readme_locales(root);
    let detail = if locales.is_empty() {
        format!(" (README.<locale>.md for {})", README_LOCALES.join(", "))
    } else {
        format!(" ({})", locales.join(", "))
    };
    line(
        "info",
        &format!("READMEs in other languages: {}{detail}", locales.len()),
    );
    if kind == "wasm" && cargo.is_file() && !failed {
        match cargo_check_warnings(root) {
            None => line("warn", "cargo check failed: the registry's build will fail too"),
            Some(0) => line("ok", "cargo check: 0 warning(s)"),
            Some(n) => line("warn", &format!("cargo check: {n} warning(s)")),
        }
    }
    println!("{SERVER_SCORE_NOTE}");
    if failed {
        eprintln!(
            "The local checks failed: nothing was sent to the registry. Fix them and run `avenue mod publish{}` again.",
            if dry_run { " --dry-run" } else { "" }
        );
        return None;
    }
    Some(Plan {
        mod_id,
        version,
        kind,
        manifest: toml_to_json(&toml::Value::Table(manifest)),
        repository,
    })
}

/// Prints the registry's Mod Health checks and returns the mandatory ones that fail.
pub fn show_preflight(answer: &Json) -> Vec<String> {
    let mut blocking = Vec::new();
    let checks = answer
        .get("checks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !checks.is_empty() {
        println!("Registry checks (Mod Health):");
    }
    for item in checks.iter().filter_map(Value::as_object) {
        let label = ["label", "name", "id"]
            .iter()
            .map(|k| str_of(item, k))
            .find(|s| !s.is_empty())
            .unwrap_or("check");
        let message = str_of(item, "message");
        let text = if message.is_empty() {
            label.to_owned()
        } else {
            format!("{label}: {message}")
        };
        if item.get("ok").and_then(Value::as_bool) == Some(true) {
            line("ok", &text);
        } else if item.get("mandatory").and_then(Value::as_bool).unwrap_or(true) {
            line("FAIL", &text);
            blocking.push(text);
        } else {
            line("warn", &text);
        }
    }
    for b in answer.get("blockers").and_then(Value::as_array).into_iter().flatten() {
        let text = b.as_str().map_or_else(|| b.to_string(), str::to_owned);
        line("FAIL", &text);
        blocking.push(text);
    }
    if answer.get("ok") == Some(&Value::Bool(false)) && blocking.is_empty() {
        let has_text = ["detail", "message", "error"]
            .iter()
            .any(|k| !str_of(answer, k).is_empty());
        let text = if has_text {
            error_text(200, answer)
        } else {
            "the registry did not accept the release".into()
        };
        line("FAIL", &text);
        blocking.push(text);
    }
    blocking
}

/// The machine-readable reason of a refusal: `code` / `error_code` of the body or of a failed check.
pub fn error_code(answer: &Json) -> String {
    for key in ["code", "error_code"] {
        if let Some(c) = answer.get(key).and_then(Value::as_str)
            && !c.is_empty()
        {
            return c.to_owned();
        }
    }
    for item in answer.get("checks").and_then(Value::as_array).into_iter().flatten() {
        if item.get("ok").and_then(Value::as_bool) == Some(false)
            && let Some(c) = item.get("code").and_then(Value::as_str)
            && !c.is_empty()
        {
            return c.to_owned();
        }
    }
    String::new()
}

/// A friendly explanation of a 409 by its error code; None for an unknown one.
pub fn conflict_hint(code: &str, plan_id: &str, version: &str) -> Option<String> {
    match code {
        "build_in_progress" => Some(format!(
            "the upload of {plan_id} is still being checked; wait for it to finish (it shows on its check page), then run `avenue mod publish` again"
        )),
        "version_exists" => Some(format!(
            "{plan_id} {version} is already published and frozen: bump the version in mod.toml"
        )),
        "version_not_greater" => Some(format!(
            "{version} is not greater than the latest published version of {plan_id}: bump the version in mod.toml"
        )),
        _ => None,
    }
}

/// The exit code of an answer that stops the publish, with the reason printed; None to read on.
fn refusal(registry: &str, status: u16, answer: &Json, what: &str, plan: &Plan) -> Option<i32> {
    if answer.get("two_factor_enabled") == Some(&Value::Bool(false)) {
        eprintln!(
            "Two-factor authentication (2FA / Passkey) is required to publish mods. Enable it at {registry}/account/security and retry."
        );
        return Some(2);
    }
    if status == 401 {
        eprintln!(
            "{registry} refused the token (wrong, expired or revoked). {}",
            registry::LOGIN_FIRST
        );
        return Some(2);
    }
    if matches!(status, 200..=202) {
        return None;
    }
    let code = error_code(answer);
    match conflict_hint(&code, &plan.mod_id, &plan.version) {
        Some(hint) => eprintln!("The registry refused the {what}: {hint}."),
        None => {
            eprintln!("The registry refused the {what}: {}", error_text(status, answer));
            if status == 409 && code.is_empty() && error_text(status, answer).contains("version") {
                eprintln!("Bump the version in mod.toml and publish again.");
            }
        }
    }
    show_preflight(answer);
    Some(1)
}

fn print_quality(build: &Json) {
    let q = build.get("quality").or_else(|| build.get("quality_score"));
    let q = match q {
        Some(Value::Number(n)) => serde_json::json!({"score": n}),
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let Some(score) = q.get("score").and_then(Value::as_f64) else {
        println!("Avenue Quality Score: not reported yet; the mod page shows it once the analysis is done.");
        return;
    };
    let top = q
        .get("max")
        .and_then(Value::as_f64)
        .filter(|m| *m > 0.0)
        .unwrap_or(100.0);
    println!("Avenue Quality Score: {} / {}", score as i64, top as i64);
    for item in q.get("breakdown").and_then(Value::as_array).into_iter().flatten() {
        let Some(item) = item.as_object() else { continue };
        let label = ["label", "name", "criterion"]
            .iter()
            .map(|k| str_of(item, k))
            .find(|s| !s.is_empty())
            .unwrap_or("criterion");
        let note = match str_of(item, "note") {
            "" => String::new(),
            n => format!(" ({n})"),
        };
        let points = item.get("points").map_or("0".into(), Value::to_string);
        let max = item.get("max").map_or("?".into(), Value::to_string);
        println!("  {label}: {points} / {max}{note}");
    }
    let good = q.get("good_code_quality");
    if good == Some(&Value::Bool(true)) || (good.is_none() && score as i64 == 100 && top as i64 == 100) {
        println!("Badge: Good Code Quality");
    }
}

/// The last `n` lines of a build log.
pub fn log_tail(log: &str, n: usize) -> String {
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Follows the build until it ends; prints the outcome.
pub fn wait_for_build(registry: &str, token: &str, build_id: &str, interval: Duration, plan: &Plan) -> i32 {
    let path = format!(
        "/builds/{}",
        url::form_urlencoded::byte_serialize(build_id.as_bytes()).collect::<String>()
    );
    let deadline = Instant::now() + BUILD_WAIT_LIMIT;
    let (mut last, mut misses) = (None::<String>, 0);
    let (state, build) = loop {
        match registry::request(registry, "GET", &path, Some(token), None) {
            Err(e) => {
                misses += 1;
                if misses >= BUILD_POLL_RETRIES {
                    eprintln!("{e}; the check goes on without the CLI: see its page for the outcome.");
                    return 1;
                }
            }
            Ok((status, build)) => {
                misses = 0;
                if status != 200 {
                    eprintln!("Cannot follow check {build_id}: {}", error_text(status, &build));
                    return 1;
                }
                let state = str_of(&build, "status").to_lowercase();
                if last.as_deref() != Some(&state) {
                    println!("Check {build_id}: {}", build_state(&state));
                    let _ = std::io::stdout().flush();
                    last = Some(state.clone());
                }
                if BUILD_DONE.contains(&state.as_str()) {
                    break (state, build);
                }
                if Instant::now() > deadline {
                    eprintln!(
                        "Check {build_id} is still {} after {} minutes; its page shows when it ends.",
                        if state.is_empty() { "running" } else { &state },
                        BUILD_WAIT_LIMIT.as_secs() / 60
                    );
                    return 1;
                }
            }
        }
        std::thread::sleep(interval);
    };
    let mod_url = match str_of(&build, "mod_url") {
        "" => String::new(),
        u => format!(" {u}"),
    };
    if state == "pending_review" {
        println!(
            "Checks passed; {} {} is waiting for review by the registry moderators.{mod_url}",
            plan.mod_id, plan.version
        );
        return 0;
    }
    if state != "published" {
        let why = match str_of(&build, "error") {
            "" => error_text(200, &build),
            e => e.to_owned(),
        };
        eprintln!("Check {build_id} {}: {why}", build_state(&state).to_lowercase());
        let log = str_of(&build, "log");
        if !log.trim().is_empty() {
            eprintln!("Check log (last {LOG_TAIL_LINES} lines):");
            eprintln!("{}", log_tail(log, LOG_TAIL_LINES));
        }
        if !str_of(&build, "log_url").is_empty() {
            eprintln!("Check log: {}", str_of(&build, "log_url"));
        }
        eprintln!(
            "A failed check does not take the version: fix the problem and run `avenue mod publish` again with the same version ({}).",
            plan.version
        );
        return 1;
    }
    println!("Published {} {}.{mod_url}", plan.mod_id, plan.version);
    print_quality(&build);
    0
}

/// The version of the Creator terms a preflight answer asks the account to accept (its `terms`), if any.
pub fn terms_to_accept(answer: &Json) -> Option<String> {
    let version = answer.get("terms")?.get("version")?.as_str()?.trim();
    (!version.is_empty() && version.len() <= 16).then(|| version.to_owned())
}

/// Shows the Creator terms the registry asks for and whether they are accepted: `yes` (`--yes`) accepts them,
/// a terminal asks, anything else declines.
fn accept_terms(answer: &Json, yes: bool) -> bool {
    let terms = answer.get("terms").cloned().unwrap_or(Value::Null);
    let version = terms.get("version").and_then(Value::as_str).unwrap_or("");
    let url = terms.get("url").and_then(Value::as_str).unwrap_or("");
    let rule = "=".repeat(78);
    println!("{rule}");
    println!(
        "Publishing on Avenue needs the Avenue Creator terms of {version}, once per account (and again when they change)."
    );
    if !url.is_empty() {
        println!("Read them at {url}");
    }
    println!("{rule}");
    if yes {
        println!("--yes: accepting the Avenue Creator terms of {version}.");
        return true;
    }
    if !registry::interactive() {
        eprintln!("No terminal to accept them: run `avenue mod publish` at a terminal, or pass --yes to accept them.");
        return false;
    }
    print!("Do you accept the Avenue Creator terms of {version}? [y/N]: ");
    let _ = std::io::stdout().flush();
    let mut reply = String::new();
    let _ = std::io::stdin().read_line(&mut reply);
    matches!(reply.trim().to_lowercase().as_str(), "y" | "yes")
}

fn confirm(plan: &Plan) -> bool {
    let rule = "=".repeat(78);
    println!("{rule}");
    println!(
        "Publishing {} {v} is permanent and cannot be undone. You can deprecate or inactivate it later, but version {v} can never be overwritten or deleted.",
        plan.mod_id,
        v = plan.version
    );
    println!("{rule}");
    print!("Do you want to publish {} {}? [y/N]: ", plan.mod_id, plan.version);
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

pub struct Options<'a> {
    pub registry: Option<&'a str>,
    pub repo: Option<&'a str>,
    pub dry_run: bool,
    pub yes: bool,
    pub wait: Option<bool>,
    /// `--owner`: `personal` or a team slug, already checked by [`parse_owner`]. None: asked at a terminal
    /// when the account has teams, else left to the registry.
    pub owner: Option<&'a str>,
}

pub fn cmd_publish(root: &Path, opts: &Options) -> i32 {
    let registry = match registry::registry_url(opts.registry) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let Some(plan) = publish_gate(root, opts.repo, opts.dry_run) else {
        return 1;
    };
    // A WASM mod is compiled here, on the publisher's machine: the registry publishes this module and builds
    // nothing. It is built before the source is packed, so the archive carries the mod.toml [wasm] sha256 it updates.
    let module = if plan.kind == "wasm" {
        println!(
            "Compiling {} {} (cargo build --release --target wasm32-unknown-unknown --locked)...",
            plan.mod_id, plan.version
        );
        let Some(path) = crate::project::build_wasm(root, true, true, false) else {
            eprintln!(
                "{} {} did not compile: nothing was published.",
                plan.mod_id, plan.version
            );
            return 1;
        };
        match std::fs::read(&path) {
            Ok(code) => {
                println!("  ok    {} ({} bytes)", path.display(), code.len());
                Some(code)
            }
            Err(e) => {
                eprintln!("Cannot read {}: {e}", path.display());
                return 1;
            }
        }
    } else {
        None
    };
    let archive = match pack_source(root) {
        Ok((a, _, _)) => a,
        Err(e) => {
            eprintln!("Cannot pack the source: {e}");
            return 1;
        }
    };
    let Some((token, _)) = registry::api_token(&registry) else {
        eprintln!("Not logged in to {registry}. {}", registry::LOGIN_FIRST);
        return 2;
    };
    let owner = match opts.owner {
        Some(o) => Some(o.to_owned()),
        None if !opts.yes && registry::interactive() => match choose_owner(&registry, &token) {
            Ok(o) => o,
            Err(code) => return code,
        },
        None => None,
    };
    if let Some(o) = &owner {
        println!(
            "Owner if {} is new: {} (an existing mod keeps its owner).",
            plan.mod_id,
            owner_label(o)
        );
    }
    println!(
        "Asking {registry} whether {} {} can be published...",
        plan.mod_id, plan.version
    );
    let mut body = plan.payload(owner.as_deref());
    let (mut status, mut answer) = match registry::request(&registry, "POST", "/preflight", Some(&token), Some(&body)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if let Some(code) = refusal(&registry, status, &answer, "preflight", &plan) {
        return code;
    }
    // The first publish of an account: the registry asks for its Creator terms; accept them here and ask again.
    if let Some(version) = terms_to_accept(&answer) {
        if !accept_terms(&answer, opts.yes) {
            eprintln!("The Avenue Creator terms were not accepted: nothing was published.");
            return 1;
        }
        body["accept_terms"] = Value::String(version);
        (status, answer) = match registry::request(&registry, "POST", "/preflight", Some(&token), Some(&body)) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        if let Some(code) = refusal(&registry, status, &answer, "preflight", &plan) {
            return code;
        }
        if terms_to_accept(&answer).is_none() {
            println!("Avenue Creator terms accepted.");
        }
    }
    let blocking = show_preflight(&answer);
    if !blocking.is_empty() {
        eprintln!(
            "{} {} cannot be published until the registry's mandatory checks pass ({} failed). Nothing was published.",
            plan.mod_id,
            plan.version,
            blocking.len()
        );
        if let Some(hint) = conflict_hint(&error_code(&answer), &plan.mod_id, &plan.version) {
            eprintln!("{hint}.");
        }
        return 1;
    }
    if opts.dry_run {
        println!(
            "Dry run passed. Ready to publish {} {} ({} bytes of source).",
            plan.mod_id,
            plan.version,
            archive.len()
        );
        return 0;
    }
    if !opts.yes && !confirm(&plan) {
        println!("Aborted: nothing was published.");
        return 1;
    }
    let manifest = serde_json::to_string(&plan.manifest).unwrap_or_default();
    let mut fields = vec![
        ("mod_id", plan.mod_id.clone()),
        ("version", plan.version.clone()),
        ("kind", plan.kind.clone()),
        ("manifest", manifest),
    ];
    if !plan.repository.is_empty() {
        fields.push(("repository", plan.repository.clone()));
    }
    if let Some(o) = owner {
        fields.push(("owner", o));
    }
    let mut files = vec![("archive", format!("{}-{}.tar.gz", plan.mod_id, plan.version), archive)];
    if let Some(code) = module {
        files.push(("wasm", format!("{}.wasm", plan.mod_id), code));
    }
    let (status, published) = match registry::upload(&registry, "/publish", &token, &fields, &files) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    if let Some(code) = refusal(&registry, status, &published, "publish", &plan) {
        return code;
    }
    let build_id = match published.get("build_id") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => {
            if !str_of(&published, "mod_url").is_empty() {
                // A content mod is published at once, without a build.
                println!(
                    "Published {} {}: {}",
                    plan.mod_id,
                    plan.version,
                    str_of(&published, "mod_url")
                );
                return 0;
            }
            eprintln!(
                "The registry did not accept the upload: {}",
                error_text(status, &published)
            );
            return 1;
        }
    };
    let build_url = match str_of(&published, "build_url") {
        "" => format!("{registry}/builds/{build_id}"),
        u => u.to_owned(),
    };
    println!("Uploaded {} {}; checking it: {build_url}", plan.mod_id, plan.version);
    if !str_of(&published, "mod_url").is_empty() {
        println!("Mod page: {}", str_of(&published, "mod_url"));
    }
    if !opts.wait.unwrap_or_else(registry::interactive) {
        println!("Not waiting for the checks: follow them at {build_url}");
        return 0;
    }
    let interval = published
        .get("poll_interval")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(2.0);
    wait_for_build(&registry, &token, &build_id, Duration::from_secs_f64(interval), &plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn source_archive_contents_and_exclusions() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        for (p, t) in [
            ("mod.toml", "id = \"x\""),
            ("Cargo.toml", "[package]"),
            ("Cargo.lock", ""),
            ("README.md", "hi"),
            ("README.pt-BR.md", "oi"),
            ("LICENSE-MIT", "MIT License"),
            ("notes.txt", "not shipped"),
            ("src/lib.rs", "//"),
            ("src/.DS_Store", "junk"),
            ("src/target/x.rs", "skip"),
            ("src/node_modules/m.js", "skip"),
            ("target/release/x.wasm", "skip"),
            (".git/config", "token"),
            ("assets/a.dat", "a"),
            ("locales/de.toml", ""),
        ] {
            fs::create_dir_all(r.join(p).parent().unwrap()).unwrap();
            fs::write(r.join(p), t).unwrap();
        }
        let (archive, names, skipped) = pack_source(r).unwrap();
        assert_eq!(
            names,
            [
                "Cargo.lock",
                "Cargo.toml",
                "LICENSE-MIT",
                "README.md",
                "README.pt-BR.md",
                "assets/a.dat",
                "locales/de.toml",
                "mod.toml",
                "src/lib.rs"
            ]
        );
        assert!(skipped.is_empty());
        // Deterministic: the same tree gives the same bytes.
        assert_eq!(pack_source(r).unwrap().0, archive);
        // And it unpacks to the same names, mode 0644, mtime 0.
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
        let mut seen = Vec::new();
        for e in tar.entries().unwrap() {
            let e = e.unwrap();
            assert_eq!(e.header().mode().unwrap(), 0o644);
            assert_eq!(e.header().mtime().unwrap(), 0);
            seen.push(e.path().unwrap().to_string_lossy().into_owned());
        }
        assert_eq!(seen, names);
    }

    #[cfg(unix)]
    #[test]
    fn links_leaving_the_folder_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "s").unwrap();
        fs::create_dir(d.path().join("src")).unwrap();
        fs::write(d.path().join("src/lib.rs"), "").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), d.path().join("src/secret")).unwrap();
        let (_, names, skipped) = pack_source(d.path()).unwrap();
        assert_eq!(names, ["src/lib.rs"]);
        assert_eq!(skipped, ["src/secret"]);
    }

    #[test]
    fn licenses_are_read_from_text() {
        assert_eq!(
            license_of_text("// SPDX-License-Identifier: MIT OR Apache-2.0\n"),
            "MIT OR Apache-2.0"
        );
        assert_eq!(
            license_of_text("MIT License\n\nPermission is hereby granted, free of charge"),
            "MIT"
        );
        assert_eq!(
            license_of_text("GNU LESSER GENERAL PUBLIC LICENSE Version 3 ... GNU GENERAL PUBLIC LICENSE"),
            "LGPL-3.0-only"
        );
        assert_eq!(license_of_text("all rights reserved"), "");
    }

    /// Behaviour: the GPL-3.0 text, which names the AGPL and the LGPL too, reads as the GPL; the LGPL and the AGPL
    /// read as themselves. Why: every GPL-3.0 LICENSE was shown as LGPL-3.0-only.
    #[test]
    fn gnu_licenses_are_the_one_named_first() {
        let gpl = "GNU GENERAL PUBLIC LICENSE Version 3, 29 June 2007 ... 13. Use with the GNU Affero General Public \
                   License. ... use the GNU Lesser General Public License instead of this License.";
        assert_eq!(license_of_text(gpl), "GPL-3.0-only");
        assert_eq!(
            license_of_text("GNU AFFERO GENERAL PUBLIC LICENSE Version 3 ... Use with the GNU General Public License."),
            "AGPL-3.0-only"
        );
        assert_eq!(license_of_text("GNU GENERAL PUBLIC LICENSE Version 2, June 1991"), "");
    }

    #[test]
    fn readme_locale_detection() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("README.pt_br.md"), "").unwrap();
        fs::create_dir(d.path().join("readme")).unwrap();
        fs::write(d.path().join("readme/de.md"), "").unwrap();
        fs::write(d.path().join("readme/xx.md"), "").unwrap();
        assert_eq!(readme_locales(d.path()), ["pt-BR", "de"]);
    }

    #[test]
    fn conflict_codes_have_clear_messages() {
        let hint = |c| conflict_hint(c, "orbit", "1.0.0").unwrap();
        assert!(hint("build_in_progress").contains("still being checked; wait for it"));
        assert!(hint("version_exists").contains("bump the version in mod.toml"));
        assert!(hint("version_not_greater").contains("bump the version in mod.toml"));
        assert!(conflict_hint("other", "a", "b").is_none());
        let body = registry::json_body(br#"{"error": "x", "code": "build_in_progress"}"#);
        assert_eq!(error_code(&body), "build_in_progress");
        let body = registry::json_body(
            br#"{"checks": [{"id": "a", "ok": true, "code": "nope"}, {"id": "v", "ok": false, "code": "version_exists"}]}"#,
        );
        assert_eq!(error_code(&body), "version_exists");
    }

    #[test]
    fn terms_version_of_a_preflight() {
        let body: Json =
            serde_json::from_str(r#"{"terms": {"version": "2026-12-09", "url": "https://x/terms"}}"#).unwrap();
        assert_eq!(terms_to_accept(&body).as_deref(), Some("2026-12-09"));
        for none in [
            r#"{}"#,
            r#"{"terms": null}"#,
            r#"{"terms": {"version": ""}}"#,
            r#"{"terms": {"version": 3}}"#,
        ] {
            assert_eq!(terms_to_accept(&serde_json::from_str(none).unwrap()), None, "{none}");
        }
    }

    #[test]
    fn preflight_blockers() {
        let body = registry::json_body(
            br#"{"ok": false, "checks": [{"label": "a", "ok": true}, {"label": "b", "ok": false, "mandatory": false}, {"label": "c", "ok": false, "message": "m"}], "blockers": ["z"]}"#,
        );
        assert_eq!(show_preflight(&body), ["c: m", "z"]);
        let body = registry::json_body(br#"{"ok": false}"#);
        assert_eq!(show_preflight(&body), ["the registry did not accept the release"]);
    }

    #[test]
    fn owner_values() {
        assert_eq!(parse_owner(" Personal ").unwrap(), "personal");
        assert_eq!(parse_owner("orbit-team").unwrap(), "orbit-team");
        for bad in ["", "-x", "a b", "a/b", "../x"] {
            assert!(parse_owner(bad).is_err(), "{bad}");
        }
        let plan = Plan {
            mod_id: "orbit".into(),
            version: "1.0.0".into(),
            kind: "content".into(),
            manifest: Value::Null,
            repository: String::new(),
        };
        assert!(plan.payload(None).get("owner").is_none());
        assert_eq!(plan.payload(Some("orbit-team"))["owner"], "orbit-team");
    }

    #[test]
    fn owner_chooser_answers() {
        let teams = vec![
            ("orbit-team".to_owned(), "Orbit".to_owned()),
            ("moon".to_owned(), "Moon".to_owned()),
        ];
        assert_eq!(owner_choice("\n", &teams), Ok(None));
        assert_eq!(owner_choice("1", &teams), Ok(Some("personal".into())));
        assert_eq!(owner_choice("2", &teams), Ok(Some("orbit-team".into())));
        assert_eq!(owner_choice(" 3 ", &teams), Ok(Some("moon".into())));
        assert_eq!(owner_choice("PERSONAL", &teams), Ok(Some("personal".into())));
        assert_eq!(owner_choice("Moon", &teams), Ok(Some("moon".into())));
        assert_eq!(owner_choice("0", &teams), Err(()));
        assert_eq!(owner_choice("4", &teams), Err(()));
        assert_eq!(owner_choice("other-team", &teams), Err(()));
    }

    #[test]
    fn log_tail_keeps_the_end() {
        let log = (1..=50).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
        let tail = log_tail(&log, 3);
        assert_eq!(tail, "48\n49\n50");
        assert_eq!(log_tail("a", 30), "a");
    }
}
