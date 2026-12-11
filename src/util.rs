//! Shared names, rules and small helpers.

use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use toml::Value;

pub const MANIFEST_FILE: &str = "mod.toml";
pub const WASM_FILE: &str = "mod.wasm";
pub const PACKAGE_EXTENSION: &str = "citymod";
pub const MODS_ENV: &str = "AVENUE_MODS";
pub const SETTINGS_ENV: &str = "AVENUE_MODS_SETTINGS";
pub const APP_FOLDER: &str = "sc4port";
pub const TARGET: &str = "wasm32-unknown-unknown";
pub const LOCALES_FOLDER: &str = "locales";
pub const TESTS_FOLDER: &str = "tests";
/// `mod_api::API`: the one API line the game serves.
pub const SERVED_API: (u32, u32) = (1, 1);
pub const SERVED_API_TEXT: &str = "1.1";
/// The version requirement of `avenue-mod-api` on crates.io that serves the API line above.
pub const MOD_API_VERSION: &str = "0.0.1";
pub const OSI_LICENSES: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "MPL-2.0",
    "ISC",
    "Unlicense",
    "Zlib",
];

static ID_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_.-]{0,63}$").unwrap());
static DEVICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(com|lpt)[1-9]$").unwrap());
pub static SEMVER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?(\+[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$",
    )
    .unwrap()
});

/// Whether Windows would treat the id (with or without an extension) as a device, not a file.
pub fn is_windows_device(mod_id: &str) -> bool {
    let stem = mod_id.split('.').next().unwrap_or("");
    matches!(stem, "con" | "prn" | "aux" | "nul") || DEVICE.is_match(stem)
}

/// The rule of a mod id: 1..=64 of `[a-z0-9_.-]` starting with a letter or digit, not reserved, no trailing '.',
/// not a Windows device name.
pub fn valid_id(mod_id: &str) -> bool {
    ID_RULE.is_match(mod_id)
        && !matches!(mod_id, "choices" | "avenue.compat")
        && !mod_id.ends_with('.')
        && !is_windows_device(mod_id)
}

/// The mod id a name scaffolds to: lowercase, other characters to '-'.
pub fn mod_id_of(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let mut out = String::new();
    for c in lower.chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-') {
            c
        } else {
            '-'
        };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '.');
    trimmed.chars().take(64).collect()
}

pub fn crate_name_of(mod_id: &str) -> String {
    mod_id
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A CSS identifier made from a mod id: '.' to '-', and `m-` in front of one that does not start with a letter.
pub fn css_ident_of(mod_id: &str) -> String {
    let ident: String = mod_id
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if ident.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        ident
    } else {
        format!("m-{ident}")
    }
}

/// The SPDX form of a known license (`mit` -> `MIT`, `GPL-3.0` -> `GPL-3.0-only`), else the text as given.
pub fn normalize_license(value: &str) -> String {
    let value = value.trim();
    let lower = value.to_lowercase();
    if let Some(known) = OSI_LICENSES.iter().find(|l| l.to_lowercase() == lower) {
        return (*known).to_owned();
    }
    match lower.as_str() {
        "gpl-3.0" => "GPL-3.0-only".into(),
        "lgpl-3.0" => "LGPL-3.0-only".into(),
        _ => value.to_owned(),
    }
}

/// The registry's rule for a source repository: `https://`, a public named host, a path, no credentials.
pub fn is_public_repo_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > 500
        || url
            .chars()
            .any(|c| c.is_whitespace() || "<>\"'`\\{}|^".contains(c) || c.is_control())
    {
        return false;
    }
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(url::Host::Domain(host)) = parsed.host() else {
        return false;
    };
    let host = host.trim_end_matches('.');
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |l: &&str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    if labels.len() < 2 || !labels.iter().all(label_ok) {
        return false;
    }
    let tld = labels[labels.len() - 1];
    let tld_ok = (tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_lowercase())) || tld.starts_with("xn--");
    const PRIVATE: &[&str] = &[
        "localhost",
        "local",
        "localdomain",
        "internal",
        "intranet",
        "lan",
        "home",
        "corp",
        "private",
        "test",
        "invalid",
        "example",
        "arpa",
        "onion",
    ];
    if !tld_ok || PRIVATE.contains(&tld) {
        return false;
    }
    !parsed.path().trim_matches('/').is_empty()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_sha256(path: &Path) -> std::io::Result<String> {
    Ok(sha256_hex(&std::fs::read(path)?))
}

/// A string value of `key` in `table` ("" = the top level) of a TOML file, read line by line so it works on a file
/// that does not parse. `""` when absent.
pub fn toml_key(path: &Path, key: &str, table: &str) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    toml_key_text(&text, key, table)
}

