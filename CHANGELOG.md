# Changelog

What's new in each version, for the people who use tizenctl. The release workflow copies a
version's section into its GitHub release notes.

<!--
Each version needs a "## X.Y.Z" heading that matches Cargo.toml exactly, or CI fails.
Keep each bullet on one line: GitHub shows a line break in release notes as a new line.
Use full URLs, because relative links don't work in release notes.
-->

## 0.8.0-beta.7

- **Pick the app's colour:** Settings has a new Appearance section. Keep following the Windows accent colour, choose one of eight presets, or set any hue with a slider. The hotkey indicator takes the same colour.

## 0.8.0-beta.6

Fixes for DDC/CI monitors:

- **Brightness after switching off and on:** many monitors forget a brightness set over DDC/CI and come back with the one from their own menu. The tray app now sets yours again once it notices that the monitor is back.
- **Ignored changes:** when a monitor doesn't take another colour preset or display mode, the app says so instead of just jumping back. Its own sRGB or HDR setting often locks them; on an AOC, set Picture → Color Space to Panel Native in the monitor's menu.
- **Display modes:** AOC's own modes have their names, such as FPS, RTS and Racing. Those of other makers are numbered ("Mode 11") instead of "0x0B".
- **Log:** it now has what each DDC/CI monitor says it supports, which helps when something doesn't work.

## 0.8.0-beta.5

- **Animations:** the tray panel now moves the way Material Design does. Switches slide, buttons ripple and tighten their corners when pressed, the line under the tabs glides, and pages slide in and out.
- **Sliders** glide to the new value when you click them, use a hotkey or change a synced monitor, and so do the bars of the hotkey indicator. While you drag one, it still follows the pointer exactly.
- **No animations:** turn off "Animation effects" in Windows' accessibility settings, and everything changes at once again.

## 0.8.0-beta.4

- **Update check on the main page:** after "Up to date", the version comes back by itself after 3 seconds.

## 0.8.0-beta.3

- **Check for updates from the main page:** click the version at the bottom. It says right there whether you are up to date, and turns into "Update" when there is a new version.
- **Double-clicking** "Check now" no longer starts the update it has just found.

## 0.8.0-beta.2

- **Screens that are off stay off:** while Windows has the screens off, the tray app no longer asks DDC/CI monitors and laptop screens anything, because some monitors wake up or flicker then. The schedule catches up when the screens come back on.
- **Rounder steps:** the hotkeys now change the brightness by 5 of 50 (10 of 100) in new installs. Settings files that already exist keep their step; to change it, edit `step` in the settings file.
- **Dimmed screens:** if the monitors follow Windows' displays, one you turned off yourself no longer comes back on after Windows only dimmed the screens.

## 0.8.0-beta.1

A smoother tray panel, from a full review of how it looks and works:

- **Steady sliders:** they no longer jump back and forth while you drag them. The handle follows the pointer smoothly, and stays put when you pick it up a little off its middle.
- **Quicker first change:** a slider you move right after opening the panel no longer waits for the monitors to be read first.
- **Updates in one place:** "Check now" turns into "Update" right where you clicked, and progress and errors show there too.
- **Scrolling** a long page with the wheel no longer changes the settings that pass under the pointer.
- **Refused changes** are explained next to the setting, and the message stays, for example when Energy Saving Solution locks the brightness.
- **You see what is happening:** a monitor says "Turning on…", "Turning off…" or "Restarting…" until it is done. Modes, inputs and mute respond at once.
- **Monitors that are off** have a "Turn on" button on the main page instead of a slider that does nothing.
- **Schedule:** moving a slider pauses it, and "Resume" is now right there on the main page.
- **Hotkeys** are listed in Settings, which also says when another app already uses them. The indicator has room for longer monitor names.
- **Calmer pages:** the tabs of a monitor's page stay where they are when you switch between them, and the panel no longer flashes when it changes size.
- **Back:** the mouse's back button goes back a page.

## 0.7.1

Fixes from a full review of the code, mostly for DDC/CI monitors and laptop screens:

- **After sleep or a resolution change:** the tray app picks up its connection to DDC/CI monitors again, instead of leaving them offline.
- **Quiet monitors stay listed:** a DDC/CI monitor that stops answering is shown as offline and keeps its name, instead of disappearing from the panel. Opening the panel or pressing Refresh looks for new ones too.
- **Missing controls:** a monitor whose list of controls couldn't be read at first gets them once it can be, and its brightness works in the meantime.
- **Samsung monitors are left alone** when you plug in another screen or open the laptop's lid. Before, that could cancel turning one on, or resume a paused schedule.
- **Schedule:** a monitor with a 0–100 scale gets the right brightness from the start.
- **Laptop screens** with only a few brightness levels no longer flicker between two of them while you drag the slider.
- **Start with Windows** stays off after an update if you turned it off.
- **Update channel:** switching it while a check is running checks the new channel right away.
- **Command line:** `setup` stops with an error when its input ends, instead of asking forever. `vcp` no longer reports a failure when a monitor goes quiet because you switched its input or turned it off. `color-tone 6500` now means 6500 K.
- **Changed name:** the display mode `StandardHigh` is now `StandardLow`, because it is the low power one.
- Libraries updated to their latest versions.

