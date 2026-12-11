//! `mod new`, `build`, `pack` and `watch`: the local life of a mod folder.

use crate::check::BUILTIN_THEMES;
use crate::util::*;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

pub const TEMPLATES: &[&str] = &["wasm", "ui", "content"];
const UI_SLOTS: &[&str] = &[
    "left-rail",
    "toolbar",
    "panel",
    "query-card",
    "top-right",
    "toast",
    "overlay",
    "key-bar",
    "mayor-view",
    "status-strip",
    "region-top",
];
const GITIGNORE: &str = "/target\n/mod.wasm\n/*.citymod\n";
const CONTENT_GITIGNORE: &str = "/*.citymod\n";

fn fill(template: &str, values: &BTreeMap<&str, String>) -> String {
    let mut out = template.to_owned();
    for (k, v) in values {
        out = out.replace(&format!("@@{k}@@"), v);
    }
    out
}

/// The `## License` part of a scaffold's README.md.
pub fn license_block(template: &str, license: &str, repository: &str) -> String {
    let code = template == "wasm";
    let mut lines = vec!["## License".to_owned(), String::new()];
    lines.push(match (license.is_empty(), code) {
        (false, _) => format!("License: {license}."),
        (true, true) => "No license yet: set `license` in Cargo.toml to an OSI license (such as MIT) before publishing.".into(),
        (true, false) => "No license chosen yet. A content mod may stay closed (all rights reserved) or use any license; name it on the registry's upload form.".into(),
    });
    lines.push(match (repository.is_empty(), code) {
        (false, _) => format!("Source: {repository}"),
        (true, true) => {
            "No source repository yet: optional, set `repository` in Cargo.toml to link the public source.".into()
        }
        (true, false) => "No public source repository: optional for a content mod.".into(),
    });
    lines.join("\n")
}

/// The files `mod new --template <template>` writes, by path inside the mod folder.
pub fn scaffold_files(template: &str, values: &BTreeMap<&str, String>) -> Vec<(String, String)> {
    let f = |t: &str| fill(t, values);
    match template {
        "wasm" => vec![
            ("Cargo.toml".into(), f(include_str!("../templates/wasm_Cargo.toml"))),
            (MANIFEST_FILE.into(), f(include_str!("../templates/wasm_mod.toml"))),
            ("src/lib.rs".into(), f(include_str!("../templates/wasm_lib.rs"))),
            (
                "shaders/example.wgsl".into(),
                include_str!("../templates/example.wgsl").into(),
            ),
            (
                format!("{TESTS_FOLDER}/smoke.lua"),
                f(include_str!("../templates/wasm_smoke.lua")),
            ),
            ("assets/.keep".into(), String::new()),
            (".gitignore".into(), GITIGNORE.into()),
        ],
        "ui" => vec![
            (MANIFEST_FILE.into(), f(include_str!("../templates/ui_mod.toml"))),
            ("ui/theme.toml".into(), f(include_str!("../templates/ui_theme.toml"))),
            ("ui/tokens.css".into(), f(include_str!("../templates/ui_tokens.css"))),
            ("ui/panel.css".into(), f(include_str!("../templates/ui_panel.css"))),
            ("ui/panel.html".into(), f(include_str!("../templates/ui_panel.html"))),
            ("README.md".into(), f(include_str!("../templates/ui_README.md"))),
            (".gitignore".into(), CONTENT_GITIGNORE.into()),
        ],
        _ => vec![
            (MANIFEST_FILE.into(), f(include_str!("../templates/content_mod.toml"))),
            ("assets/.gitkeep".into(), String::new()),
            ("README.md".into(), f(include_str!("../templates/content_README.md"))),
            (".gitignore".into(), CONTENT_GITIGNORE.into()),
        ],
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

fn next_steps(template: &str) -> &'static str {
    match template {
        "wasm" => "avenue mod test --unit && avenue mod build && avenue mod pack   (or: avenue mod watch)",
        "ui" => "avenue mod check && avenue mod pack   (live edit: AVENUE_HTML_UI_DIR=ui, see README.md)",
        _ => "put your plugin files in assets/, then avenue mod check && avenue mod pack",
    }
}

/// Where a scaffold takes the mod API crate from.
#[derive(Clone, Debug, Default)]
pub enum ApiSource {
    /// `avenue-mod-api = "0.2"` from crates.io (the only form the registry builds).
    #[default]
    CratesIo,
    /// A git repository (engine development).
    Git(String),
    /// A local checkout (engine development).
    Path(PathBuf),
}

impl ApiSource {
    pub fn dependency(&self) -> String {
        match self {
            Self::CratesIo => format!("\"{MOD_API_VERSION}\""),
            Self::Git(url) => format!("{{ git = \"{url}\" }}"),
            Self::Path(p) => format!("{{ path = \"{}\" }}", p.to_string_lossy().replace('\\', "/")),
        }
    }
}

pub struct NewOptions<'a> {
    pub template: &'a str,
    pub dir: Option<&'a Path>,
    pub license: Option<&'a str>,
    pub repository: Option<&'a str>,
    pub api: ApiSource,
}

