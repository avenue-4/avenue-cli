//! `mod test` and `ui preview`: the parts that need the game, run from an engine checkout.

use crate::check::validate_manifest;
use crate::project::{build_wasm, pack, read_id, read_kind};
use crate::util::*;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const ENGINE_ENV: &str = "AVENUE_ENGINE";
const UI_PREVIEW_CRATE: &str = "avenue-ui-blitz";

/// The engine checkout: `--engine`, else `$AVENUE_ENGINE`, holding `crates/<needs>`.
pub fn engine_dir(flag: Option<&Path>, needs: &str) -> Result<PathBuf, String> {
    let dir = flag
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os(ENGINE_ENV).filter(|v| !v.is_empty()).map(PathBuf::from))
        .ok_or_else(|| {
            format!(
                "this command runs the game from an engine checkout: pass --engine <path> or set {ENGINE_ENV}=<path> (a checkout with crates/{needs})"
            )
        })?;
    let dir = absolute(&dir);
    if !dir.join("crates").join(needs).is_dir() {
        return Err(format!(
            "{} is not an engine checkout: no crates/{needs} in it (--engine / {ENGINE_ENV})",
            dir.display()
        ));
    }
    Ok(dir)
}

fn lua_strip(src: &str) -> String {
    let b: Vec<char> = src.chars().collect();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let blank = |s: &[char], out: &mut String| {
        for c in s {
            out.push(if *c == '\n' { '\n' } else { ' ' });
        }
    };
    let long_end = |i: usize| -> Option<(usize, usize)> {
        // At '[': `[=*[` returns (level, index after opener).
        let mut j = i + 1;
        while j < n && b[j] == '=' {
            j += 1;
        }
        (j < n && b[j] == '[').then_some((j - i - 1, j + 1))
    };
    let find_close = |from: usize, level: usize| -> usize {
        let close: Vec<char> = std::iter::once(']')
            .chain(std::iter::repeat_n('=', level))
            .chain(std::iter::once(']'))
            .collect();
        (from..n)
            .find(|&k| b[k..].starts_with(&close))
            .map_or(n, |k| k + close.len())
    };
    let mut i = 0;
    while i < n {
        if b[i] == '-' && i + 1 < n && b[i + 1] == '-' {
            if i + 2 < n
                && b[i + 2] == '['
                && let Some((level, after)) = long_end(i + 2)
            {
                let end = find_close(after, level);
                blank(&b[i..end], &mut out);
                i = end;
            } else {
                while i < n && b[i] != '\n' {
                    i += 1;
                }
            }
            continue;
        }
        let c = b[i];
        if c == '"' || c == '\'' {
            let mut j = i + 1;
            while j < n && b[j] != c && b[j] != '\n' {
                j += if b[j] == '\\' { 2 } else { 1 };
            }
            out.push(c);
            out.extend(std::iter::repeat_n(' ', j.min(n).saturating_sub(i + 1)));
            out.push(c);
            i = j + 1;
            continue;
        }
        if c == '['
            && let Some((level, after)) = long_end(i)
        {
            let end = find_close(after, level);
            blank(&b[i..end], &mut out);
            i = end;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Lua 5.0 problems of a script (the embedded interpreter is 5.0), as `file:line: message`.
pub fn lua_problems(name: &str, src: &str) -> Vec<String> {
    let rules: [(&str, &str); 8] = [
        (r"\bgoto\b|::\s*\w+\s*::", "goto and labels are Lua 5.2"),
        (r"#", "the '#' length operator is Lua 5.1; use table.getn"),
        (r"%", "the '%' operator is Lua 5.1; use math.mod"),
        (
            r"\b0[xX][0-9a-fA-F]",
            "hex literals are Lua 5.1; use tonumber(\"..\", 16)",
        ),
        (
            r"\bstring\.(match|gmatch)\b|:(match|gmatch)\s*\(",
            "string.match and gmatch are Lua 5.1; use string.find / gfind",
        ),
        (r"\bselect\s*\(", "select is Lua 5.1; use arg"),
        (
            r"//|<<|>>|~\s*[\w(]|&|\|",
            "bitwise and integer-division operators are Lua 5.3",
        ),
        (r"\bunpack\s*\(\s*\.\.\.", "use `arg` for varargs"),
    ];
    let rules: Vec<(regex::Regex, &str)> = rules.iter().map(|(r, w)| (regex::Regex::new(r).unwrap(), *w)).collect();
    let mut problems = Vec::new();
    for (number, line) in lua_strip(src).lines().enumerate() {
        for (rule, why) in &rules {
            if rule.is_match(line) {
                problems.push(format!("{name}:{}: {why}", number + 1));
            }
        }
    }
    problems
}

fn find_lua_tests(mod_dir: &Path, only: Option<&str>) -> Vec<PathBuf> {
    let tests = mod_dir.join(TESTS_FOLDER);
    if let Some(only) = only {
        let cands = [
            PathBuf::from(only),
            mod_dir.join(only),
            tests.join(only),
            tests.join(format!("{only}.lua")),
        ];
        return cands
            .into_iter()
            .find(|c| c.is_file())
            .map(|c| absolute(&c))
            .into_iter()
            .collect();
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(&tests)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "lua") && p.is_file())
        .collect();
    out.sort();
    out
}

fn cargo_env(cmd: &mut Command) {
    if std::env::var_os("CARGO_BUILD_JOBS").is_none() {
        cmd.env("CARGO_BUILD_JOBS", "2");
    }
}

/// Packs the mod into `<work>/Mods`, turns it on and trusts it in `<work>/ModSettings/choices.toml`, and returns
/// the isolated environment.
fn stage_mod(mod_dir: &Path, work: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mods = work.join("Mods");
    let settings = work.join("ModSettings");
    std::fs::create_dir_all(&settings).map_err(|e| e.to_string())?;
    pack(mod_dir, Some(&mods))?;
    let id = read_id(mod_dir);
    let version = toml_key(&mod_dir.join(MANIFEST_FILE), "version", "");
    std::fs::write(
        settings.join("choices.toml"),
        format!("enabled = [\"{id}\"]\ntrusted = [\"{id}@{version}\"]\n"),
    )
    .map_err(|e| e.to_string())?;
    // Never the player's own folders.
    let real = absolute(&user_data_dir());
    for p in [&mods, &settings] {
        let p = absolute(p);
        if p.starts_with(&real) || real.starts_with(&p) {
            return Err(format!(
                "{} overlaps the player's data folder {}",
                p.display(),
                real.display()
            ));
        }
    }
    Ok(vec![(MODS_ENV.into(), mods), (SETTINGS_ENV.into(), settings)])
}

pub struct TestOptions<'a> {
    pub unit: bool,
    pub lua: Option<&'a str>,
    pub e2e: bool,
    pub no_build: bool,
    pub package: bool,
    pub offline: bool,
    pub keep_tmp: bool,
    pub tmp_dir: Option<&'a Path>,
    pub engine: Option<&'a Path>,
}

pub fn cmd_test(mod_dir: &Path, o: &TestOptions) -> i32 {
    if o.package && !o.e2e {
        eprintln!("--package goes with --e2e (`avenue mod test --e2e --package`)");
        return 2;
    }
    if o.package && o.no_build {
        eprintln!("--package always builds the module it packs; drop --no-build");
        return 2;
    }
    if (o.offline || o.keep_tmp || o.tmp_dir.is_some()) && !o.package {
        eprintln!("--offline, --keep-tmp and --tmp-dir go with --e2e --package");
        return 2;
    }
    let errors = validate_manifest(mod_dir);
    if !errors.is_empty() {
        eprintln!("{MANIFEST_FILE} has {} problem(s):", errors.len());
        for e in errors {
            eprintln!("  - {e}");
        }
        return 2;
    }
    println!("manifest ok: {}", read_id(mod_dir));
    let lua_only = o.lua.is_some();
    let filter = o.lua.filter(|l| !l.is_empty());
    let scripts = find_lua_tests(mod_dir, filter);
    let want_lua = lua_only || o.e2e || (!o.unit && !scripts.is_empty());
    if want_lua && scripts.is_empty() {
        eprintln!("no Lua test found ({})", filter.unwrap_or("tests/*.lua"));
        return 2;
    }
    // Find the engine before the unit tests, so a missing one fails fast.
    let engine = if want_lua {
        match engine_dir(o.engine, "av-test") {
            Ok(e) => Some(e),
            Err(e) => {
                eprintln!("{e}");
                eprintln!("(`avenue mod test --unit` runs the unit tests without the game)");
                return 2;
            }
        }
    } else {
        None
    };
    let has_cargo = mod_dir.join("Cargo.toml").is_file();
    if !lua_only && has_cargo {
        let mut cmd = Command::new("cargo");
        cmd.arg("test").current_dir(mod_dir);
        cargo_env(&mut cmd);
        if !cmd.status().is_ok_and(|s| s.success()) {
            eprintln!("the unit tests failed");
            return 1;
        }
        println!("PASS unit tests");
    } else if o.unit && !has_cargo {
        eprintln!("no Cargo.toml: no unit tests to run");
        return 2;
    }
    match engine {
        Some(engine) => run_lua(mod_dir, &scripts, &engine, o),
        None => 0,
    }
}

fn run_lua(mod_dir: &Path, scripts: &[PathBuf], engine: &Path, o: &TestOptions) -> i32 {
    let mut bad = false;
    for s in scripts {
        let src = String::from_utf8_lossy(&std::fs::read(s).unwrap_or_default()).into_owned();
        let name = s.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for p in lua_problems(&name, &src) {
            eprintln!("  {p}");
            bad = true;
        }
    }
    if bad {
        eprintln!("the Lua tests use syntax Lua 5.0 does not have");
        return 1;
    }
    let kind = read_kind(mod_dir);
    if o.package && kind != "wasm" {
        eprintln!("--package builds a wasm module; this mod's kind is {}", repr_str(&kind));
        return 2;
    }
    if kind == "wasm" {
        if o.package || !o.no_build {
            let locked = o.package && mod_dir.join("Cargo.lock").is_file();
            if build_wasm(mod_dir, false, locked, o.offline).is_none() {
                return 1;
            }
        }
        if !mod_dir.join(WASM_FILE).is_file() {
            eprintln!("no {WASM_FILE}; run `avenue mod build` or drop --no-build");
            return 2;
        }
    }
    if let Some(t) = o.tmp_dir {
        let _ = std::fs::create_dir_all(t);
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("avmod-test-");
    let work = match o.tmp_dir {
        Some(t) => builder.tempdir_in(t),
        None => builder.tempdir(),
    };
    let work = match work {
        Ok(w) => w,
        Err(e) => {
            eprintln!("cannot make a temporary folder: {e}");
            return 1;
        }
    };
    let env = match stage_mod(mod_dir, work.path()) {
        Ok(env) => env,
        Err(e) => {
            eprintln!("the run was refused: {e}");
            return 1;
        }
    };
    let mut failed = Vec::new();
    for script in scripts {
        let stem = script.file_stem().unwrap_or_default();
        let name = script.file_name().unwrap_or_default();
        let scen = work.path().join("scenarios").join(stem);
        if std::fs::create_dir_all(&scen)
            .and_then(|_| std::fs::copy(script, scen.join(name)))
            .is_err()
        {
            eprintln!("cannot stage {}", script.display());
            return 1;
        }
        let mut cmd = Command::new("cargo");
        cmd.args([
            "test",
            "--release",
            "-p",
            "av-test",
            "--test",
            "scenarios",
            "--",
            "--scenarios",
        ])
        .arg(&scen)
        .args(["--jobs", "1"])
        .current_dir(engine)
        .envs(env.iter().map(|(k, v)| (k, v)));
        let ok = cmd.status().is_ok_and(|s| s.success());
        let name = name.to_string_lossy();
        let suffix = if o.package { " (packaged)" } else { "" };
        println!("{} {name}{suffix}", if ok { "PASS" } else { "FAIL" });
        if !ok {
            failed.push(name.into_owned());
        }
    }
    if o.keep_tmp {
        println!("kept the run's folder {}", work.keep().display());
    }
    if !failed.is_empty() {
        eprintln!(
            "{} of {} Lua tests failed: {}",
            failed.len(),
            scripts.len(),
            failed.join(", ")
        );
        return 1;
    }
    0
}

/// `ui preview [args]`: the HUD preview renderer of the engine checkout.
pub fn cmd_ui_preview(engine: Option<&Path>, args: &[String]) -> i32 {
    let engine = match engine_dir(engine, UI_PREVIEW_CRATE) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let status = Command::new("cargo")
        .args(["run", "-p", UI_PREVIEW_CRATE, "--bin", "ui-preview", "--"])
        .args(args)
        .current_dir(engine)
        .status();
    match status {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("cannot run cargo: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_is_required_and_checked() {
        let _g = crate::registry::tests::ENV.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { std::env::remove_var(ENGINE_ENV) };
        assert!(engine_dir(None, "av-test").unwrap_err().contains("--engine"));
        let d = tempfile::tempdir().unwrap();
        assert!(
            engine_dir(Some(d.path()), "av-test")
                .unwrap_err()
                .contains("not an engine checkout")
        );
        std::fs::create_dir_all(d.path().join("crates/av-test")).unwrap();
        assert!(engine_dir(Some(d.path()), "av-test").is_ok());
        unsafe { std::env::set_var(ENGINE_ENV, d.path()) };
        assert!(engine_dir(None, "av-test").is_ok());
        unsafe { std::env::remove_var(ENGINE_ENV) };
    }

    #[test]
    fn lua50_rules_skip_strings_and_comments() {
        let src = "local a = \"#%\" -- 100% sure\n--[[ # ]]\nlocal n = #t\nlocal s = [[ % ]]\nx = y % 2\n";
        let p = lua_problems("t.lua", src);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].starts_with("t.lua:3:"));
        assert!(p[1].starts_with("t.lua:5:"));
    }
}