## 0.7.0

- **Ordinary monitors too:** monitors that answer DDC/CI now show up by themselves next to the Samsung ones, in the tray panel and on the command line. You get whatever the monitor offers: brightness, contrast, colour gains, colour presets, display modes, input, volume and power.
- **Laptop screens:** a laptop's own screen shows up while it is in use, and you can set its brightness.
- **Everything moves together:** sync, the hotkeys and the schedule work across all of them. Each monitor keeps its own scale (0–50 on Samsung, usually 0–100 on others), and tizenctl converts between them.
- **Rename or hide** one of these monitors or the laptop screen with a `[[ddc]]` entry in the config file.
- **New command:** `tizenctl vcp` reads a DDC/CI code, or writes one that tizenctl knows.

## 0.7.0-beta.1

- **Ordinary monitors too:** monitors that answer DDC/CI now show up by themselves next to the Samsung ones, in the tray panel and on the command line. You get whatever the monitor offers: brightness, contrast, colour gains, colour presets, display modes, input, volume and power.
- **Everything moves together:** sync, the hotkeys and the schedule work across all of them. Each monitor keeps its own scale (0–50 on Samsung, usually 0–100 on others), and tizenctl converts between them.
- **Rename or hide** one of these monitors with a `[[ddc]]` entry in the config file.
- **New command:** `tizenctl vcp` reads a DDC/CI code, or writes one that tizenctl knows.

## 0.6.0

- **New drawing engine:** the tray panel and the hotkey indicator are now drawn with [GPUI](https://gpui.rs). They look much the same, and the graphics card is only used while one of them is showing and for a short while after.
- **Better keyboard use:** Tab scrolls the control it reaches into view, and the slider you are on has a ring around its handle.
- **Checkable downloads:** every release file now has signed proof that it was built from this repository. Check one with `gh attestation verify <file> --repo W1nt3rR/tizenctl`.

## 0.5.0

Fixes from a full review of the code:

- **Standby:** a monitor in standby is shown as off. Sync, the hotkeys and the schedule leave it alone until it is on again.
- **Power:** turning a monitor on from two places at once no longer turns it straight back off.
- **Brightness steps** after changing the picture mode or input start from the new mode's brightness, not the old one's.
- **Schedule:** a very large sunrise or sunset offset in the config file can no longer crash the tray app.
- **Setup** only offers to pair a monitor again when it needs it.
- **Panel:** it adjusts when the display's scaling changes.

## 0.4.2

- **Fixed:** with fades turned on, the schedule's status showed the previous brightness instead of the one coming next.

## 0.4.1

- Libraries updated to their latest versions. Nothing changes in how tizenctl works.

## 0.4.0

- **New look:** the tray panel follows Material 3 design, takes its colours from your Windows accent colour, and matches light or dark mode. The hotkey indicator matches it, and the right-click menu follows dark mode.
- **A page for each monitor:** click a monitor's name for its picture settings, modes and input, and power.
- **Keyboard:** move between the controls with Tab.
- **Long pages** scroll when they are taller than the screen.

## 0.3.0

- **Everything is in the panel:** picture settings, modes, input and power for each monitor, plus new Settings and About pages. The right-click menu is down to Open, Settings, About and Exit.
- **Release channels:** choose stable, or beta to get new versions early. Switch in Settings or with `tizenctl update --channel`.

## 0.2.2

- The panel shows which version you are running.

## 0.2.1

- **Check for updates now** shows its result in the panel. Windows can hide the notification, which made it look as if nothing had happened.

## 0.2.0

- **Updates itself:** the tray app checks GitHub for a new version, tells you, and installs it with **Update and restart**. Every download is checked against the published checksums. On the command line, use `tizenctl update`.
- **Fixed:** extremely large brightness steps could wrap around and set the wrong brightness. The arithmetic behind the steps is now formally verified.

Versions 0.1.0 and 0.1.1 can't update themselves, so download a newer version by hand.

## 0.1.1

- **Config file:** the tray app never overwrites a file it couldn't read, and changes made by the tray app and the command line at the same time are both kept.
- **Waking up:** the monitors only turn on when you wake the PC, not when Windows wakes by itself for maintenance.
- **Power:** a power command is never sent twice after a network error, which could undo it.
- **Pairing:** while a monitor waits for you to press Allow, other commands say it is busy instead of getting in the way.
- **Schedule:** a change that didn't reach the monitor is tried again.

## 0.1.0

The first release: real backlight control for Samsung Tizen smart monitors, such as the Odyssey G70D, from Windows.

- **Tray app:** a brightness slider for each monitor, global hotkeys with an on-screen indicator, and the monitor's other picture settings.
- **Schedule:** brightness by time of day, or by sunrise and sunset.
- **Follows your PC:** the monitors can turn off and on with it.
- **Command-line tool:** `tizenctl` does the same from scripts, AutoHotkey, Stream Deck and the like.