pub fn cmd_new(name: &str, opts: &NewOptions) -> i32 {
    let NewOptions {
        template,
        dir,
        license,
        repository,
        api,
    } = opts;
    let (template, dir, license, repository) = (*template, *dir, *license, *repository);
    if let ApiSource::Path(p) = api
        && !p.join("Cargo.toml").is_file()
    {
        eprintln!("--api-path: no Cargo.toml in {}", p.display());
        return 2;
    }
    if !TEMPLATES.contains(&template) {
        if template == "native" {
            eprintln!("--template native is gone: every game mod is a sandboxed WASM mod now. Use --template wasm");
        } else {
            eprintln!(
                "--template {} is not a template; the templates are {}",
                repr_str(template),
                TEMPLATES.join(", ")
            );
        }
        return 2;
    }
    let code = template == "wasm";
    let mod_id = mod_id_of(name);
    if !valid_id(&mod_id) {
        eprintln!(
            "{} gives no valid mod id ({}); use letters, digits, '_', '-' or '.'",
            repr_str(name),
            repr_str(&mod_id)
        );
        return 2;
    }
    let root = absolute(dir.unwrap_or(Path::new(&mod_id)));
    if root.exists() && std::fs::read_dir(&root).map_or(true, |mut d| d.next().is_some()) {
        eprintln!("{} exists and is not empty", root.display());
        return 2;
    }
    let license = normalize_license(license.unwrap_or(""))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if code && !license.is_empty() && !OSI_LICENSES.contains(&license.as_str()) {
        eprintln!(
            "--license {} is not an OSI license the registry accepts for a code mod: {}",
            repr_str(&license),
            OSI_LICENSES.join(", ")
        );
        return 2;
    }
    let repository = repository.unwrap_or("").trim().to_owned();
    if !repository.is_empty() && !is_public_repo_url(&repository) {
        eprintln!(
            "--repository {} is not a public https:// repository address, such as https://github.com/you/your-mod",
            repr_str(&repository)
        );
        return 2;
    }
    let name = name.trim().replace('"', "'");
    let mut values = BTreeMap::new();
    values.insert("id", mod_id.clone());
    values.insert("name", name.clone());
    values.insert("html_name", html_escape(&name));
    values.insert("crate", crate_name_of(&mod_id));
    values.insert("css", css_ident_of(&mod_id));
    values.insert("api_dependency", api.dependency());
    values.insert("api_line", SERVED_API_TEXT.into());
    values.insert("builtin_themes", BUILTIN_THEMES.join(", "));
    values.insert("slots", UI_SLOTS.join(", "));
    values.insert(
        "license_line",
        if license.is_empty() {
            "# license = \"MIT\"                 # an OSI license".into()
        } else {
            format!("license = \"{license}\"")
        },
    );
    values.insert(
        "repository_line",
        if repository.is_empty() {
            format!("# repository = \"https://github.com/you/{mod_id}\"")
        } else {
            format!("repository = \"{repository}\"")
        },
    );
    values.insert("license_block", license_block(template, &license, &repository));
    let mut files = scaffold_files(template, &values);
    if code && license == "MIT" {
        let mut v = BTreeMap::new();
        v.insert("year", current_year().to_string());
        v.insert("name", name.clone());
        files.push(("LICENSE".into(), fill(include_str!("../templates/MIT_LICENSE"), &v)));
    } else if code && !license.is_empty() {
        eprintln!(
            "note: add the text of {license} as LICENSE in {} before publishing: the registry reads the license from that file",
            root.display()
        );
    }
    for (rel, text) in &files {
        let path = root.join(rel);
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            eprintln!("cannot create {}: {e}", parent.display());
            return 1;
        }
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("cannot write {}: {e}", path.display());
            return 1;
        }
    }
    println!("created {mod_id} ({template} template) in {}", root.display());
    println!("next: cd {} && {}", root.display(), next_steps(template));
    0
}

