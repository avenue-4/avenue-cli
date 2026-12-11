# @@name@@

A HUD theme for Avenue: HTML and CSS, no code. When the mod is on, the game's HTML HUD loads the theme in `ui/`,
built on the default theme, and puts the part in `ui/panel.html` into the HUD's `panel` slot.

| file | what it is |
|---|---|
| `mod.toml` | the manifest: `kind = "content"`, the `ui` capability, `[ui] theme` |
| `ui/theme.toml` | the theme: what it stands on (`extends`), its stylesheets (`css`), its parts (`[[ui.fragment]]`) |
| `ui/tokens.css` | the theme's colours and sizes, as CSS custom properties |
| `ui/panel.css` | the look of the part, with two CSS keyframe animations |
| `ui/panel.html` | the part: markup and the HUD's template directives; no script, no fetch |

## Edit live

Run a game built with the HTML HUD (the `blitz-ui` feature) with `AVENUE_HTML_UI_DIR=<this folder>/ui`: the HUD
reloads the theme whenever a file in it changes.

## Check and pack

    avenue mod check          # mod.toml, as the game reads it
    avenue mod pack           # @@id@@.citymod: mod.toml and ui/

There is nothing to build. Drop the package into the mods folder (or keep `avenue mod watch` running) and turn
the mod on in the Mods screen.

@@license_block@@
