//! `avenue`: the Avenue 4 creator CLI.

mod check;
mod engine;
mod project;
mod publish;
mod registry;
mod update;
mod util;

use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};
use util::*;

#[derive(Parser)]
#[command(name = "avenue", version, about = "Avenue 4 creator tools.")]
struct Cli {
    #[command(subcommand)]
    command: Top,
}

#[derive(Subcommand)]
enum Top {
    /// Creator CLI of a mod: new | check | test | build | pack | watch | login | logout | whoami | publish
    #[command(name = "mod", subcommand)]
    Mod(ModCmd),
    /// HUD tools of an engine checkout: preview
    #[command(subcommand)]
    Ui(UiCmd),
    /// The CLI itself: update
    #[command(name = "self", subcommand)]
    SelfCmd(SelfCmd),
    /// Show this version and the latest release, and install it when it is newer
    #[command(name = "self-update")]
    SelfUpdate(UpdateArgs),
}

#[derive(Args)]
struct UpdateArgs {
    /// Only show whether an update is available
    #[arg(long)]
    check: bool,
}

#[derive(Args)]
struct RegistryArg {
    /// The registry (default: $AVENUE_REGISTRY, else https://mods.avenue4.dev)
    #[arg(long)]
    registry: Option<String>,
}

#[derive(Args)]
struct PathArgs {
    /// The mod folder (default: the current one)
    #[arg(default_value = ".")]
    path: PathBuf,
    /// The mod's folder inside the repository the path names, relative with '/' and no '..'
    #[arg(long = "path", value_name = "SUBDIR")]
    subdir: Option<String>,
}

