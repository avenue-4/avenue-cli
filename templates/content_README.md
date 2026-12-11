# @@name@@

A content mod for Avenue: plugin files, no code.

Put the files in `assets/`: `.dat`, `.SC4Lot`, `.SC4Desc`, `.SC4Model` and the like, in sub-folders if you want.
When the mod is on, the game unpacks the package and reads its files like a Plugins folder: they add to or
override the game's resources, and the later of two mods wins a conflict.

    avenue mod check          # mod.toml, as the game reads it
    avenue mod pack           # @@id@@.citymod: mod.toml and assets/

There is nothing to build. Drop the package into the mods folder (or keep `avenue mod watch` running) and turn
the mod on in the Mods screen.

@@license_block@@