pub fn read_kind(root: &Path) -> String {
    toml_key(&root.join(MANIFEST_FILE), "kind", "")
}

pub fn read_id(root: &Path) -> String {
    toml_key(&root.join(MANIFEST_FILE), "id", "")
}

pub fn crate_name(root: &Path) -> String {
    toml_key(&root.join("Cargo.toml"), "name", "package").replace('-', "_")
}

/// `[wasm] sha256` of the manifest, or None.
pub fn declared_wasm_sha256(root: &Path) -> Option<String> {
    read_manifest_table(root)?
        .get("wasm")?
        .get("sha256")?
        .as_str()
        .map(str::to_owned)
}

/// Why the game would refuse the package's code: a declared `[wasm] sha256` that mod.wasm does not hash to.
pub fn wasm_hash_problem(root: &Path) -> Option<String> {
    let expected = declared_wasm_sha256(root)?;
    let wasm = root.join(WASM_FILE);
    let found = file_sha256(&wasm).ok()?;
    (found != expected).then(|| {
        format!(
            "[wasm] sha256 is {expected} but {WASM_FILE} hashes to {found}; the game would refuse the package. Set sha256 to the new hash, or remove it"
        )
    })
}

/// Rewrites a declared `[wasm] sha256` to `hash`, keeping the rest of mod.toml as written. Returns whether it changed.
pub fn update_declared_sha256(root: &Path, hash: &str) -> std::io::Result<bool> {
    let path = root.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path)?;
    let mut table = String::new();
    let mut changed = false;
    let mut out = Vec::new();
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            table = trimmed
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
        } else if table == "wasm"
            && let Some(rest) = trimmed.strip_prefix("sha256")
            && rest.trim_start().starts_with('=')
        {
            let indent = &line[..line.len() - line.trim_start().len()];
            let eol = if line.ends_with("\r\n") {
                "\r\n"
            } else if line.ends_with('\n') {
                "\n"
            } else {
                ""
            };
            let new = format!("{indent}sha256 = \"{hash}\"{eol}");
            changed |= new != line;
            out.push(new);
            continue;
        }
        out.push(line.to_owned());
    }
    if changed {
        std::fs::write(&path, out.concat())?;
    }
    Ok(changed)
}

fn cargo(root: &Path, args: &[&str]) -> bool {
    let mut cmd = Command::new("cargo");
    cmd.args(args).current_dir(root);
    if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        cmd.env("CARGO_BUILD_JOBS", "2");
    }
    match cmd.status() {
        Ok(s) => s.success(),
        Err(e) => {
            eprintln!("cannot run cargo: {e}");
            false
        }
    }
}