pub fn toml_key_text(text: &str, key: &str, table: &str) -> String {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[\[?\s*([^\]]+?)\s*\]\]?\s*(#.*)?$").unwrap());
    let value = Regex::new(&format!(r#"^{}\s*=\s*(?:"(.*?)"|'(.*?)')"#, regex::escape(key))).unwrap();
    let mut current = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(h) = HEADER.captures(line) {
            current = h[1].to_owned();
            continue;
        }
        if current != table {
            continue;
        }
        if let Some(m) = value.captures(line) {
            return m.get(1).or_else(|| m.get(2)).map_or("", |m| m.as_str()).to_owned();
        }
    }
    String::new()
}

pub fn load_toml(text: &str) -> Result<toml::Table, String> {
    text.parse::<toml::Table>().map_err(|e| e.message().to_owned())
}

pub fn read_manifest_table(root: &Path) -> Option<toml::Table> {
    load_toml(&std::fs::read_to_string(root.join(MANIFEST_FILE)).ok()?).ok()
}

/// A Python-style `repr` of a TOML value for messages (`'text'`, `None` when absent).
pub fn repr(value: Option<&Value>) -> String {
    match value {
        None => "None".into(),
        Some(Value::String(s)) => repr_str(s),
        Some(Value::Boolean(b)) => if *b { "True" } else { "False" }.into(),
        Some(v) => v.to_string(),
    }
}

pub fn repr_str(s: &str) -> String {
    if s.contains('\'') && !s.contains('"') {
        format!("\"{s}\"")
    } else {
        format!("'{}'", s.replace('\'', "\\'"))
    }
}

/// The mod folder: `start` or its nearest parent holding a mod.toml.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|f| f.join(MANIFEST_FILE).is_file())
        .map(Path::to_path_buf)
}

pub fn absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        std::env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    })
}

/// The game's per-OS data folder.
pub fn user_data_dir() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_default();
    let base = if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"))
    };
    base.join(APP_FOLDER)
}

/// The mods folder the game reads: `$AVENUE_MODS`, else the per-OS data folder.
pub fn live_mods_dir() -> PathBuf {
    match std::env::var_os(MODS_ENV) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => user_data_dir().join("Mods"),
    }
}

/// UTC `YYYY-MM-DDTHH:MM:SSZ` of now.
pub fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn current_year() -> i64 {
    utc_now()[..4].parse().unwrap_or(2026)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// `text` without control characters, cut to `limit` characters.
pub fn printable(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Every file under `base`, recursively, sorted (links are reported as files when `follow` is false).
pub fn walk(base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    out.sort();
    out
}

/// `path` relative to `root` with '/' separators.
pub fn rel_posix(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_rule_matches_the_game() {
        for good in ["a", "my-mod", "x.y_z", "0abc", "con1", "community_fixes"] {
            assert!(valid_id(good), "{good}");
        }
        for bad in [
            "",
            "-a",
            ".a",
            "A",
            "a b",
            "choices",
            "avenue.compat",
            "trail.",
            "con",
            "nul.txt",
            "com1",
            "lpt9.x",
            &"a".repeat(65),
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert!(valid_id(&"a".repeat(64)));
        assert!(!is_windows_device("com0"));
    }

    #[test]
    fn names_scaffold_to_ids() {
        assert_eq!(mod_id_of("  My Cool Mod!! "), "my-cool-mod");
        assert_eq!(mod_id_of("..x.."), "x");
        assert_eq!(crate_name_of("a.b-c"), "a_b_c");
        assert_eq!(css_ident_of("9lives.x"), "m-9lives-x");
        assert_eq!(css_ident_of("orbit"), "orbit");
    }

    #[test]
    fn licenses_normalize() {
        assert_eq!(normalize_license("mit"), "MIT");
        assert_eq!(normalize_license("GPL-3.0"), "GPL-3.0-only");
        assert_eq!(normalize_license("Proprietary"), "Proprietary");
    }

    #[test]
    fn public_repository_rule() {
        assert!(is_public_repo_url("https://github.com/you/mod"));
        for bad in [
            "http://github.com/you/mod",
            "https://github.com",
            "https://github.com/",
            "https://user:pw@github.com/a/b",
            "https://10.0.0.1/a/b",
            "https://localhost/a/b",
            "https://box.local/a/b",
            "https://host/a",
            "https://github.com/a b",
        ] {
            assert!(!is_public_repo_url(bad), "{bad}");
        }
    }

    #[test]
    fn toml_key_reads_tables() {
        let text = "id = \"x\"\n[package]\nname = 'crate'\n[other]\nid = \"y\"\n";
        assert_eq!(toml_key_text(text, "id", ""), "x");
        assert_eq!(toml_key_text(text, "name", "package"), "crate");
        assert_eq!(toml_key_text(text, "id", "other"), "y");
        assert_eq!(toml_key_text(text, "missing", ""), "");
    }

    #[test]
    fn dates_format() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19723), (2024, 1, 1));
        assert_eq!(utc_now().len(), 20);
    }
}
