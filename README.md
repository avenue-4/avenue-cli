# avenue: the Avenue 4 creator CLI

`avenue` scaffolds, checks, builds, packs, tests and publishes Avenue 4 mods. It is a single static Rust
binary (no Python, no OpenSSL).

## Install

macOS / Linux:

    curl -fsSL https://avenue4.dev/cli/install.sh | sh

Windows (PowerShell):

    irm https://avenue4.dev/cli/install.ps1 | iex

The scripts download `avenue-<target>.tar.gz` (`.zip` on Windows) from `https://avenue4.dev/cli/latest/`
(override with `AVENUE_CLI_BASE_URL`), verify its `.sha256`, and install to `~/.avenue/bin`
(`%LOCALAPPDATA%\Avenue\bin` on Windows; override with `AVENUE_INSTALL_DIR`). Add that folder to your `PATH`.

From source: `cargo install --path .` (the CLI is not on crates.io).

Code mods also need Rust and the wasm target: `rustup target add wasm32-unknown-unknown`.

## Usage

    avenue mod new "My Mod" --template wasm   # wasm (default), ui or content
    cd my-mod
    avenue mod check                          # validate mod.toml the way the game does
    avenue mod test --unit                    # cargo test against avenue_mod_api::testing
    avenue mod build                          # wasm32 release build -> mod.wasm (refreshes [wasm] sha256)
    avenue mod pack                           # <id>.citymod
    avenue mod watch                          # rebuild + repack into the live mods folder on every change

    avenue mod login                          # browser sign-in (OAuth + PKCE); --token <t>|- for CI/SSH
    avenue mod whoami                         # account, 2FA, GitHub, teams you can publish for
    avenue mod publish --dry-run              # every check, local and on the registry (first time: Creator terms)
    avenue mod publish --wait                 # compile locally, upload module + source; published at once
    avenue mod publish --owner <team-slug>    # a new mod owned by a team (or --owner personal)
    avenue mod logout

    avenue mod test --e2e --engine <checkout> # Lua scenarios on the headless game (or $AVENUE_ENGINE)
    avenue ui preview --engine <checkout> -- --scene city
    avenue self-update                        # this version, the latest, and install it (--check: only look)
    avenue --version

`check`, `pack` and `publish` take `--path <subdir>` for a mod inside a larger repository.

### Publishing

For a `wasm` mod, `avenue mod publish` compiles the module on your computer
(`cargo build --release --target wasm32-unknown-unknown --locked`) and uploads it with the source archive. The
registry scans the module, packs it with the source and publishes the version at once: nothing is built on the
server. `--wait` follows that short scan. The first publish (or `--dry-run`) of an account shows the Creator terms
and asks `[y/N]`; `--yes` accepts them.

### Updates

After a command, at a terminal, `avenue` says `Update available` when a newer release is out (checked at most once
a day; `AVENUE_UPDATE_CHECK=0` or `CI` turn it off). `avenue self-update` downloads it from the install scripts'
folder (`$AVENUE_CLI_BASE_URL`, default `https://avenue4.dev/cli/latest/`), checks its `.sha256` and replaces the
running binary. A release puts `VERSION` (one line, the version) in that folder next to the archives.

### Registry and credentials

The registry defaults to `https://mods.avenue4.dev` (`--registry` or `$AVENUE_REGISTRY`; `http://` only for
`localhost`). Logins are kept in `~/.config/avenue/credentials.json` (mode 0600; `$XDG_CONFIG_HOME` is honoured),
the same file the earlier Python CLI used, so existing logins keep working. `$AVENUE_API_TOKEN` is used in CI; it is
sent only to the public registry, a local one, or the one `$AVENUE_API_TOKEN_REGISTRY` names.

### Mod owner

`publish --owner personal|TEAM_SLUG` says who owns a mod published for the first time: your account or one of
the teams `avenue mod whoami` lists (the registry's `publish_teams`). It is sent as `owner` in the preflight and
in the upload. An existing mod keeps its owner; `--owner` never changes it. Without `--owner`, at a terminal and
without `-y`, the CLI asks when your account has a team to choose (Enter leaves it to the registry); otherwise
(CI, piped stdin, `-y`) nothing is asked and no `owner` is sent, so the registry decides exactly as before.

### Mod API dependency

New code mods depend on `avenue-mod-api` from crates.io. For engine development, `avenue mod new` takes
`--api-path <dir>` or `--api-git <url>` instead.

### Exit codes

0 ok; 1 a check, build or publish failed (or was aborted); 2 usage, setup or sign-in error.

## Development

    cargo test
    cargo clippy --all-targets
    cargo fmt --check
