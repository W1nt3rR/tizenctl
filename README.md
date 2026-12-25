<!-- markdownlint-disable MD033 MD041 -->
<div align="center">

<img src="docs/images/logo.svg" width="88" alt="">

# tizenctl

**Real backlight control for Samsung Tizen smart monitors, DDC/CI monitors and laptop screens, from Windows.**

[![Build](https://github.com/W1nt3rR/tizenctl/actions/workflows/build.yml/badge.svg)](https://github.com/W1nt3rR/tizenctl/actions/workflows/build.yml)
[![Verify](https://github.com/W1nt3rR/tizenctl/actions/workflows/verify.yml/badge.svg)](#formal-verification)
[![Latest release](https://img.shields.io/github/v/release/W1nt3rR/tizenctl)](https://github.com/W1nt3rR/tizenctl/releases/latest)
[![Windows 10 | 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4)](#requirements)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[**Download**](https://github.com/W1nt3rR/tizenctl/releases/latest) ·
[Quick start](#quick-start) ·
[Tray app](#tray-app) ·
[Command line](#command-line) ·
[DDC/CI monitors](#ddcci-monitors) ·
[Configuration](#configuration) ·
[Troubleshooting](#troubleshooting)

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/main-dark.png">
  <img src="docs/images/main-light.png" width="360" alt="The tizenctl panel: a brightness slider for each of two monitors, Left and Right, and a Sync brightness switch">
</picture>

</div>

<br>

Samsung's smart monitors, such as the **Odyssey G70D**, ignore DDC/CI. The usual tools
(Twinkle Tray, Monitorian, ClickMonitorDDC) can only fake dimming with an overlay. These
monitors do run Samsung's local **IP Control** service, though, which reads and sets the
monitor's own **Brightness** setting (the real backlight) on the same 0–50 scale as its
on-screen menu. tizenctl uses that.

Other monitors are controlled over **DDC/CI**, and a laptop's own screen through Windows,
so one app handles every screen on your desk, Samsung or not.

## Features

- **The real backlight**, not an overlay, and no on-screen popup on the monitor.
- **A tray panel** with a slider per monitor, which you can sync. It follows Material 3
  design, takes its colours from your Windows accent colour or one you pick, and matches light
  or dark mode. Its animations stop when **Animation effects** is off in Windows'
  accessibility settings.
- **Global hotkeys** with a small on-screen indicator.
- **A schedule** by time of day or sunrise and sunset, with gentle fades. A manual change
  pauses it until the next entry, so it never fights you.
- **Every other setting** the monitor exposes: contrast, sharpness, shadow detail, colour,
  tint, volume, mute, picture mode, colour tone, input and power.
- **DDC/CI monitors too:** monitors that answer DDC/CI show up by themselves, with whatever
  they offer: brightness, contrast, colour gains, colour presets, display modes, input,
  volume and power (see [DDC/CI monitors](#ddcci-monitors)).
- **Your laptop's own screen:** its brightness sits next to the others and follows the same
  sync, hotkeys and schedule (see [Laptop screens](#laptop-screens)).
- **Follows your PC:** the monitors turn off when it sleeps and on when you wake it.
- **A command-line tool** for scripts, AutoHotkey, Stream Deck and the like, with JSON
  output.
- **Updates itself** from GitHub releases, checked against published checksums, with
  stable and beta channels.
- **Native, with no runtime to install:** a 1 MB command-line tool and a 6 MB tray app.

<table>
  <tr>
    <td align="center" valign="top" width="25%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/picture-dark.png">
        <img src="docs/images/picture-light.png" width="200" alt="A monitor's Picture tab: sliders for contrast, sharpness, shadow detail, colour, tint and volume">
      </picture>
      <br><sub><b>Picture</b>: one monitor's settings</sub>
    </td>
    <td align="center" valign="top" width="25%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/modes-dark.png">
        <img src="docs/images/modes-light.png" width="200" alt="The Mode and input tab: chips for picture mode, colour tone and input">
      </picture>
      <br><sub><b>Mode and input</b></sub>
    </td>
    <td align="center" valign="top" width="25%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png">
        <img src="docs/images/settings-light.png" width="200" alt="The Settings page: start with Windows, schedule, power following and updates">
      </picture>
      <br><sub><b>Settings</b></sub>
    </td>
    <td align="center" valign="top" width="25%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/about-dark.png">
        <img src="docs/images/about-light.png" width="200" alt="The About page: version, update status, release notes and source code">
      </picture>
      <br><sub><b>About</b></sub>
    </td>
  </tr>
</table>

## Quick start

### Requirements

- Windows 10 or 11 (x64).
- The monitors on the same network and subnet as the PC, over Wi-Fi or Ethernet.
- **IP Remote** turned on for each monitor.

> [!IMPORTANT]
> To turn on IP Remote, go to the monitor's **Settings › All Settings › Connection ›
> Network › Expert Settings › IP Remote**. Without it, tizenctl can't find or control the
> monitor.

### Install and pair

1. Download the installer from the [latest release](https://github.com/W1nt3rR/tizenctl/releases/latest)
   and run it. Or unzip the portable version (see [Download](#download)).
2. Open **tizenctl - set up monitors** from the Start menu, or run `tizenctl setup`. It finds
   the monitors on your network, asks you to name each one (for example `Left` and
   `Right`), and pairs them.
3. When a monitor shows an **Allow** prompt, press Allow with its remote or joystick within
   60 seconds. The prompt only appears while a PC or HDMI input is on screen, not the
   Samsung Home screen.
4. Start **tizenctl** from the Start menu and click the sun icon in the tray. To start it
   when you sign in, turn on **Start with Windows** in its Settings, or run
   `tizenctl autostart on`.

> [!TIP]
> Give each monitor a fixed address (a DHCP reservation in your router). If an address
> changes anyway, tizenctl finds the monitor again by its device ID: the tray app watches
> for it in the background, and `tizenctl discover --scan` searches the whole subnet.

## Download

Everything is on the [latest release](https://github.com/W1nt3rR/tizenctl/releases/latest)
page.

| File | What it is |
| --- | --- |
| `tizenctl-<version>-x64-setup.exe` | **The installer** (recommended). Installs for your user by default, with no admin prompt. Adds Start menu entries, and can start the tray app at sign-in and add `tizenctl` to PATH. |
| `tizenctl-<version>-x64-portable.zip` | Both programs in one folder. Nothing is installed. |
| `tizenctl-tray.exe`, `tizenctl.exe` | Each program on its own. Keep them in the same folder if you use both: the tray app runs `tizenctl.exe` for setup and pairing. |

> [!NOTE]
> The programs aren't code-signed, so Windows SmartScreen may warn you the first time. Choose
> **More info › Run anyway**. To check that a file was built by this repository's release
> workflow, use the [GitHub CLI](https://cli.github.com/):
> `gh attestation verify <file> --repo W1nt3rR/tizenctl`.

## Tray app

**Left-click** the sun icon to open the panel:

- **Main page:** a brightness slider per monitor. **Sync brightness** moves them together. A
  monitor that is off has a **Turn on** button instead. The bottom line shows the schedule or
  hotkeys and the version. Moving a slider pauses the schedule until its next change;
  **Resume** there takes it up again. Click the version to check for updates.
- **A monitor's page** opens when you click its name:
  - **Picture:** contrast, sharpness, shadow detail, colour, tint, volume and mute.
  - **Mode and input:** picture mode, colour tone and input.
  - **Power:** turn it on, off or restart it, and pair it again.
  - A DDC/CI monitor's page shows what that monitor offers instead (see
    [DDC/CI monitors](#ddcci-monitors)).
  - A laptop's own screen has no page: brightness is all it has.
- **Settings** (the gear):
  - start with Windows, the hotkeys, the schedule, and turning the monitors off and on with
    the PC;
  - the app's colour: the Windows accent colour, a preset, or any hue;
  - all monitors on or off;
  - update checks and the release channel (see [Updates](#updates));
  - finding and pairing monitors, the settings file, the log, and **About**.

**Right-click** the icon for a short menu: Open, Settings, About and Exit, plus **Update to
X and restart** when an update is waiting.

| Keys | What they do |
| --- | --- |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>PgUp</kbd> / <kbd>PgDn</kbd> | Brightness up or down by 10% (5 of 50, 10 of 100) on every monitor, from anywhere. Hold to keep going. |
| <kbd>↑</kbd> <kbd>↓</kbd> and <kbd>PgUp</kbd> <kbd>PgDn</kbd> | In the panel: brightness up or down by 1, or by the step. |
| <kbd>Tab</kbd>, then <kbd>Enter</kbd> or <kbd>Space</kbd> | Move between controls, and use one. The arrow keys move the slider you last clicked or moved to. |
| <kbd>Esc</kbd>, or the mouse's back button | Go back. <kbd>Esc</kbd> on the main page closes the panel. |
| Mouse wheel | Over a slider, moves it. Elsewhere on the main page, moves every monitor. A page too long for the panel scrolls instead (on the main page, except over a slider). |

The hotkeys and the step can be changed in the [settings file](#configuration). The tray
app reloads it when you save it.

## Command line

```text
tizenctl b                     show the brightness of every monitor
tizenctl b 60%                 brightness to 60% on every monitor
tizenctl b 30                  brightness 30 on each monitor's own scale (Samsung: 0-50)
tizenctl -m Left b +5          brighter on one monitor  (also: up / down [step])

tizenctl status                power, input, picture mode and every setting
tizenctl get contrast          read one setting (or `get` for all)
tizenctl set tint -3           set any of: backlight contrast sharpness shadow color tint volume
tizenctl volume 20 | mute toggle
tizenctl power on|off|reboot|status
tizenctl input HDMI1           switch input (careful: switching away blanks your screen)
tizenctl picture-mode | color-tone [name]
tizenctl raw getTVStates       any IP Control method; '{"param":value}' as a second argument
tizenctl vcp 10 [value]        read any DDC/CI VCP code (hex), or write one tizenctl knows

tizenctl discover [--scan]     list Samsung devices on the network
tizenctl setup | pair | add NAME IP | remove NAME   Samsung monitors
tizenctl list | probe [--modes]                     every monitor, DDC/CI ones and laptop screens too
tizenctl autostart on|off
tizenctl update [--check]      install the newest release (see Updates)
```

- `-m` takes names separated by commas (`-m Left,Right`). Without it, commands act on every
  monitor in parallel.
- `--json` gives machine-readable output.
- The exit code is 0 on success, 1 if any monitor failed, and 2 for a usage or config error.

## Configuration

The settings file is `%APPDATA%\tizenctl\config.toml`; `tizenctl config-path` prints it.
The command line and the tray app share it.

```toml
[general]
step = 5                          # hotkey / up / down step, on the 0-50 scale
link = true                       # Sync brightness in the tray app
hotkey_up = "Ctrl+Alt+PageUp"     # modifiers: Ctrl Alt Shift Win; keys: PageUp, F1-F24, A-Z, Num+ ...
hotkey_down = "Ctrl+Alt+PageDown"
show_indicator = true
hue = 255                         # the tray app's colour, 0-359; leave it out to use the Windows accent colour
follow_power = "off"              # "off" | "sleep" | "display"
wake_on_lan = true
latitude = 51.5                   # only needed for sunrise/sunset entries
longitude = -0.1
check_updates = true              # the tray app looks for new releases twice a day
update_channel = "stable"         # "stable" or "beta" (pre-releases too)

[schedule]
enabled = true
fade_minutes = 20                 # glide from the previous value instead of jumping

[[schedule.entry]]
at = "sunrise+30m"
backlight = 45

[[schedule.entry]]
at = "sunset-30m"
backlight = 25

[[schedule.entry]]
at = "23:00"
backlight = 10
monitors = ["Left"]               # optional; the default is every monitor

[[ddc]]                           # optional: rename or hide a DDC/CI monitor or laptop screen
id = "DEL41B8#5&1a2b3c&0&UID4353" # from `tizenctl list`
name = "Desk"
hide = false
```

- The `[[monitor]]` entries are written by `setup` and `pair`. Each access token is
  encrypted with Windows DPAPI, so it only works for your Windows account on this PC.
- Monitor names may use letters, digits, spaces, `-` and `_`. `all` is reserved.
- `step` and the schedule's `backlight` are on Samsung's 0–50 scale. Any other monitor gets
  the same share of its own scale, so `backlight = 25` is half brightness on every monitor.
- If the file has an error, the tray app keeps running on what it last loaded and never
  overwrites the file. Fix the error and it reloads.

**The schedule:** when the tray app starts or the PC wakes, the entry in force is applied.
A manual change (a slider or a hotkey) pauses the schedule for that monitor until its next
entry.

**`follow_power`:**

- `"sleep"` turns the monitors off when the PC sleeps and on when you wake it. A wake that
  Windows starts by itself (maintenance, a wake timer) leaves them off.
- `"display"` does the same, and also follows Windows turning the displays off and on.

## DDC/CI monitors

Most monitors that aren't Samsung smart monitors can be controlled over **DDC/CI**, through
the video cable. tizenctl finds them by itself: in the tray app they appear under the Samsung
monitors, and the command line includes them in `list`, `status` and every other command.

- They are named after their model (`DELL U2723QE`, `DELL U2723QE 2` for a second one). To
  rename one, or hide one you control some other way, add a [`[[ddc]]`
  entry](#configuration) with the id from `tizenctl list`. Two of the same model are best
  given names of their own: with one unplugged, the other is the first one.
- One that stops answering, because it is off or asleep, stays in the tray app as
  **Offline** and comes back by itself.
- While Windows has the screens off, the tray app doesn't ask them anything, because some
  monitors wake up or flicker then. The schedule catches up when the screens come back on.
- Each shows the settings it lists: brightness, contrast, sharpness, saturation, hue, red,
  green and blue gain and black level, volume and mute, plus its **colour presets** (sRGB,
  6500 K, User 1…), **display modes** and **inputs** on its *Mode and input* tab.
- Many monitors forget a brightness set over DDC/CI when they are switched off, and come
  back with the one from their own menu. While it runs, the tray app sets it again once it
  notices that the monitor is back, usually within seconds.
- DDC/CI can't tell what a monitor calls its own display modes. AOC's have their names
  (FPS, RTS, Racing…); other makers' own modes are numbered (**Mode 11**).
- A monitor can lock its colour preset and display mode while it is set to sRGB or HDR in its
  own menu. It then ignores a change, and the app says so. On an AOC, set *Picture → Color
  Space* to *Panel Native*.
- Each keeps **its own scale**, usually 0–100, as in its on-screen menu. Sync brightness,
  the hotkeys and the schedule move it by the same share as the Samsung monitors.
- **Power** off and on is offered when the monitor lists it. Many monitors stop answering
  DDC/CI once off, so they may only come back with their power button. For the same
  reason, turning monitors off and on with the PC leaves DDC/CI monitors to Windows.
- tizenctl only writes the settings above. Codes such as factory reset are never sent.

> [!NOTE]
> If a monitor doesn't appear, turn on **DDC/CI** in its on-screen menu. Some docks and
> adapters don't pass DDC/CI through. Samsung smart monitors such as the Odyssey G70D ignore
> it; they use IP Control instead.

### Laptop screens

A laptop's own screen doesn't answer DDC/CI, so tizenctl sets its brightness through Windows,
like the brightness keys and Windows' own slider do. It appears by itself as **Laptop screen**
while it is in use, and goes away while the lid is closed.

- It only has **brightness**, on a 0–100 scale. Sync brightness, the hotkeys and the schedule
  move it with the others. Commands it can't do, such as `tizenctl set contrast 40`, skip it
  unless you name it with `-m`.
- To rename it, or to leave it out altogether, add a [`[[ddc]]` entry](#configuration) with
  its id from `tizenctl list`.

## Updates

The tray app checks this project's GitHub releases a minute after it starts, then twice a
day. When a new version is out:

1. A notification tells you once.
2. The panel shows a card with **Update and restart**, and the menu gets **Update to X and
   restart**.
3. It downloads the new version, checks every file against the release's `SHA256SUMS.txt`,
   installs it where your copy is, and reopens the tray app.

| You installed with | How it updates |
| --- | --- |
| The installer | Runs the new installer without the wizard (only a progress window shows), keeping your folder and options. An install for all users asks for administrator rights. |
| The portable zip or single exes | Replaces `tizenctl.exe` and `tizenctl-tray.exe` in their folder. A running exe is moved aside (`*.old`, deleted later), never overwritten. |

**Release channels** (Settings › Release channel, or `update_channel`):

| Channel | Gets |
| --- | --- |
| **Stable** (default) | Finished releases only. |
| **Beta** | Pre-releases too (`vX.Y.Z-beta.N`): new features sooner, less tested. It always takes the newest release, so it moves on to the next stable one too. |

Switching from beta back to stable never downgrades: you stay on your beta until a newer
stable release comes out.

Automatic checks can be turned off in Settings, or with `check_updates = false`. **Check
now**, in Settings and About, works either way, and turns into **Update** when there is a new
version. So does the version at the bottom of the main page. From the command line, `tizenctl update --check` only checks and
`tizenctl update` installs; add `--channel beta` or `--channel stable` to override the
channel once.

## What the Odyssey G70D supports

Measured on two LS32DG702EUXDU monitors (firmware T-PTMLDWWC-0090-2131.1):

| Setting | Method | Range / values |
| --- | --- | --- |
| Brightness (backlight) | `backlightControl` | 0–50 (same as the OSD) |
| Contrast | `contrastControl` | 0–50 |
| Sharpness | `sharpnessControl` | 0–20 |
| Shadow detail | `brightnessControl` | −5–5 |
| Colour | `colorControl` | 0–50 |
| Tint | `tintControl` | −15–15 |
| Volume | `directVolumeControl` | 0–100 |
| Mute | `muteControl` | on / off |
| Colour tone | `colorToneControl` | settable: Standard, Cool, Warm1, Warm2. **Natural** reads as `"9"` and can't be set over IP. |
| Picture mode | `pictureModeControl` | only `GamePC` while Game Mode is on |
| Power | `powerControl` | off works; for on, see below |
| Input | `inputSourceControl` | readable; switching to an input with nothing connected is refused (`-32002`) |
| Peak brightness | `peakBrightnessControl` | not available |

- A brightness change takes about 0.1–0.2 s.
- Out-of-range values, and settings locked by the current mode, are refused with error
  `-32002`.
- While **Energy Saving Solution** is on, the monitor refuses backlight changes. tizenctl
  tells you when that happens.

<details>
<summary><b>How powering on works</b></summary>

<br>

- After `powerOff` the monitor may drop off the network for about 30 s, then rejoin in
  network standby.
- In standby it refuses `powerOn`, but the virtual remote's power key
  (`remoteKeyControl` / `power`) wakes it.
- `tizenctl power on` handles all of this: it waits for the monitor to rejoin, sending
  wake-on-LAN meanwhile.
- The power key toggles, so it is only sent after the monitor confirms it is off.

</details>

Other models may differ. `tizenctl probe` lists what your firmware answers, and
`tizenctl probe --modes` also finds the picture modes and colour tones it accepts and saves
them for the panel. It only tries a value when it can restore the current one afterwards.

## Troubleshooting

<details>
<summary><b>A monitor shows as offline or unreachable</b></summary>

<br>

- Check the monitor is on and connected to the network.
- Check IP Remote is on (see [Requirements](#requirements)).
- Check the PC can reach it: run `tizenctl discover`. Guest Wi-Fi and client isolation block
  it.

</details>

<details>
<summary><b>A monitor needs pairing</b></summary>

<br>

Each monitor keeps only **one** IP Control token, so pairing another app with it
(BetterDisplay, Home Assistant and so on) signs tizenctl out. Click **Pair** on the
monitor's row in the panel, or run `tizenctl pair -m NAME`.

</details>

<details>
<summary><b>No Allow prompt appears when pairing</b></summary>

<br>

Switch the monitor to the PC's input (not Samsung Home), then pair again.

</details>

<details>
<summary><b>Brightness changes are refused</b></summary>

<br>

The panel says so under the slider. Turn off **Energy Saving Solution**, or check whether the
picture mode or HDR locks brightness.

</details>

<details>
<summary><b>Power on doesn't work</b></summary>

<br>

- The monitor must still be on the network in standby. tizenctl waits up to 60 s for it to
  rejoin, sending wake-on-LAN meanwhile.
- If it never answers, turn on **Power On with Mobile** (in Expert Settings), which keeps
  the network up in standby.

</details>

The tray app's log is `%APPDATA%\tizenctl\tray.log` (Settings › Open the log).

## Security and privacy

- With IP Remote on, any device on your network can *ask* to pair. The Allow prompt on the
  monitor is what stops it.
- The monitor uses a self-signed certificate, so tizenctl pins its SHA-256 instead of the
  usual validation. Every G70D seen so far presents the **same** certificate, so the pin only
  stops the token from being sent to something that isn't a Samsung IP Control endpoint.
- The protocol is undocumented, and a firmware update could change it.
- Updates come only from this repository's GitHub releases, over HTTPS with normal
  certificate validation, and every file is checked against the release's `SHA256SUMS.txt`.
  That catches a corrupted or swapped download, but not a compromised release: the binaries
  aren't signed. The only data sent is a request for the latest release, with the user agent
  `tizenctl/<version>`.

## Building from source

You need Rust 1.100 or newer with the MSVC toolchain
(`rustup default stable-x86_64-pc-windows-msvc`) and the Visual Studio Build Tools.

```text
cargo build --release
cargo test
```

The programs end up in `target\release\`.

| Path | What it is |
| --- | --- |
| `crates/levels` | The step and clamp arithmetic for setting values, formally verified (below). |
| `crates/core` | The library: IP Control, DDC/CI and laptop screens, config, discovery, schedule and updates. |
| `crates/cli` | The command-line tool. |
| `crates/tray` | The tray app: Win32 for the tray icon, hotkeys and power events; [GPUI](https://gpui.rs) for the panel. |
| `installer/tizenctl.iss` | The Inno Setup installer script. |

### Formal verification

`crates/levels` computes every brightness step: `add` (saturating), `clamp` and `step`. It
is proven correct with [Anneal](https://github.com/google/anneal), Google's verifier for
Rust built on Lean 4. For every possible `i64` input:

- none of the three functions panics, hits undefined behaviour or loops;
- `add` returns `a + b` limited to the `i64` range;
- `clamp v lo hi` returns `v` limited to `lo..=hi` (when `lo <= hi`);
- `step c d lo hi` returns the exact sum `c + d` limited to `lo..=hi`, so a huge step can
  never wrap around (`tizenctl b +9223372036854775807` once set the backlight to 0).

The specification is [Spec.lean](crates/levels/verify/Spec.lean) and the proof is
[Proof.lean](crates/levels/verify/Proof.lean). The [Verify workflow](.github/workflows/verify.yml)
checks the proof again whenever `crates/levels` changes.

<details>
<summary><b>Running the proof yourself</b></summary>

<br>

Anneal is alpha software that runs only on x86-64 Linux, so on Windows use WSL:

```text
cargo install --locked cargo-anneal@0.2.0-alpha.18
cargo anneal setup
cd crates/levels/verify
cargo anneal verify --request request.json
```

A passing run prints `crate_verified`. The proof covers the code as Anneal captures it
(unoptimised MIR, no overflow checks, on Linux). The arithmetic is plain `i64`, so it means
the same on Windows. Keep the crate free of dependencies: Anneal doesn't accept crates that
have them.

</details>

### Releases

GitHub Actions ([build.yml](.github/workflows/build.yml)) tests and builds every push and
pull request, and attaches the binaries to the run.

<details>
<summary><b>Publishing a release</b></summary>

<br>

1. Set `version` under `[workspace.package]` in `Cargo.toml`, say what's new under a
   `## 1.2.3` heading in [CHANGELOG.md](CHANGELOG.md), and commit.
2. Tag the commit and push the tag:

   ```text
   git tag v1.2.3
   git push origin v1.2.3
   ```

The workflow checks that the tag matches the version in `Cargo.toml`, and that the changelog
has a section for it, which opens the release notes. It then builds the
installer, the portable exes and zip, and the checksums. A separate job, the only one that
can write to the repository, checks the files against the checksums, records signed build
provenance for each, and publishes them as a GitHub release.

For a **beta**, use a pre-release version such as `1.3.0-beta.1` (or `alpha.N`, `rc.N`) and
tag `v1.3.0-beta.1`. The workflow publishes it as a GitHub pre-release, which only copies on
the beta channel take. Versions sort as you'd expect:
`1.3.0-beta.1` < `1.3.0-beta.2` < `1.3.0-rc.1` < `1.3.0`.

The updater depends on the release's tag and on its assets `tizenctl-<version>-x64-setup.exe`,
`tizenctl.exe`, `tizenctl-tray.exe` and `SHA256SUMS.txt`. It reads releases without signing
in, so the repository must be public. Drafts are never offered.

</details>

## Made with the help of AI

tizenctl was made with the help of AI. Much of its code, documentation and design was
written with [Claude Code](https://claude.com/product/claude-code), Anthropic's AI coding
assistant, under the author's direction. The protocol behaviour described here was measured
on real Odyssey G70D monitors, and the brightness arithmetic is
[formally verified](#formal-verification). If something looks wrong, please
[open an issue](https://github.com/W1nt3rR/tizenctl/issues).

## Credits

The protocol details come from community work:

- [ha-samsungtv-smart's IP Control reference](https://github.com/TheFab21/ha-samsungtv-smart/blob/master/IP_Control_Protocol_Reference.md)
- [BetterDisplay issue #5861](https://github.com/waydabber/BetterDisplay/issues/5861)
- [samsung-ip-brightness](https://github.com/CottTheWizard/samsung-ip-brightness)
- [samsung-display-mate](https://github.com/EthanPany/samsung-display-mate)

## License

[MIT](LICENSE)
