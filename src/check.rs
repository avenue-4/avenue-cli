//! `mod check`: mod.toml validated the way the game's manifest parser reads it, plus the files it declares.

use crate::util::*;
use regex::Regex;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;
use toml::{Table, Value};

pub const MANIFEST_LIMIT: u64 = 64 << 10;
pub const CAPABILITIES: &[&str] = &[
    "funds",
    "traffic",
    "render-hints",
    "persistence",
    "camera",
    "shaders",
    "sim-read",
    "sim-write",
    "terrain",
    "lots",
    "networks",
    "disasters",
    "audio",
    "ui",
    "input",
    "cheats",
    "world-write",
    "resources",
    "export",
    "rules",
    "world-edit-bulk",
];
pub const KINDS: &[&str] = &["content", "wasm"];
const SHADER_SLOTS: &[&str] = &["lighting", "fog", "water", "sky", "shadow", "post"];
const SETTING_KINDS: &[&str] = &["bool", "int", "float", "string", "choice"];
const REASON_MAX: usize = 280;
const MANIFEST_KEYS: &[&str] = &[
    "id",
    "name",
    "version",
    "authors",
    "description",
    "repository",
    "license",
    "api",
    "kind",
    "dependencies",
    "conflicts",
    "load",
    "wasm",
    "native",
    "capabilities",
    "settings",
    "shader",
    "ui",
    "compatibility",
    "mixin",
    "scopes",
    "resources",
    "network_policy",
    "runtime",
    "decide",
    "jobs",
];
const OPEN_SOURCE_KEYS: &[&str] = &["source", "homepage", "metadata"];
const SETTING_KEYS: &[&str] = &[
    "kind",
    "default",
    "min",
    "max",
    "options",
    "max_len",
    "label",
    "description",
    "group",
    "requires_restart",
    "order",
];
const SETTING_KEY_MAX: usize = 128;
const MAX_TEXT_LEN: i64 = 4096;
const SCOPES: &[&str] = &["city", "region"];
const NETWORK_NAMES: &[&str] = &[
    "road",
    "rail",
    "highway",
    "street",
    "pipe",
    "power-line",
    "avenue",
    "subway",
    "light-rail",
    "monorail",
    "one-way-road",
    "dirt-road",
    "ground-highway",
];
const NETWORK_POLICY_FLAGS: &[&str] = &["diagonal_streets", "parallel_bridges", "flex_pieces"];
const NETWORK_POLICY_LISTS: &[&str] = &["autoconnect", "tunnels", "region_map_networks", "lot_road_access"];
pub const BUILTIN_THEMES: &[&str] = &["core", "modern-l", "default", "console"];
const THEME_FILES: &[&str] = &["theme.toml", "tokens.css", "tokens.scss", "theme.css", "theme.scss"];
const LOCALE_LABEL_MAX: usize = 128;
const LOCALE_DESCRIPTION_MAX: usize = 512;

pub const NATIVE_REFUSAL: &str = "kind \"native\" is no longer supported: every game mod is a sandboxed WASM mod now. \
Set kind = \"wasm\", replace [native] with [wasm] and build with `avenue mod build`";

static SETTING_KEY_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9_][a-z0-9_.-]*$").unwrap());
static SHA256_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").unwrap());
static LOCALE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z]{2,3}(-[A-Za-z0-9]{1,8})*$").unwrap());
static STRING_KEY_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,64}$").unwrap());

/// `<major>.<minor>`, each part ASCII digits that fit a u16.
pub fn api_line(text: Option<&Value>) -> Option<(u32, u32)> {
    let s = text?.as_str()?;
    let (a, b) = s.split_once('.')?;
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit());
    if !digits(a) || !digits(b) {
        return None;
    }
    let (major, minor) = (a.parse::<u64>().ok()?, b.parse::<u64>().ok()?);
    (major <= 0xFFFF && minor <= 0xFFFF).then_some((major as u32, minor as u32))
}

/// Why a package path could leave the package, or None.
pub fn unsafe_path(file: &str) -> Option<&'static str> {
    if file.is_empty() {
        return Some("the path is empty");
    }
    if file.contains('\\') {
        return Some("the path uses '\\\\'; use '/'");
    }
    if file.contains(':') {
        return Some("the path has ':' (a drive or a stream name)");
    }
    if file.starts_with('/') {
        return Some("the path is absolute");
    }
    let parts: Vec<&str> = file.split('/').collect();
    if parts.contains(&"..") {
        return Some("the path has '..' and could leave the package");
    }
    if parts.iter().any(|p| p.is_empty() || *p == ".") {
        return Some("the path has an empty or '.' part");
    }
    None
}

fn unknown_keys(table: &Table, allowed: &[&str]) -> Vec<String> {
    let set: BTreeSet<&String> = table.keys().filter(|k| !allowed.contains(&k.as_str())).collect();
    set.into_iter().cloned().collect()
}

fn is_int(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Integer(_)))
}

fn as_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Integer(i)) => Some(*i as f64),
        Some(Value::Float(f)) => Some(*f),
        _ => None,
    }
}

