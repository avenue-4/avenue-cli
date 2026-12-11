-- tests/smoke.lua: the mod is on in a new city and the city runs. Lua 5.0 (no `#`, `%`, `0x` literals,
-- string.match, string.gmatch or select). `avenue mod test --lua` stages the mod in an isolated AVENUE_MODS and
-- runs this on the headless game.
local P = arg and arg.prelude
if not P then
  local s, n = string.gsub(arg and arg[0] or "", "[^/]*/[^/]*$", "lua/prelude.lua")
  P = s
  if n == 0 then P = "../lua/prelude.lua" end
end
dofile(P)
use("play")

main(function()
  case("@@id@@.smoke", function()
    if not play_new_city("Timbuktu", "small") then return end
    expect(in_city(), "no city is open")
    expect(months(1), "the date did not move with the mod on")
  end)
end)