/// Builds the crate for wasm32 in release and copies the module to `<root>/mod.wasm`.
pub fn build_wasm(root: &Path, quiet: bool, locked: bool, offline: bool) -> Option<PathBuf> {
    let mut args = vec!["build", "--release", "--target", TARGET];
    if quiet {
        args.push("-q");
    }
    if locked {
        args.push("--locked");
    }
    if offline {
        args.push("--offline");
    }
    if !cargo(root, &args) {
        eprintln!("the build failed");
        return None;
    }
    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|t| if t.is_absolute() { t } else { root.join(t) })
        .unwrap_or_else(|| root.join("target"));
    let built = target_dir
        .join(TARGET)
        .join("release")
        .join(format!("{}.wasm", crate_name(root)));
    let Ok(code) = std::fs::read(&built) else {
        eprintln!("the build left no {}", built.display());
        return None;
    };
    if !code.starts_with(b"\0asm") {
        eprintln!("{} is not a wasm module", built.display());
        return None;
    }
    let out = root.join(WASM_FILE);
    if let Err(e) = std::fs::write(&out, &code) {
        eprintln!("cannot write {}: {e}", out.display());
        return None;
    }
    let hash = sha256_hex(&code);
    match update_declared_sha256(root, &hash) {
        Ok(true) => println!("updated [wasm] sha256 in {MANIFEST_FILE} to {hash}"),
        Ok(false) => {}
        Err(e) => eprintln!("warning: cannot update [wasm] sha256 in {MANIFEST_FILE}: {e}"),
    }
    Some(out)
}

/// Builds what the mod's kind needs: nothing for content, the wasm module otherwise.
pub fn build_mod(root: &Path, quiet: bool) -> bool {
    let kind = read_kind(root);
    if kind == "content" {
        return true;
    }
    if kind == "native" {
        eprintln!("{}", crate::check::NATIVE_REFUSAL);
        return false;
    }
    if !root.join("Cargo.toml").is_file() {
        eprintln!(
            "kind = {} needs a Cargo.toml in {} to build the code from",
            repr_str(&kind),
            root.display()
        );
        return false;
    }
    build_wasm(root, quiet, false, false).is_some()
}

pub fn cmd_build(root: &Path) -> i32 {
    let kind = read_kind(root);
    if kind == "content" {
        if has_ui_section(root) {
            println!(
                "kind = \"content\" with a [ui] section: nothing to build, the HUD reads ui/ as written. Next: avenue mod pack (live edit: AVENUE_HTML_UI_DIR={})",
                root.join("ui").display()
            );
        } else {
            println!(
                "kind = \"content\": nothing to build, the package carries the files as they are. Next: avenue mod pack"
            );
        }
        return 0;
    }
    if kind == "native" {
        eprintln!("{}", crate::check::NATIVE_REFUSAL);
        return 2;
    }
    if !root.join("Cargo.toml").is_file() {
        eprintln!(
            "kind = {} needs a Cargo.toml in {} to build the code from",
            repr_str(&kind),
            root.display()
        );
        return 2;
    }
    match build_wasm(root, false, false, false) {
        Some(out) => {
            let size = out.metadata().map_or(0, |m| m.len());
            println!("built {} ({size} bytes)", out.display());
            0
        }
        None => 1,
    }
}

/// Whether mod.toml has a `[ui]` table (or `[ui.*]`, `[[ui.fragment]]`, inline `ui = {...}`).
pub fn has_ui_section(root: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(root.join(MANIFEST_FILE)) else {
        return false;
    };
    let re = regex::Regex::new(r"(?m)^\s*(\[\[?\s*ui\s*[.\]]|ui\s*[.=])").unwrap();
    re.is_match(&text)
}