fn num_text(v: &Value) -> String {
    match v {
        Value::Float(f) => {
            if f.fract() == 0.0 && f.is_finite() {
                format!("{f:.1}")
            } else {
                f.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn check_setting(key: &str, raw: &Value, errors: &mut Vec<String>) {
    let w = format!("[settings.{key}]");
    let Some(raw) = raw.as_table() else {
        errors.push(format!("{w}: must be a table"));
        return;
    };
    if !SETTING_KEY_RULE.is_match(key) || key.len() > SETTING_KEY_MAX {
        errors.push(format!(
            "{w}: the key must be 1 to {SETTING_KEY_MAX} of lowercase letters, digits, '_', '.' and '-', not starting with '.' or '-'"
        ));
    }
    for u in unknown_keys(raw, SETTING_KEYS) {
        errors.push(format!("{w}: unknown field {}", repr_str(&u)));
    }
    let kind = raw.get("kind").and_then(Value::as_str).unwrap_or("");
    if !SETTING_KINDS.contains(&kind) {
        errors.push(format!("{w}: kind must be one of {}", SETTING_KINDS.join(", ")));
        return;
    }
    let Some(default) = raw.get("default") else {
        errors.push(format!("{w}: missing default"));
        return;
    };
    let d_int = matches!(default, Value::Integer(_));
    let d_num = d_int || matches!(default, Value::Float(_));
    if kind != "int" && kind != "float" && (raw.contains_key("min") || raw.contains_key("max")) {
        errors.push(format!("{w}: min and max are for int and float settings"));
    }
    if kind != "choice" && raw.contains_key("options") {
        errors.push(format!("{w}: options are for choice settings"));
    }
    if let Some(max_len) = raw.get("max_len") {
        if kind != "string" {
            errors.push(format!("{w}: max_len is for string settings"));
        } else if !matches!(max_len, Value::Integer(n) if (1..=MAX_TEXT_LEN).contains(n)) {
            errors.push(format!("{w}: max_len must be 1 to {MAX_TEXT_LEN}"));
        } else if let (Value::String(s), Value::Integer(n)) = (default, max_len)
            && s.chars().count() as i64 > *n
        {
            errors.push(format!("{w}: the default is longer than max_len"));
        }
    }
    match kind {
        "bool" if !default.is_bool() => errors.push(format!("{w}: default must be a boolean")),
        "string" if !default.is_str() => errors.push(format!("{w}: default must be a string")),
        "int" | "float" => {
            let ok = if kind == "int" { d_int } else { d_num };
            let what = if kind == "int" { "an integer" } else { "a number" };
            if !ok {
                errors.push(format!("{w}: default must be {what}"));
            }
            for bound in ["min", "max"] {
                if let Some(v) = raw.get(bound) {
                    let good = if kind == "int" {
                        is_int(Some(v))
                    } else {
                        as_num(Some(v)).is_some()
                    };
                    if !good {
                        errors.push(format!("{w}: {bound} must be {what}"));
                    }
                }
            }
            let (lo, hi, d) = (as_num(raw.get("min")), as_num(raw.get("max")), as_num(Some(default)));
            if ok && let Some(d) = d {
                let dt = num_text(default);
                match (lo, hi) {
                    (Some(lo), Some(hi)) => {
                        if lo > hi {
                            errors.push(format!("{w}: min is above max"));
                        } else if !(lo <= d && d <= hi) {
                            errors.push(format!(
                                "{w}: default {dt} is outside {}..{}",
                                num_text(&raw["min"]),
                                num_text(&raw["max"])
                            ));
                        }
                    }
                    (Some(lo), None) if d < lo => {
                        errors.push(format!("{w}: default {dt} is below min {}", num_text(&raw["min"])))
                    }
                    (None, Some(hi)) if d > hi => {
                        errors.push(format!("{w}: default {dt} is above max {}", num_text(&raw["max"])))
                    }
                    _ => {}
                }
            }
        }
        "choice" => {
            let options = raw.get("options").and_then(Value::as_array);
            match options {
                Some(o) if !o.is_empty() && o.iter().all(Value::is_str) => match default {
                    Value::String(s) => {
                        if !o.iter().any(|x| x.as_str() == Some(s)) {
                            errors.push(format!("{w}: the default {} is not one of the options", repr_str(s)));
                        }
                    }
                    Value::Integer(i) => {
                        if !(0..o.len() as i64).contains(i) {
                            errors.push(format!("{w}: the default index {i} is outside the options"));
                        }
                    }
                    _ => errors.push(format!("{w}: default must be an option or its index")),
                },
                _ => errors.push(format!("{w}: options must be a non-empty list of strings")),
            }
        }
        _ => {}
    }
}

fn hidden_char(text: &str) -> Option<String> {
    text.chars().find_map(|c| {
        let n = c as u32;
        let hidden = c.is_control()
            || matches!(n, 0x061C | 0x180E | 0xFEFF)
            || (0x200B..=0x200F).contains(&n)
            || (0x2028..=0x202E).contains(&n)
            || (0x2060..=0x206F).contains(&n)
            || (0xFFF9..=0xFFFB).contains(&n)
            || (0xE0000..=0xE007F).contains(&n);
        hidden.then(|| format!("U+{n:04X}"))
    })
}

fn check_locale_text(w: &str, value: &Value, limit: usize, errors: &mut Vec<String>) {
    let Some(s) = value.as_str() else {
        errors.push(format!("{w} must be a string"));
        return;
    };
    let n = s.chars().count();
    if s.is_empty() {
        errors.push(format!("{w} is empty"));
    } else if n > limit {
        errors.push(format!("{w} has {n} characters, over the {limit} allowed"));
    } else if let Some(h) = hidden_char(s) {
        errors.push(format!("{w} holds the hidden or control character {h}"));
    }
}

/// The problems of `<mod_dir>/locales/*.toml`.
pub fn validate_locales(mod_dir: &Path, manifest: &Table) -> Vec<String> {
    let mut errors = Vec::new();
    let folder = mod_dir.join(LOCALES_FOLDER);
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return errors;
    };
    let empty = Table::new();
    let settings = manifest.get("settings").and_then(Value::as_table).unwrap_or(&empty);
    let mut files: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml") && p.is_file())
        .collect();
    files.sort();
    for path in files {
        let tag = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = format!(
            "{LOCALES_FOLDER}/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        if !LOCALE_TAG.is_match(&tag) || tag.len() > 16 {
            errors.push(format!(
                "{name}: {} is not a locale tag (like `pt-BR` or `de`)",
                repr_str(&tag)
            ));
            continue;
        }
        if path.metadata().map_or(0, |m| m.len()) > MANIFEST_LIMIT {
            errors.push(format!("{name}: the file is over {MANIFEST_LIMIT} bytes"));
            continue;
        }
        let Ok(text) = std::fs::read(&path).map(String::from_utf8) else {
            continue;
        };
        let Ok(text) = text else {
            errors.push(format!("{name}: not UTF-8"));
            continue;
        };
        let raw = match load_toml(&text) {
            Ok(t) => t,
            Err(e) => {
                errors.push(format!("{name}: invalid TOML: {e}"));
                continue;
            }
        };
        for u in unknown_keys(&raw, &["mod", "settings", "groups", "strings"]) {
            errors.push(format!("{name}: unknown field {}", repr_str(&u)));
        }
        match raw.get("mod") {
            None => {}
            Some(Value::Table(t)) => {
                for u in unknown_keys(t, &["name", "summary"]) {
                    errors.push(format!("{name}: [mod]: unknown field {}", repr_str(&u)));
                }
                if let Some(v) = t.get("name") {
                    check_locale_text(&format!("{name}: [mod] name"), v, LOCALE_LABEL_MAX, &mut errors);
                }
                if let Some(v) = t.get("summary") {
                    check_locale_text(
                        &format!("{name}: [mod] summary"),
                        v,
                        LOCALE_DESCRIPTION_MAX,
                        &mut errors,
                    );
                }
            }
            Some(_) => errors.push(format!("{name}: [mod] must be a table")),
        }
        match raw.get("groups") {
            None => {}
            Some(Value::Table(groups)) => {
                for (key, entry) in groups {
                    let w = format!("{name}: [groups.{key}]");
                    let Some(entry) = entry.as_table() else {
                        errors.push(format!("{w} must be a table"));
                        continue;
                    };
                    for u in unknown_keys(entry, &["label"]) {
                        errors.push(format!("{w}: unknown field {}", repr_str(&u)));
                    }
                    if let Some(v) = entry.get("label") {
                        check_locale_text(&format!("{w} label"), v, LOCALE_LABEL_MAX, &mut errors);
                    }
                }
            }
            Some(_) => errors.push(format!("{name}: groups must hold [groups.<key>] tables")),
        }
        match raw.get("strings") {
            None => {}
            Some(Value::Table(strings)) => {
                for (key, text) in strings {
                    if !STRING_KEY_RULE.is_match(key) {
                        errors.push(format!(
                            "{name}: [strings] key {} is not 1 to 64 letters, digits, '.', '_' or '-'",
                            repr_str(key)
                        ));
                    }
                    check_locale_text(
                        &format!("{name}: [strings] {key}"),
                        text,
                        LOCALE_DESCRIPTION_MAX,
                        &mut errors,
                    );
                }
            }
            Some(_) => errors.push(format!("{name}: [strings] must be a table")),
        }
        let translated = match raw.get("settings") {
            None => continue,
            Some(Value::Table(t)) => t,
            Some(_) => {
                errors.push(format!("{name}: settings must hold [settings.<key>] tables"));
                continue;
            }
        };
        for (key, entry) in translated {
            let w = format!("{name}: [settings.{key}]");
            let Some(declared) = settings.get(key) else {
                errors.push(format!("{w} is not a setting that mod.toml declares"));
                continue;
            };
            let Some(entry) = entry.as_table() else {
                errors.push(format!("{w} must be a table"));
                continue;
            };
            for u in unknown_keys(entry, &["label", "description", "choices"]) {
                errors.push(format!("{w}: unknown field {}", repr_str(&u)));
            }
            if let Some(v) = entry.get("label") {
                check_locale_text(&format!("{w} label"), v, LOCALE_LABEL_MAX, &mut errors);
            }
            if let Some(v) = entry.get("description") {
                check_locale_text(&format!("{w} description"), v, LOCALE_DESCRIPTION_MAX, &mut errors);
            }
            if let Some(choices) = entry.get("choices") {
                let declared = declared.as_table();
                let options = declared.and_then(|d| d.get("options")).and_then(Value::as_array);
                if declared.and_then(|d| d.get("kind")).and_then(Value::as_str) != Some("choice") {
                    errors.push(format!("{w} choices are for choice settings"));
                } else if let Some(list) = choices.as_array() {
                    if let Some(o) = options
                        && o.len() != list.len()
                    {
                        errors.push(format!(
                            "{w} choices has {} texts, but the setting has {} options",
                            list.len(),
                            o.len()
                        ));
                    } else {
                        for (i, t) in list.iter().enumerate() {
                            check_locale_text(&format!("{w} choices[{i}]"), t, LOCALE_LABEL_MAX, &mut errors);
                        }
                    }
                } else {
                    errors.push(format!("{w} choices must be a list of strings"));
                }
            }
        }
    }
    errors
}

fn check_file(mod_dir: &Path, what: &str, file: Option<&Value>) -> Vec<String> {
    let Some(file) = file.and_then(Value::as_str) else {
        return vec![format!("{what} must be a path string")];
    };
    if let Some(why) = unsafe_path(file) {
        return vec![format!("{what} {}: {why}", repr_str(file))];
    }
    if !mod_dir.join(file).is_file() {
        return vec![format!("{what} {}: no such file in the mod folder", repr_str(file))];
    }
    Vec::new()
}

/// The folder of the mod that holds the files of the theme `name`, or None.
pub fn shipped_theme_dir(mod_dir: &Path, name: &str) -> Option<String> {
    [
        format!("ui/{name}"),
        format!("theme/{name}"),
        "theme".into(),
        "ui".into(),
    ]
    .into_iter()
    .find(|rel| {
        let f = mod_dir.join(rel);
        f.is_dir() && (THEME_FILES.iter().any(|t| f.join(t).is_file()) || f.join("templates").is_dir())
    })
}

fn check_theme(mod_dir: &Path, theme: &Value) -> Vec<String> {
    let Some(t) = theme.as_str() else {
        return vec!["[ui] theme must be a string: a theme name, such as \"default\"".into()];
    };
    if t.contains(['/', '\\', ':']) || matches!(t.trim(), "." | "..") {
        return check_file(mod_dir, "[ui] theme", Some(theme));
    }
    let name = t.trim();
    if name.is_empty() || BUILTIN_THEMES.contains(&name) || shipped_theme_dir(mod_dir, name).is_some() {
        return Vec::new();
    }
    vec![format!(
        "[ui] theme {} is not a built-in theme ({}) and the mod ships no files for it (theme.toml or tokens.css or tokens.scss in ui/{name}/, theme/{name}/, theme/ or ui/); the game would show its default theme",
        repr_str(t),
        BUILTIN_THEMES.join(", ")
    )]
}

fn check_scopes(m: &Table) -> Vec<String> {
    let Some(scopes) = m.get("scopes") else {
        return Vec::new();
    };
    let Some(list) = scopes.as_array().filter(|a| a.iter().all(Value::is_str)) else {
        return vec![format!("scopes must be a list of names: {}", SCOPES.join(", "))];
    };
    let names: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    let mut errors: Vec<String> = names
        .iter()
        .filter(|x| !SCOPES.contains(x))
        .map(|x| {
            format!(
                "scopes: {} is not a screen; expected \"city\" or \"region\"",
                repr_str(x)
            )
        })
        .collect();
    if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
        errors.push("scopes lists a screen twice".into());
    }
    if names.is_empty() {
        errors.push("scopes = []: a mod must run in at least one screen".into());
    }
    errors
}

fn check_resources(m: &Table, caps: Option<&[String]>) -> Vec<String> {
    let Some(res) = m.get("resources") else {
        return Vec::new();
    };
    let Some(res) = res.as_table() else {
        return vec!["[resources] must be a table".into()];
    };
    let mut errors: Vec<String> = unknown_keys(res, &["patches"])
        .into_iter()
        .map(|k| format!("[resources]: unknown field {}", repr_str(&k)))
        .collect();
    if res.get("patches").is_some_and(|v| !v.is_bool()) {
        errors.push("[resources] patches must be true or false".into());
    }
    if caps.is_some_and(|c| !c.iter().any(|x| x == "resources")) {
        errors.push("[resources] needs the capability \"resources\": add it to `capabilities`".into());
    }
    errors
}

fn positive(v: &Value) -> bool {
    as_num(Some(v)).is_some_and(|n| n.is_finite() && n > 0.0)
}

fn check_network_policy(m: &Table, caps: Option<&[String]>) -> Vec<String> {
    let Some(policy) = m.get("network_policy") else {
        return Vec::new();
    };
    let Some(policy) = policy.as_table() else {
        return vec!["[network_policy] must be a table".into()];
    };
    let w = "[network_policy]";
    let mut allowed: Vec<&str> = NETWORK_POLICY_FLAGS.to_vec();
    allowed.extend(NETWORK_POLICY_LISTS);
    allowed.extend(["slope_limits", "ferry_clearance", "transit_pairs"]);
    let mut errors: Vec<String> = unknown_keys(policy, &allowed)
        .into_iter()
        .map(|k| format!("{w}: unknown field {}", repr_str(&k)))
        .collect();
    let networks = |field: &str, value: &Value, errors: &mut Vec<String>| {
        let Some(list) = value.as_array().filter(|a| a.iter().all(Value::is_str)) else {
            errors.push(format!("{w} {field} must be a list of network names"));
            return;
        };
        for x in list.iter().filter_map(Value::as_str) {
            if !NETWORK_NAMES.contains(&x) {
                errors.push(format!(
                    "{w} {field}: {} names no network; the networks are {}",
                    repr_str(x),
                    NETWORK_NAMES.join(", ")
                ));
            }
        }
    };
    for flag in NETWORK_POLICY_FLAGS {
        if policy.get(*flag).is_some_and(|v| !v.is_bool()) {
            errors.push(format!("{w} {flag} must be true or false"));
        }
    }
    for field in NETWORK_POLICY_LISTS {
        if let Some(v) = policy.get(*field) {
            networks(field, v, &mut errors);
        }
    }
    if let Some(pairs) = policy.get("transit_pairs") {
        match pairs.as_array() {
            Some(list) if list.iter().all(|p| p.as_array().is_some_and(|a| a.len() == 2)) => {
                for p in list {
                    networks("transit_pairs", p, &mut errors);
                }
            }
            _ => errors.push(format!("{w} transit_pairs must be a list of [network, network] pairs")),
        }
    }
    if let Some(limits) = policy.get("slope_limits") {
        match limits.as_table() {
            Some(t) => {
                for (name, limit) in t {
                    if !NETWORK_NAMES.contains(&name.as_str()) {
                        errors.push(format!("{w} slope_limits: {} names no network", repr_str(name)));
                    } else if !positive(limit) {
                        errors.push(format!("{w} slope_limits.{name}: expected a positive number"));
                    }
                }
            }
            None => errors.push(format!("{w} slope_limits must be a table of network = slope")),
        }
    }
    if policy.get("ferry_clearance").is_some_and(|v| !positive(v)) {
        errors.push(format!("{w} ferry_clearance: expected a positive number"));
    }
    if caps.is_some_and(|c| !c.iter().any(|x| x == "networks")) {
        errors.push("[network_policy] needs the capability \"networks\": add it to `capabilities`".into());
    }
    errors
}

/// The problems of `<mod_dir>/mod.toml` as the game would find them, plus declared files missing on disk.
pub fn validate_manifest(mod_dir: &Path) -> Vec<String> {
    let path = mod_dir.join(MANIFEST_FILE);
    if !path.is_file() {
        return vec![format!("{MANIFEST_FILE} not found in {}", mod_dir.display())];
    }
    let size = path.metadata().map_or(0, |m| m.len());
    if size > MANIFEST_LIMIT {
        return vec![format!(
            "{MANIFEST_FILE} is {size} bytes; the limit is {MANIFEST_LIMIT} (64 KiB)"
        )];
    }
    let Ok(text) = std::fs::read(&path).map(String::from_utf8) else {
        return vec![format!("{MANIFEST_FILE} cannot be read")];
    };
    let Ok(text) = text else {
        return vec![format!("{MANIFEST_FILE} is not UTF-8")];
    };
    let m = match load_toml(&text) {
        Ok(m) => m,
        Err(e) => return vec![format!("{MANIFEST_FILE}: invalid TOML: {e}")],
    };
    let mut errors = Vec::new();
    for u in unknown_keys(&m, MANIFEST_KEYS) {
        if OPEN_SOURCE_KEYS.contains(&u.as_str()) {
            errors.push(format!(
                "unknown field {}: a license or source repository is not a manifest field; set `license` and `repository` in Cargo.toml and give them on the registry's upload form",
                repr_str(&u)
            ));
        } else {
            errors.push(format!("unknown field {}", repr_str(&u)));
        }
    }
    let id = m.get("id");
    if !id.and_then(Value::as_str).is_some_and(valid_id) {
        errors.push(format!(
            "id {} is not a valid mod id: 1 to 64 of [a-z0-9_.-] starting with a letter or digit, not 'choices' or 'avenue.compat', no trailing '.', not a Windows device name (con, prn, aux, nul, com1-9, lpt1-9)",
            repr(id)
        ));
    }
    if !m
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|n| !n.trim().is_empty())
    {
        errors.push("name must be a non-empty string".into());
    }
    let version = m.get("version");
    if !version.and_then(Value::as_str).is_some_and(|v| SEMVER.is_match(v)) {
        errors.push(format!(
            "version {} is not a semantic version such as 0.1.0",
            repr(version)
        ));
    }
    let api = m.get("api");
    match api_line(api) {
        None => errors.push(format!(
            "api {} must be '<major>.<minor>', such as \"{SERVED_API_TEXT}\"",
            repr(api)
        )),
        Some((major, minor)) if major != SERVED_API.0 || minor > SERVED_API.1 => errors.push(format!(
            "api {} is not served: the game serves \"{SERVED_API_TEXT}\" and refuses the mod",
            repr(api)
        )),
        _ => {}
    }
    let kind = m.get("kind").and_then(Value::as_str);
    if kind == Some("native") {
        errors.push(NATIVE_REFUSAL.into());
    } else if !kind.is_some_and(|k| KINDS.contains(&k)) {
        errors.push(format!(
            "kind {} must be one of {}",
            repr(m.get("kind")),
            KINDS.join(", ")
        ));
    }
    if m.contains_key("wasm") && kind != Some("wasm") {
        errors.push("[wasm] is only for kind = \"wasm\"".into());
    }
    match m.get("wasm") {
        None => {}
        Some(Value::Table(wasm)) => {
            for u in unknown_keys(wasm, &["sha256"]) {
                errors.push(format!("[wasm]: unknown field {}", repr_str(&u)));
            }
            if let Some(sha) = wasm.get("sha256")
                && !sha.as_str().is_some_and(|s| SHA256_RULE.is_match(s))
            {
                errors.push(format!(
                    "[wasm] sha256 {} must be 64 lowercase hex digits (the SHA-256 of {WASM_FILE})",
                    repr(Some(sha))
                ));
            }
        }
        Some(_) => errors.push("[wasm] must be a table".into()),
    }
    if m.contains_key("native") && kind != Some("native") {
        errors.push("[native] is no longer supported: remove it (every game mod is WASM now)".into());
    }

    // Default deny: no line grants nothing. `caps` is None only when the line is malformed.
    let caps: Option<Vec<String>> = match m.get("capabilities") {
        None => Some(Vec::new()),
        Some(v) => match v.as_array() {
            Some(a) if a.iter().all(Value::is_str) => {
                Some(a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
            }
            _ => {
                errors.push("capabilities must be a list of names".into());
                None
            }
        },
    };
    if let Some(caps) = &caps {
        for c in caps {
            if !CAPABILITIES.contains(&c.as_str()) {
                errors.push(format!(
                    "unknown capability {}; the capabilities are {}",
                    repr_str(c),
                    CAPABILITIES.join(", ")
                ));
            }
        }
        if caps.iter().collect::<BTreeSet<_>>().len() != caps.len() {
            errors.push("capabilities lists a name twice".into());
        }
    }
    let has_cap = |name: &str| caps.as_ref().is_none_or(|c| c.iter().any(|x| x == name));

    match m.get("settings") {
        None => {}
        Some(Value::Table(settings)) => {
            for (key, raw) in settings {
                check_setting(key, raw, &mut errors);
            }
        }
        Some(_) => errors.push("settings must hold [settings.<key>] tables".into()),
    }

    match m.get("compatibility") {
        None => {}
        Some(Value::Table(compat)) => {
            for u in unknown_keys(compat, &["breaks_original_saves", "reason"]) {
                errors.push(format!("[compatibility]: unknown field {}", repr_str(&u)));
            }
            let breaks = match compat.get("breaks_original_saves") {
                None => Some(false),
                Some(Value::Boolean(b)) => Some(*b),
                Some(Value::String(s)) if s == "beyond-original-size" => Some(true),
                Some(_) => {
                    errors.push(
                        "[compatibility] breaks_original_saves must be true, false or \"beyond-original-size\"".into(),
                    );
                    None
                }
            };
            match compat.get("reason") {
                Some(Value::String(r)) => {
                    let n = r.chars().count();
                    if n > REASON_MAX {
                        errors.push(format!(
                            "[compatibility] reason is {n} characters; the limit is {REASON_MAX}"
                        ));
                    }
                    if breaks == Some(true) && r.trim().is_empty() {
                        errors.push("[compatibility] breaks_original_saves = true needs a reason".into());
                    }
                }
                Some(_) => errors.push("[compatibility] reason must be a string".into()),
                None if breaks == Some(true) => {
                    errors.push("[compatibility] breaks_original_saves = true needs a reason".into())
                }
                None => {}
            }
        }
        Some(_) => errors.push("[compatibility] must be a table".into()),
    }

    let shaders: Vec<&Table> = match m.get("shader") {
        None => Vec::new(),
        Some(Value::Array(a)) if a.iter().all(Value::is_table) => a.iter().filter_map(Value::as_table).collect(),
        Some(_) => {
            errors.push("[[shader]] must be an array of tables".into());
            Vec::new()
        }
    };
    if !shaders.is_empty() && caps.is_some() && !has_cap("shaders") {
        errors.push("[[shader]] needs the capability \"shaders\"".into());
    }
    let mut slots = BTreeSet::new();
    for sh in shaders {
        for u in unknown_keys(sh, &["slot", "file"]) {
            errors.push(format!("[[shader]]: unknown field {}", repr_str(&u)));
        }
        let slot = sh.get("slot").and_then(Value::as_str);
        match slot {
            Some(s) if SHADER_SLOTS.contains(&s) => {
                if !slots.insert(s.to_owned()) {
                    errors.push(format!("[[shader]] the slot {s} already has a file"));
                }
            }
            _ => errors.push(format!(
                "[[shader]] slot {} must be one of {}",
                repr(sh.get("slot")),
                SHADER_SLOTS.join(", ")
            )),
        }
        errors.extend(check_file(mod_dir, "[[shader]] file", sh.get("file")));
    }

    match m.get("ui") {
        None => {}
        Some(Value::Table(ui)) => {
            if caps.is_some() && !has_cap("ui") {
                errors.push("[ui] needs the capability \"ui\"".into());
            }
            for u in unknown_keys(ui, &["theme", "extends", "fragment"]) {
                errors.push(format!("[ui]: unknown field {}", repr_str(&u)));
            }
            if let Some(theme) = ui.get("theme") {
                errors.extend(check_theme(mod_dir, theme));
            }
            let fragments: Vec<&Table> = match ui.get("fragment") {
                None => Vec::new(),
                Some(Value::Array(a)) if a.iter().all(Value::is_table) => {
                    a.iter().filter_map(Value::as_table).collect()
                }
                Some(_) => {
                    errors.push("[[ui.fragment]] must be an array of tables".into());
                    Vec::new()
                }
            };
            for frag in fragments {
                for u in unknown_keys(frag, &["slot", "entry"]) {
                    errors.push(format!("[[ui.fragment]]: unknown field {}", repr_str(&u)));
                }
                if !frag.get("slot").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
                    errors.push("[[ui.fragment]] needs a slot".into());
                }
                errors.extend(check_file(mod_dir, "[[ui.fragment]] entry", frag.get("entry")));
            }
        }
        Some(_) => errors.push("[ui] must be a table".into()),
    }
    errors.extend(check_scopes(&m));
    errors.extend(check_resources(&m, caps.as_deref()));
    errors.extend(check_network_policy(&m, caps.as_deref()));
    errors.extend(validate_locales(mod_dir, &m));
    errors
}

const DEPENDENCY_TABLES: &[&str] = &["dependencies", "dev-dependencies", "build-dependencies"];

fn dependency_tables(cargo: &Table) -> Vec<&Table> {
    let mut out = Vec::new();
    for name in DEPENDENCY_TABLES {
        if let Some(x) = cargo.get(*name).and_then(Value::as_table) {
            out.push(x);
        }
    }
    if let Some(targets) = cargo.get("target").and_then(Value::as_table) {
        for t in targets.values().filter_map(Value::as_table) {
            for name in DEPENDENCY_TABLES {
                if let Some(x) = t.get(*name).and_then(Value::as_table) {
                    out.push(x);
                }
            }
        }
    }
    if let Some(ws) = cargo
        .get("workspace")
        .and_then(Value::as_table)
        .and_then(|w| w.get("dependencies"))
        .and_then(Value::as_table)
    {
        out.push(ws);
    }
    if let Some(patches) = cargo.get("patch").and_then(Value::as_table) {
        out.extend(patches.values().filter_map(Value::as_table));
    }
    if let Some(r) = cargo.get("replace").and_then(Value::as_table) {
        out.push(r);
    }
    out
}

fn outside(base: &Path, path: &str) -> bool {
    match std::fs::canonicalize(base.join(path)) {
        Ok(p) => !p.starts_with(base),
        Err(_) => {
            // A path that does not exist yet: judge it lexically.
            let mut depth: i32 = 0;
            for part in Path::new(path).components() {
                match part {
                    std::path::Component::ParentDir => depth -= 1,
                    std::path::Component::Normal(_) => depth += 1,
                    std::path::Component::RootDir | std::path::Component::Prefix(_) => return true,
                    std::path::Component::CurDir => {}
                }
                if depth < 0 {
                    return true;
                }
            }
            false
        }
    }
}

/// Cargo dependencies, patches and `.cargo/config` paths whose `path` leaves the mod folder.
pub fn external_path_problems(root: &Path) -> Vec<String> {
    let base = absolute(root);
    let hint = "the registry builds from the mod's own source, so use a git or crates.io dependency";
    let mut problems = Vec::new();
    for rel in ["Cargo.toml", ".cargo/config.toml", ".cargo/config"] {
        let file = root.join(rel);
        if !file.is_file() {
            continue;
        }
        let data = match std::fs::read_to_string(&file)
            .map_err(|e| e.to_string())
            .and_then(|t| load_toml(&t))
        {
            Ok(d) => d,
            Err(e) => {
                problems.push(format!(
                    "{rel} cannot be read ({e}), so its dependencies cannot be checked: fix the file"
                ));
                continue;
            }
        };
        for table in dependency_tables(&data) {
            for (name, spec) in table {
                if let Some(path) = spec.get("path").and_then(Value::as_str)
                    && outside(&base, path)
                {
                    problems.push(format!(
                        "{rel} dependency {} has path {}, outside the mod folder: {hint}",
                        repr_str(name),
                        repr_str(path)
                    ));
                }
            }
        }
        if rel != "Cargo.toml"
            && let Some(paths) = data.get("paths").and_then(Value::as_array)
        {
            for p in paths.iter().filter_map(Value::as_str) {
                if outside(&base, p) {
                    problems.push(format!(
                        "{rel} paths entry {} is outside the mod folder: {hint}",
                        repr_str(p)
                    ));
                }
            }
        }
    }
    problems
}

/// Why a wasm code mod is not reproducible to build (no Cargo.lock), or None.
pub fn lockfile_problem(root: &Path) -> Option<String> {
    (root.join("Cargo.toml").is_file()
        && !root.join("Cargo.lock").is_file()
        && toml_key(&root.join(MANIFEST_FILE), "kind", "") == "wasm")
        .then(|| {
            "no Cargo.lock next to Cargo.toml: run `cargo generate-lockfile` and commit it, so the registry builds the same dependencies you tested".into()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn mod_dir(manifest: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(MANIFEST_FILE), manifest).unwrap();
        dir
    }

    const GOOD: &str = "id = \"orbit\"\nname = \"Orbit\"\nversion = \"0.1.0\"\napi = \"1.1\"\nkind = \"wasm\"\n";

    fn errors(manifest: &str) -> Vec<String> {
        let d = mod_dir(manifest);
        validate_manifest(d.path())
    }

    fn has(errs: &[String], needle: &str) -> bool {
        errs.iter().any(|e| e.contains(needle))
    }

    #[test]
    fn a_minimal_manifest_is_sound() {
        assert_eq!(errors(GOOD), Vec::<String>::new());
    }

    #[test]
    fn missing_manifest_and_bad_toml() {
        let d = tempfile::tempdir().unwrap();
        assert!(validate_manifest(d.path())[0].contains("not found"));
        assert!(errors("id = ")[0].contains("invalid TOML"));
    }

    #[test]
    fn id_rules_include_windows_devices() {
        for bad in ["con", "lpt3", "choices", "Bad", "a.", "-x"] {
            let e = errors(&GOOD.replace("\"orbit\"", &format!("\"{bad}\"")));
            assert!(has(&e, "is not a valid mod id"), "{bad}: {e:?}");
        }
    }

    #[test]
    fn version_api_and_kind() {
        assert!(has(&errors(&GOOD.replace("0.1.0", "1.0")), "not a semantic version"));
        assert!(has(&errors(&GOOD.replace("\"1.1\"", "\"2.0\"")), "is not served"));
        assert!(has(&errors(&GOOD.replace("\"1.1\"", "\"1.2\"")), "is not served"));
        assert!(errors(&GOOD.replace("\"1.1\"", "\"1.0\"")).is_empty());
        assert!(has(
            &errors(&GOOD.replace("\"1.1\"", "\"1\"")),
            "must be '<major>.<minor>'"
        ));
        assert!(has(
            &errors(&GOOD.replace("\"wasm\"", "\"plugin\"")),
            "must be one of content, wasm"
        ));
    }

    #[test]
    fn native_is_refused_clearly() {
        let e = errors(&(GOOD.replace("\"wasm\"", "\"native\"") + "[native]\nbuild = \"0.0.1\"\n"));
        assert!(has(&e, "no longer supported"), "{e:?}");
    }

    #[test]
    fn wasm_table_rules() {
        assert!(has(
            &errors(&format!("{GOOD}[wasm]\nsha256 = \"ABC\"\n")),
            "64 lowercase hex"
        ));
        assert!(has(
            &errors(&format!("{GOOD}[wasm]\nfoo = 1\n")),
            "[wasm]: unknown field 'foo'"
        ));
        let content = GOOD.replace("\"wasm\"", "\"content\"") + "[wasm]\n";
        assert!(has(&errors(&content), "only for kind"));
        assert!(errors(&format!("{GOOD}[wasm]\nsha256 = \"{}\"\n", "a".repeat(64))).is_empty());
    }

    #[test]
    fn unknown_fields_and_open_source_hint() {
        let e = errors(&format!("license = \"MIT\"\nhomepage = \"x\"\nbogus = 1\n{GOOD}"));
        assert!(has(&e, "unknown field 'bogus'"));
        assert!(has(&e, "unknown field 'homepage': a license or source repository"));
        assert!(!has(&e, "'license'"));
    }

    #[test]
    fn capabilities() {
        assert!(has(
            &errors(&format!("capabilities = [\"nope\"]\n{GOOD}")),
            "unknown capability 'nope'"
        ));
        assert!(has(
            &errors(&format!("capabilities = [\"ui\", \"ui\"]\n{GOOD}")),
            "twice"
        ));
        assert!(has(
            &errors(&format!("capabilities = \"ui\"\n{GOOD}")),
            "must be a list"
        ));
    }

    #[test]
    fn settings() {
        let e = errors(&format!(
            "{GOOD}[settings.a]\nkind = \"int\"\ndefault = 9\nmin = 0\nmax = 5\n[settings.b]\nkind = \"choice\"\ndefault = \"z\"\noptions = [\"x\"]\n[settings.c]\nkind = \"bool\"\ndefault = 1\n[settings.d]\nkind = \"weird\"\ndefault = 1\n[settings.e]\nkind = \"float\"\ndefault = 1.0\nmin = 2.0\nmax = 1.0\n[settings.f]\nkind = \"string\"\ndefault = \"long\"\nmax_len = 2\n"
        ));
        assert!(has(&e, "[settings.a]: default 9 is outside 0..5"), "{e:?}");
        assert!(has(&e, "[settings.b]: the default 'z' is not one of the options"));
        assert!(has(&e, "[settings.c]: default must be a boolean"));
        assert!(has(&e, "[settings.d]: kind must be one of"));
        assert!(has(&e, "[settings.e]: min is above max"));
        assert!(has(&e, "[settings.f]: the default is longer than max_len"));
        let ok = errors(&format!(
            "{GOOD}[settings.speed]\nkind = \"float\"\ndefault = 1.0\nmin = 0.25\nmax = 4.0\n[settings.mode]\nkind = \"choice\"\ndefault = 1\noptions = [\"a\", \"b\"]\n"
        ));
        assert!(ok.is_empty(), "{ok:?}");
    }

    #[test]
    fn compatibility_needs_a_reason() {
        let e = errors(&format!("{GOOD}[compatibility]\nbreaks_original_saves = true\n"));
        assert!(has(&e, "needs a reason"));
        let e = errors(&format!("{GOOD}[compatibility]\nbreaks_original_saves = \"maybe\"\n"));
        assert!(has(&e, "must be true, false"));
    }

    #[test]
    fn shader_files_on_disk_and_no_traversal() {
        let base = format!("capabilities = [\"shaders\"]\n{GOOD}");
        let e = errors(&format!("{base}[[shader]]\nslot = \"post\"\nfile = \"../x.wgsl\"\n"));
        assert!(has(&e, "could leave the package"), "{e:?}");
        let e = errors(&format!(
            "{base}[[shader]]\nslot = \"post\"\nfile = \"shaders/missing.wgsl\"\n"
        ));
        assert!(has(&e, "no such file"));
        let e = errors(&format!("{GOOD}[[shader]]\nslot = \"post\"\nfile = \"a.wgsl\"\n"));
        assert!(has(&e, "needs the capability \"shaders\""));
        let d = mod_dir(&format!("{base}[[shader]]\nslot = \"post\"\nfile = \"s/a.wgsl\"\n"));
        fs::create_dir(d.path().join("s")).unwrap();
        fs::write(d.path().join("s/a.wgsl"), "").unwrap();
        assert!(validate_manifest(d.path()).is_empty());
    }

    #[test]
    fn ui_theme_rules() {
        let base = format!("capabilities = [\"ui\"]\n{}", GOOD.replace("\"wasm\"", "\"content\""));
        assert!(errors(&format!("{base}[ui]\ntheme = \"default\"\n")).is_empty());
        assert!(has(
            &errors(&format!("{base}[ui]\ntheme = \"mine\"\n")),
            "is not a built-in theme"
        ));
        let d = mod_dir(&format!("{base}[ui]\ntheme = \"mine\"\n"));
        fs::create_dir(d.path().join("ui")).unwrap();
        fs::write(d.path().join("ui/theme.toml"), "").unwrap();
        assert!(validate_manifest(d.path()).is_empty());
        let e = errors(&format!("{GOOD}[ui]\ntheme = \"default\"\n"));
        assert!(has(&e, "[ui] needs the capability \"ui\""));
    }

    #[test]
    fn scopes_resources_and_network_policy() {
        assert!(has(&errors(&format!("scopes = []\n{GOOD}")), "at least one screen"));
        assert!(has(&errors(&format!("scopes = [\"moon\"]\n{GOOD}")), "is not a screen"));
        assert!(has(
            &errors(&format!("{GOOD}[resources]\npatches = true\n")),
            "capability \"resources\""
        ));
        let e = errors(&format!(
            "capabilities = [\"networks\"]\n{GOOD}[network_policy]\nautoconnect = [\"teleport\"]\nferry_clearance = -1\n"
        ));
        assert!(has(&e, "'teleport' names no network"));
        assert!(has(&e, "ferry_clearance: expected a positive number"));
    }

    #[test]
    fn locales() {
        let d = mod_dir(&format!("{GOOD}[settings.speed]\nkind = \"float\"\ndefault = 1.0\n"));
        fs::create_dir(d.path().join("locales")).unwrap();
        fs::write(
            d.path().join("locales/pt-BR.toml"),
            "[mod]\nname = \"\"\n[settings.nope]\nlabel = \"x\"\n[settings.speed]\nchoices = [\"a\"]\n",
        )
        .unwrap();
        fs::write(d.path().join("locales/not_a_tag!.toml"), "").unwrap();
        let e = validate_manifest(d.path());
        assert!(has(&e, "[mod] name is empty"), "{e:?}");
        assert!(has(&e, "is not a setting that mod.toml declares"));
        assert!(has(&e, "choices are for choice settings"));
        assert!(has(&e, "is not a locale tag"));
    }

    #[test]
    fn path_dependencies_outside_the_folder() {
        let d = mod_dir(GOOD);
        fs::write(
            d.path().join("Cargo.toml"),
            "[package]\nname = \"x\"\n[dependencies]\nmod-api = { path = \"../mod-api\" }\ninner = { path = \"inner\" }\n",
        )
        .unwrap();
        let p = external_path_problems(d.path());
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("'mod-api'"));
        assert!(lockfile_problem(d.path()).is_some());
        fs::write(d.path().join("Cargo.lock"), "").unwrap();
        assert!(lockfile_problem(d.path()).is_none());
    }

    #[test]
    fn unsafe_paths() {
        assert!(unsafe_path("a/b.txt").is_none());
        for bad in ["", "a\\b", "c:x", "/abs", "a/../b", "a//b", "./a"] {
            assert!(unsafe_path(bad).is_some(), "{bad}");
        }
    }
}