#[derive(Subcommand)]
enum ModCmd {
    /// Scaffold a mod from a template: wasm (default), ui or content
    New {
        name: String,
        /// wasm (a sandboxed code mod), ui (a HUD theme) or content (plugin files)
        #[arg(long, default_value = "wasm")]
        template: String,
        /// Folder to create (default: ./<id>)
        #[arg(long)]
        dir: Option<PathBuf>,
        /// An SPDX id, such as MIT (Cargo.toml license of a code mod; MIT also writes LICENSE)
        #[arg(long)]
        license: Option<String>,
        /// The public https:// source (optional link)
        #[arg(long)]
        repository: Option<String>,
        /// Engine development: take avenue-mod-api from this git repository instead of crates.io
        #[arg(long, value_name = "URL", conflicts_with = "api_path")]
        api_git: Option<String>,
        /// Engine development: take avenue-mod-api from this local checkout instead of crates.io
        #[arg(long, value_name = "DIR")]
        api_path: Option<PathBuf>,
    },
    /// Validate mod.toml and the files it declares (no build)
    Check(PathArgs),
    /// Check, cargo test the crate, then run tests/*.lua on the headless game (needs --engine)
    Test {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// The unit tests only (no game needed)
        #[arg(long)]
        unit: bool,
        /// The Lua tests only (all, or the one FILE)
        #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "FILE")]
        lua: Option<String>,
        /// Run the Lua tests as well as the unit tests
        #[arg(long)]
        e2e: bool,
        /// Do not build mod.wasm before the Lua tests
        #[arg(long)]
        no_build: bool,
        /// With --e2e: a fresh locked build packed into an isolated mods folder
        #[arg(long)]
        package: bool,
        /// With --package: build with cargo --offline
        #[arg(long)]
        offline: bool,
        /// With --package: keep the temporary folder
        #[arg(long)]
        keep_tmp: bool,
        /// With --package: where the temporary folder is made
        #[arg(long, value_name = "DIR")]
        tmp_dir: Option<PathBuf>,
        /// The engine checkout that runs the game (default: $AVENUE_ENGINE)
        #[arg(long, value_name = "PATH")]
        engine: Option<PathBuf>,
    },
    /// cargo build --target wasm32-unknown-unknown --release, copy to mod.wasm, refresh [wasm] sha256
    Build {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Zip mod.toml + mod.wasm + shaders/ + assets/ + ui/ + theme/ + locales/ into <id>.citymod
    Pack {
        #[command(flatten)]
        at: PathArgs,
        /// Folder for the package (default: the mod folder)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Build first
        #[arg(long)]
        build: bool,
    },
    /// Rebuild and repack into the live mods folder on every change
    Watch {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Where the package goes (default: $AVENUE_MODS or the per-OS mods folder)
        #[arg(long)]
        mods_dir: Option<PathBuf>,
        /// Seconds between polls (at least 0.1)
        #[arg(long, default_value = "0.5", value_parser = project::watch_interval)]
        interval: f64,
        /// Stop after the first rebuild
        #[arg(long)]
        once: bool,
    },
    /// Sign in to the registry (browser OAuth on this machine, or a personal API token)
    Login {
        #[command(flatten)]
        registry: RegistryArg,
        /// A personal API token ('-' reads it from stdin; default: $AVENUE_API_TOKEN)
        #[arg(long)]
        token: Option<String>,
        /// Print the sign-in address instead of opening a browser
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget the saved token of the registry
    Logout {
        #[command(flatten)]
        registry: RegistryArg,
    },
    /// Show the account the CLI is signed in as, its 2FA and its GitHub link
    Whoami {
        #[command(flatten)]
        registry: RegistryArg,
    },
    /// Compile the mod, upload the module with its source, and follow the registry's checks
    Publish {
        #[command(flatten)]
        at: PathArgs,
        /// Every check, local and on the registry, then stop
        #[arg(long)]
        dry_run: bool,
        /// An optional link to the public source page (default: `repository` in Cargo.toml)
        #[arg(long)]
        repo: Option<String>,
        #[command(flatten)]
        registry: RegistryArg,
        /// Publish without the confirmation prompt (on a first publish, this also accepts the Creator terms)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Follow the checks to their end (default: on at a terminal)
        #[arg(long, overrides_with = "no_wait")]
        wait: bool,
        /// Do not follow the checks
        #[arg(long)]
        no_wait: bool,
        /// Who owns the mod if it is new: personal or a team slug (an existing mod keeps its owner). Default:
        /// asked at a terminal when you belong to a team that can publish, else left to the registry
        #[arg(long, value_name = "personal|TEAM_SLUG", value_parser = publish::parse_owner)]
        owner: Option<String>,
    },
}

#[derive(Subcommand)]
enum UiCmd {
    /// Render the HUD to PNG files (cargo run -p avenue-ui-blitz --bin ui-preview) from an engine checkout
    Preview {
        /// The engine checkout (default: $AVENUE_ENGINE)
        #[arg(long, value_name = "PATH")]
        engine: Option<PathBuf>,
        /// Arguments for the renderer: --scene, --out, --width, --height, --theme, --watch, --serve
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum SelfCmd {
    /// Update the CLI to the latest release (same as `avenue self-update`)
    Update(UpdateArgs),
}

/// Why `--path` cannot name a folder inside the repository, or None.
fn subdir_problem(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        return Some("it is empty".into());
    }
    if value.contains('\\') {
        return Some("use '/' between folders".into());
    }
    let t = value.trim();
    if t.starts_with('/') || (t.len() >= 2 && t.as_bytes()[1] == b':' && t.as_bytes()[0].is_ascii_alphabetic()) {
        return Some("it must be relative to the repository".into());
    }
    let sent = normal_subdir(value);
    let parts: Vec<&str> = sent.split('/').collect();
    if parts.iter().any(|p| p.trim() == "..") {
        return Some("it must not contain '..'".into());
    }
    if sent.is_empty() {
        return Some("it names the repository itself; leave --path out".into());
    }
    if sent.len() > 255 {
        return Some("it is longer than 255 characters".into());
    }
    let rule = regex::Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9._-]{0,99}$").unwrap();
    parts.iter().find(|p| !rule.is_match(p)).map(|p| {
        format!(
            "the folder {} is not one the registry accepts: letters, digits, '_', '.' and '-', not starting with '.' or '-', at most 100 characters",
            repr_str(p)
        )
    })
}

fn normal_subdir(value: &str) -> String {
    value
        .trim()
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn git_root(folder: &Path) -> Option<PathBuf> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(folder)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()?;
    let top = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !top.is_empty()).then(|| absolute(Path::new(&top)))
}

/// The mod folder: with `--path`, that subfolder of the repository holding `path`; else `path` or the nearest
/// parent with a mod.toml (`find` true) or `path` itself.
fn mod_dir(path: &Path, subdir: Option<&str>, find: bool) -> Option<PathBuf> {
    let base = absolute(path);
    if let Some(sub) = subdir {
        let base = git_root(&base).unwrap_or(base);
        if let Some(why) = subdir_problem(sub) {
            eprintln!("--path {}: {why}", repr_str(sub));
            return None;
        }
        let folder = absolute(&base.join(normal_subdir(sub)));
        if !folder.starts_with(&base) {
            eprintln!("--path {}: it leaves the repository", repr_str(sub));
            return None;
        }
        if !folder.join(MANIFEST_FILE).is_file() {
            eprintln!("--path {}: no {MANIFEST_FILE} in {}", repr_str(sub), folder.display());
            return None;
        }
        return Some(folder);
    }
    if !find {
        return Some(base);
    }
    let root = find_root(&base);
    if root.is_none() {
        eprintln!(
            "no {MANIFEST_FILE} in {} or above it; run `avenue mod new <name>` first",
            path.display()
        );
    }
    root
}

fn cmd_check(root: &Path) -> i32 {
    let mut errors = check::validate_manifest(root);
    errors.extend(check::external_path_problems(root));
    if !errors.is_empty() {
        for e in &errors {
            eprintln!("  - {e}");
        }
        eprintln!("{}: {} problem(s)", root.join(MANIFEST_FILE).display(), errors.len());
        return 1;
    }
    println!("{}: ok", root.join(MANIFEST_FILE).display());
    if let Some(note) = check::lockfile_problem(root) {
        println!("  note (to publish): {note}");
    }
    0
}

fn run(cli: Cli) -> i32 {
    match cli.command {
        Top::SelfCmd(SelfCmd::Update(a)) | Top::SelfUpdate(a) => update::cmd_self_update(a.check),
        Top::Ui(UiCmd::Preview { engine, args }) => engine::cmd_ui_preview(engine.as_deref(), &args),
        Top::Mod(cmd) => match cmd {
            ModCmd::New {
                name,
                template,
                dir,
                license,
                repository,
                api_git,
                api_path,
            } => {
                let api = match (api_git, api_path) {
                    (Some(url), _) => project::ApiSource::Git(url),
                    (_, Some(p)) => project::ApiSource::Path(absolute(&p)),
                    _ => project::ApiSource::CratesIo,
                };
                project::cmd_new(
                    &name,
                    &project::NewOptions {
                        template: &template,
                        dir: dir.as_deref(),
                        license: license.as_deref(),
                        repository: repository.as_deref(),
                        api,
                    },
                )
            }
            ModCmd::Check(at) => match mod_dir(&at.path, at.subdir.as_deref(), false) {
                Some(root) => cmd_check(&root),
                None => 2,
            },
            ModCmd::Test {
                path,
                unit,
                lua,
                e2e,
                no_build,
                package,
                offline,
                keep_tmp,
                tmp_dir,
                engine,
            } => engine::cmd_test(
                &absolute(&path),
                &engine::TestOptions {
                    unit,
                    lua: lua.as_deref(),
                    e2e,
                    no_build,
                    package,
                    offline,
                    keep_tmp,
                    tmp_dir: tmp_dir.as_deref(),
                    engine: engine.as_deref(),
                },
            ),
            ModCmd::Build { path } => match mod_dir(&path, None, true) {
                Some(root) => project::cmd_build(&root),
                None => 2,
            },
            ModCmd::Pack { at, out, build } => match mod_dir(&at.path, at.subdir.as_deref(), true) {
                Some(root) => project::cmd_pack(&root, out.as_deref(), build),
                None => 2,
            },
            ModCmd::Watch {
                path,
                mods_dir,
                interval,
                once,
            } => match mod_dir(&path, None, true) {
                Some(root) => project::cmd_watch(&root, mods_dir.as_deref(), interval, once),
                None => 2,
            },
            ModCmd::Login {
                registry,
                token,
                no_browser,
            } => registry::cmd_login(registry.registry.as_deref(), token.as_deref(), no_browser),
            ModCmd::Logout { registry } => registry::cmd_logout(registry.registry.as_deref()),
            ModCmd::Whoami { registry } => registry::cmd_whoami(registry.registry.as_deref()),
            ModCmd::Publish {
                at,
                dry_run,
                repo,
                registry,
                yes,
                wait,
                no_wait,
                owner,
            } => match mod_dir(&at.path, at.subdir.as_deref(), true) {
                Some(root) => publish::cmd_publish(
                    &root,
                    &publish::Options {
                        registry: registry.registry.as_deref(),
                        repo: repo.as_deref(),
                        dry_run,
                        yes,
                        wait: if wait {
                            Some(true)
                        } else if no_wait {
                            Some(false)
                        } else {
                            None
                        },
                        owner: owner.as_deref(),
                    },
                ),
                None => 2,
            },
        },
    }
}

fn main() {
    update::clean_leftover();
    let cli = Cli::parse();
    let updating = matches!(cli.command, Top::SelfUpdate(_) | Top::SelfCmd(_));
    let code = run(cli);
    if !updating {
        update::notice();
    }
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subdir_rules() {
        assert_eq!(normal_subdir("./mods//orbit/"), "mods/orbit");
        assert!(subdir_problem("mods/orbit").is_none());
        for bad in ["", "a\\b", "/abs", "C:x", "a/../b", ".", "a/.hidden", "a/-x"] {
            assert!(subdir_problem(bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from(["avenue", "mod", "publish", "--dry-run", "-y", "--no-wait"]).unwrap();
        assert!(matches!(
            cli.command,
            Top::Mod(ModCmd::Publish {
                dry_run: true,
                yes: true,
                no_wait: true,
                ..
            })
        ));
        let cli = Cli::try_parse_from(["avenue", "mod", "publish", "--owner", "Personal"]).unwrap();
        assert!(
            matches!(cli.command, Top::Mod(ModCmd::Publish { ref owner, .. }) if owner.as_deref() == Some("personal"))
        );
        let cli = Cli::try_parse_from(["avenue", "mod", "publish", "--owner", "orbit-team"]).unwrap();
        assert!(
            matches!(cli.command, Top::Mod(ModCmd::Publish { ref owner, .. }) if owner.as_deref() == Some("orbit-team"))
        );
        let cli = Cli::try_parse_from(["avenue", "mod", "publish"]).unwrap();
        assert!(matches!(cli.command, Top::Mod(ModCmd::Publish { owner: None, .. })));
        assert!(Cli::try_parse_from(["avenue", "mod", "publish", "--owner", "bad slug"]).is_err());
        let cli = Cli::try_parse_from(["avenue", "ui", "preview", "--scene", "x"]).unwrap();
        assert!(matches!(cli.command, Top::Ui(UiCmd::Preview { ref args, .. }) if args == &["--scene", "x"]));
        assert!(Cli::try_parse_from(["avenue", "mod", "watch", "--interval", "0"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["avenue", "self-update", "--check"])
                .unwrap()
                .command,
            Top::SelfUpdate(UpdateArgs { check: true })
        ));
        assert!(matches!(
            Cli::try_parse_from(["avenue", "self", "update"]).unwrap().command,
            Top::SelfCmd(SelfCmd::Update(UpdateArgs { check: false }))
        ));
    }
}