fn ships(root: &Path, path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if rel_posix(root, path).split('/').any(|p| p.starts_with('.')) {
        return false;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    !(name.ends_with(&format!(".{PACKAGE_EXTENSION}")) || name.ends_with(&format!(".{PACKAGE_EXTENSION}.tmp")))
}

/// (file, name in the package): mod.toml, mod.wasm, then shaders/, assets/, ui/, theme/ (with `[ui]`), locales/.
pub fn package_entries(root: &Path) -> Vec<(PathBuf, String)> {
    let mut entries = vec![
        (root.join(MANIFEST_FILE), MANIFEST_FILE.to_owned()),
        (root.join(WASM_FILE), WASM_FILE.to_owned()),
    ];
    let mut folders = vec!["shaders", "assets", "ui"];
    if has_ui_section(root) {
        folders.push("theme");
    }
    folders.push(LOCALES_FOLDER);
    for folder in folders {
        let base = root.join(folder);
        if base.is_dir() {
            let mut files: Vec<(PathBuf, String)> = walk(&base)
                .into_iter()
                .filter(|p| ships(root, p))
                .map(|p| {
                    let rel = rel_posix(root, &p);
                    (p, rel)
                })
                .collect();
            files.sort_by(|a, b| a.1.cmp(&b.1));
            entries.extend(files);
        }
    }
    entries
}

/// Every symlink among what a package would carry.
pub fn symlinks_in(root: &Path) -> Vec<PathBuf> {
    let is_link = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    let mut found: Vec<PathBuf> = [root.join(MANIFEST_FILE), root.join(WASM_FILE)]
        .into_iter()
        .filter(|p| is_link(p))
        .collect();
    for folder in ["shaders", "assets", "ui", "theme", LOCALES_FOLDER] {
        let base = root.join(folder);
        if is_link(&base) {
            found.push(base);
        } else if base.is_dir() {
            found.extend(walk(&base).into_iter().filter(|p| is_link(p)));
        }
    }
    found
}

/// Writes `<id>.citymod` (a zip) into `out_dir` (default: the mod folder), atomically.
pub fn pack(root: &Path, out_dir: Option<&Path>) -> Result<PathBuf, String> {
    let mod_id = read_id(root);
    if !valid_id(&mod_id) {
        return Err(format!("mod.toml id {} is not a valid mod id", repr_str(&mod_id)));
    }
    if read_kind(root) == "wasm" && !root.join(WASM_FILE).is_file() {
        return Err(format!("no {WASM_FILE}; run `avenue mod build` first"));
    }
    if let Some(problem) = wasm_hash_problem(root) {
        return Err(problem);
    }
    let links = symlinks_in(root);
    if !links.is_empty() {
        let shown: Vec<String> = links.iter().take(5).map(|p| rel_posix(root, p)).collect();
        return Err(format!(
            "refusing to pack symbolic links ({}); copy the real files into the mod folder",
            shown.join(", ")
        ));
    }
    let out_dir = out_dir.unwrap_or(root);
    let entries: Vec<_> = package_entries(root).into_iter().filter(|(p, _)| p.is_file()).collect();
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let target = out_dir.join(format!("{mod_id}.{PACKAGE_EXTENSION}"));
    let temp = out_dir.join(format!(".{mod_id}.{PACKAGE_EXTENSION}.tmp"));
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&temp)?);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (path, name) in &entries {
            z.start_file(name.as_str(), options)?;
            z.write_all(&std::fs::read(path)?)?;
        }
        z.finish()?;
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("cannot write the package: {e}"));
    }
    std::fs::rename(&temp, &target).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    Ok(target)
}

pub fn zip_names(package: &Path) -> Vec<String> {
    let Ok(file) = std::fs::File::open(package) else {
        return Vec::new();
    };
    let Ok(z) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    z.file_names().map(str::to_owned).collect::<Vec<_>>()
}

