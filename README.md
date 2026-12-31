# Drop Pin Saves QoL

## Save whenever you like in GTA VI, and load it from the game's own Load menu

A quality-of-life mod for GTA VI on PC, so you don't have to rely on the autosave:

1. **Open the mod menu**, then **Save**, and pick **Save Now**.
2. The game saves into one of its **own 15 manual slots**.
3. **Load it like any other save**, from the game's normal Load menu.
4. **Take a step, and you're back where you saved**, with your gear. A dated copy of every save is kept.

A free, open-source [VIper](https://gitlab.com/viper-mods-group/viper) mod for story mode, game build 1.0.2.1.

## Features

**Saving**
- **Save Now:** uses the next empty slot. Or pick a slot from the list below it.
- **Numbered Load screen:** the game's own Load screen lists all 15 slots, also the empty ones, with the same numbers as the menu: "Save 1", "Save 2" and so on.
- **No accidents:** a slot that already has a save must be selected twice, and its old save is kept first.
- **A dated copy of every save**, in the `saved-games` folder next to the game. The times are UTC.
- **The autosave is left alone:** Save Now never writes to it.
- **It tells you** when the game refuses to save, and then nothing is copied.

**Loading**
- **Your things come back:** weapons, ammo, supplies, clothes and health. The mod only gives back what the
  game's save left out, and takes nothing away. Money is the game's own.
- **Back where you saved:** the game starts you at home. Take a step, and the mod puts you on the spot where you
  saved, on foot. A short message says what you have in the bank, so you can see that you went back.
- **Works for the autosave too:** the mod remembers where each autosave was made.
- **Teleport Only: Last Save**, or to any save made with the mod: on the menu's Load page. It only moves you. Your
  cash and story stay as they are; to get those back, load the save from the game's own Load menu.
- **Save Picker:** a small program that loads any kept save while the game is closed. It replaces the
  autosave with that save, and keeps the old autosave first.

## Controls

| | Xbox | PlayStation |
|---|---|---|
| Mod menu | R3 + D-pad down* | R3 + D-pad down* |

\* With the `viper.toml` from the download. Without it, the menu is View + D-pad down. You can also set a
keyboard key for `save_now` and `go_to_last_save` in that file.

## Install on LMB

This is the setup the mod was tested on. **Back up your saves first.**

1. Download `Drop-Pin-Saves-v0.2.8.zip` from this page's **Releases** and extract it.
2. Close the game.
3. Copy `viper_save_now.dll` into `%LOCALAPPDATA%\VIper\mods`. Create the folder if it isn't there.
4. Copy `LMB\lmb_throw_loader.dll` into the `mods` folder of your LMB folder, the one with `larp.exe`. It is
   the same file in all my mods, so you need it only once. **Replace it if you have one from before
   31 December 2026.**
5. Optional: copy `LMB\viper.toml` next to `larp.exe` for the R3 + D-pad down menu. If you already have that
   file, copy the lines over instead.
6. Optional: copy `LMB\Save Picker.exe` next to `larp.exe`.
7. Start the game.

To uninstall, close the game and delete `viper_save_now.dll`. Delete `lmb_throw_loader.dll` too if you don't
use any of my other mods. Your saves stay.

**Other runtimes** (Darner, VIctory, LARP and so on) are untested and will probably not work: the mod looks for
the saves where LMB keeps them.

**Nothing happens?** Look for `lmb_throw_loader.log` and `viper-save-now.log` in LMB's `mods` folder. If they
aren't there, check steps 3 and 4. When you report a problem, attach both.

Windows' Smart App Control can block mods like this one, because the files aren't signed. If it does, the mod doesn't
start. Windows then shows a notification, or you can look in Windows Security under App & browser control.

## Known limits

- This is an early version. Back up your saves before you use it.
- A save made with v0.1.0 may still double the weapons in your vehicle, once. Load it, then save again.
- You are only put back after you take a step on foot. If you get into a vehicle first, you stay where you are:
  get out and use Teleport Only: Last Save.
- If you save inside a guarded place, it can be empty and locked after loading. Drive away and come back, or save
  on the road outside.
- Saves made before installing the mod have no position or gear kept with them.
- The vehicle you sat in is not brought back: you are put back on foot. Only for a boat, a new one of the same model
  is put on the water near you.

## More of my mods

- [Headhunter VI](https://github.com/Anonymize242/headhunter-vi): Hitman's melee throw: snap to the head and throw
- [Outfit Swap VI](https://github.com/Anonymize242/outfit-swap-vi): take the clothes of someone who is down, and change on the fly
- [Phone Dialer VI](https://github.com/Anonymize242/phone-dialer-vi): a dial pad on the phone, with police, ambulance, fire and a mechanic
- [Call Vehicle VI](https://github.com/Anonymize242/call-vehicle-vi): have your vehicles brought to you, or put any vehicle next to you

## Building

    rustup target add x86_64-pc-windows-msvc
    cargo build --release --locked

Tests: `cargo test --lib --target <your host target>`. The LMB loader is in `lmb-loader`, the Save Picker in
`save-picker`.

## Licence

GPL-3.0-or-later. Built with [VIper](https://gitlab.com/viper-mods-group/viper).

No game files are included. Not affiliated with Rockstar Games or Take-Two Interactive.