pub fn cmd_pack(root: &Path, out: Option<&Path>, build_first: bool) -> i32 {
    if build_first && !build_mod(root, false) {
        return 1;
    }
    let out = out.map(absolute);
    match pack(root, out.as_deref()) {
        Ok(target) => {
            let mut names = zip_names(&target);
            // Keep the order the zip was written in.
            names.dedup();
            println!(
                "packed {} ({} files: {})",
                target.display(),
                names.len(),
                names.join(", ")
            );
            if let Ok(h) = file_sha256(&root.join(WASM_FILE)) {
                println!("{WASM_FILE} sha256 = {h}");
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

const CONTENT_FOLDERS: &[&str] = &["assets", "ui", "theme", "locales"];

/// (mtime ns, size) of every watched file.
pub fn stamp(root: &Path) -> BTreeMap<String, (u128, u64)> {
    let mut files = vec![root.join(MANIFEST_FILE), root.join("Cargo.toml")];
    for folder in ["src", "shaders"].iter().chain(CONTENT_FOLDERS) {
        let base = root.join(folder);
        if base.is_dir() {
            files.extend(walk(&base).into_iter().filter(|p| p.is_file()));
        }
    }
    let mut out = BTreeMap::new();
    for p in files {
        let Ok(meta) = p.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let rel = rel_posix(root, &p);
        let first = rel.split('/').next().unwrap_or("");
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if matches!(ext, "rs" | "toml" | "wgsl") || CONTENT_FOLDERS.contains(&first) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            out.insert(rel, (mtime, meta.len()));
        }
    }
    out
}

pub fn cmd_watch(root: &Path, mods_dir: Option<&Path>, interval: f64, once: bool) -> i32 {
    let dest = mods_dir.map(absolute).unwrap_or_else(live_mods_dir);
    println!(
        "watching {}; packages go to {} (Ctrl-C to stop)",
        root.display(),
        dest.display()
    );
    let mut seen: Option<BTreeMap<String, (u128, u64)>> = None;
    let mut pending: Option<BTreeMap<String, (u128, u64)>> = None;
    loop {
        let now = stamp(root);
        // A change counts once the same stamp shows on two polls in a row (an editor may still be writing).
        if Some(&now) != seen.as_ref() && Some(&now) == pending.as_ref() {
            let empty = BTreeMap::new();
            let old = seen.as_ref().unwrap_or(&empty);
            let mut changed: Vec<&String> = now
                .keys()
                .chain(old.keys())
                .filter(|k| now.get(*k) != old.get(*k))
                .collect();
            changed.sort();
            changed.dedup();
            let shown: Vec<&str> = changed.iter().take(5).map(|s| s.as_str()).collect();
            println!("[{}] {} changed: {}", clock(), changed.len(), shown.join(", "));
            if build_mod(root, true) {
                match pack(root, Some(&dest)) {
                    Ok(out) => println!("  -> {}", out.display()),
                    Err(e) => eprintln!("{e}"),
                }
            }
            seen = Some(now.clone());
            if once {
                return 0;
            }
        }
        pending = Some(now);
        std::thread::sleep(Duration::from_secs_f64(interval));
    }
}

fn clock() -> String {
    utc_now()[11..19].to_owned()
}

/// `watch --interval`: a finite number of seconds, at least 0.1.
pub fn watch_interval(text: &str) -> Result<f64, String> {
    let value: f64 = text
        .trim()
        .parse()
        .map_err(|_| format!("{} is not a number of seconds", repr_str(text)))?;
    if !value.is_finite() || value < 0.1 {
        return Err(format!("{}: the interval must be at least 0.1 seconds", repr_str(text)));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn opts<'a>(
        template: &'a str,
        dir: &'a Path,
        license: Option<&'a str>,
        repository: Option<&'a str>,
    ) -> NewOptions<'a> {
        NewOptions {
            template,
            dir: Some(dir),
            license,
            repository,
            api: ApiSource::CratesIo,
        }
    }

    fn new_mod(template: &str) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("m");
        assert_eq!(cmd_new("Demo Mod", &opts(template, &root, Some("mit"), None)), 0);
        (d, root)
    }

    #[test]
    fn every_template_passes_check() {
        for t in TEMPLATES {
            let (_d, root) = new_mod(t);
            let errors = crate::check::validate_manifest(&root);
            assert!(errors.is_empty(), "{t}: {errors:?}");
            assert_eq!(read_id(&root), "demo-mod");
        }
    }

    #[test]
    fn wasm_template_pins_the_served_mod_api() {
        let (_d, root) = new_mod("wasm");
        let cargo = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("avenue-mod-api = \"0.0.1\""), "{cargo}");
        assert!(!cargo.contains("git ="));
        assert!(cargo.contains("license = \"MIT\""));
        assert!(root.join("LICENSE").is_file());
        let lib = fs::read_to_string(root.join("src/lib.rs")).unwrap();
        assert!(!lib.contains("@@"));
        assert!(lib.contains("avenue_mod_api::export!(Mod);"));
        let manifest = fs::read_to_string(root.join(MANIFEST_FILE)).unwrap();
        assert!(manifest.contains("api = \"1.1\""));
    }

    #[test]
    fn new_refuses_native_bad_names_and_full_folders() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(cmd_new("x", &opts("native", &d.path().join("a"), None, None)), 2);
        assert_eq!(cmd_new("!!!", &opts("wasm", &d.path().join("b"), None, None)), 2);
        assert_eq!(
            cmd_new("x", &opts("wasm", &d.path().join("c"), Some("Proprietary"), None)),
            2
        );
        assert_eq!(
            cmd_new("x", &opts("wasm", &d.path().join("c"), None, Some("http://x.com/a"))),
            2
        );
        fs::write(d.path().join("f"), "").unwrap();
        assert_eq!(cmd_new("x", &opts("wasm", d.path(), None, None)), 2);
    }

    #[test]
    fn pack_contents_and_hash_check() {
        let (_d, root) = new_mod("wasm");
        fs::write(root.join(WASM_FILE), b"\0asm\x01\0\0\0").unwrap();
        fs::write(root.join("assets/.hidden"), "secret").unwrap();
        fs::write(root.join("assets/old.citymod"), "x").unwrap();
        fs::create_dir_all(root.join("assets/sub")).unwrap();
        fs::write(root.join("assets/sub/b.dat"), "b").unwrap();
        fs::write(root.join("assets/a.dat"), "a").unwrap();
        let out = pack(&root, None).unwrap();
        assert_eq!(out.file_name().unwrap(), "demo-mod.citymod");
        assert_eq!(
            zip_names(&out),
            [
                "mod.toml",
                "mod.wasm",
                "shaders/example.wgsl",
                "assets/a.dat",
                "assets/sub/b.dat"
            ]
        );
        // A declared hash that does not match is refused, and build-time update fixes it.
        let manifest = fs::read_to_string(root.join(MANIFEST_FILE)).unwrap();
        let wrong = manifest.replace(
            "# sha256 = \"<64 lowercase hex digits>\"",
            &format!("sha256 = \"{}\"", "0".repeat(64)),
        );
        fs::write(root.join(MANIFEST_FILE), wrong).unwrap();
        assert!(pack(&root, None).unwrap_err().contains("hashes to"));
        let hash = file_sha256(&root.join(WASM_FILE)).unwrap();
        assert!(update_declared_sha256(&root, &hash).unwrap());
        assert!(!update_declared_sha256(&root, &hash).unwrap());
        assert_eq!(declared_wasm_sha256(&root).as_deref(), Some(hash.as_str()));
        assert!(pack(&root, None).is_ok());
    }

    #[test]
    fn pack_needs_the_wasm_and_a_valid_id() {
        let (_d, root) = new_mod("wasm");
        assert!(pack(&root, None).unwrap_err().contains("avenue mod build"));
        let (_d2, ui) = new_mod("ui");
        let out = pack(&ui, None).unwrap();
        let names = zip_names(&out);
        assert!(names.contains(&"ui/theme.toml".to_owned()), "{names:?}");
        assert!(!names.contains(&"mod.wasm".to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn pack_refuses_symlinks() {
        let (_d, root) = new_mod("content");
        std::os::unix::fs::symlink("/etc/hosts", root.join("assets/hosts")).unwrap();
        assert!(pack(&root, None).unwrap_err().contains("symbolic links"));
    }

    #[test]
    fn watch_interval_rule() {
        assert_eq!(watch_interval("0.5"), Ok(0.5));
        assert!(watch_interval("0").is_err());
        assert!(watch_interval("nan").is_err());
        assert!(watch_interval("x").is_err());
    }

    #[test]
    fn stamp_sees_sources_and_content() {
        let (_d, root) = new_mod("wasm");
        let s = stamp(&root);
        assert!(s.contains_key("src/lib.rs"));
        assert!(s.contains_key("mod.toml"));
        assert!(s.contains_key("assets/.keep"));
        assert!(!s.contains_key("tests/smoke.lua"));
    }
}
