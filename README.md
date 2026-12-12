# tizenctl

[![Build](https://github.com/W1nt3rR/tizenctl/actions/workflows/build.yml/badge.svg)](https://github.com/W1nt3rR/tizenctl/actions/workflows/build.yml)
[![Latest release](https://img.shields.io/github/v/release/W1nt3rR/tizenctl)](https://github.com/W1nt3rR/tizenctl/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Real backlight control for Samsung Tizen smart monitors, such as the Odyssey G70D,
from Windows. It changes the monitor's own **Brightness** setting (the backlight),
not a dimming overlay.

These monitors ignore DDC/CI, so the usual tools (Twinkle Tray, Monitorian, ClickMonitorDDC)
can only fake it. They do run Samsung's local **IP Control** service (JSON-RPC over HTTPS
on port 1516), which can read and set the backlight on the same 0–50 scale as the
on-screen menu. tizenctl uses that.

Two programs:

- **`tizenctl-tray.exe`**: a tray icon with a slider panel, global hotkeys, an
  on-screen indicator, a time-of-day schedule, and optional power-following.
- **`tizenctl.exe`**: a command-line tool for scripts, AutoHotkey, Stream Deck and
  similar.

## Requirements

- Windows 10 or 11.
- The monitor connected to your network (Wi-Fi or Ethernet) on the same subnet as the PC.
- **IP Remote turned on** for each monitor:
  Settings › All Settings › Connection › Network › Expert Settings › **IP Remote** › On.

## Download

From the [latest release](https://github.com/W1nt3rR/tizenctl/releases/latest):

- **`tizenctl-<version>-x64-setup.exe`**: the installer.
  - Installs for your user only, with no admin prompt.
  - Adds a Start menu entry.
  - Optionally starts the tray app when you sign in, and adds `tizenctl` to PATH.
- **`tizenctl-<version>-x64-portable.zip`**: both programs in one folder, nothing installed.
- **`tizenctl-tray.exe`** / **`tizenctl.exe`**: each program on its own, portable.
  Keep them in the same folder if you use both, because the tray app runs `tizenctl.exe`
  for setup and pairing.

The binaries are not code-signed, so SmartScreen may warn the first time you run them.

## Setup

1. Install it, or unzip the portable version (see [Download](#download)).
2. Run `tizenctl setup`. It finds the monitors on your network, asks for a short name
   for each (for example `Left`, `Right`), and pairs them.
3. When the monitor shows an **Allow** prompt, press Allow with its remote or joystick
   within 60 seconds. The prompt only appears while a PC or HDMI input is on screen,
   not the Samsung Home screen.
4. Start `tizenctl-tray.exe`. For it to start at sign-in, use **Start with Windows** in its
   right-click menu, or run `tizenctl autostart on`.

A tip: give each monitor a fixed address (a DHCP reservation in your router). If a
monitor's address does change anyway, tizenctl finds it again by its device ID: the tray
app listens for it in the background, and `tizenctl discover --scan` searches the whole
subnet.

## Tray app

Everything is in the panel that opens when you **left-click** the sun icon. It follows
Google's Material 3 design: its colours come from your Windows accent colour, in light or
dark mode to match Windows.

- One brightness slider per monitor. **Sync brightness** moves them together. The version
  is at the bottom.
  - The mouse wheel works over any slider. The arrow keys and PageUp/PageDown work while
    the panel is open.
- Click a monitor's name for the rest of its settings:
  - **Picture:** contrast, sharpness, shadow detail, colour, tint, volume and mute.
  - **Mode and input:** picture mode, colour tone and input.
  - **Power:** power on, off and restart, and pairing the monitor again.
- The gear opens **Settings**:
  - Start with Windows, the schedule (on, off, pause), and turning the monitors off and on
    with the PC;
  - all monitors on or off;
  - update checks and the release channel (see [Updates](#updates));
  - finding and pairing monitors, the config file, the log, and **About**.
- **Keyboard:** Tab moves between controls, Enter or Space uses one, the arrow keys move a
  focused slider, and Esc goes back or closes the panel. Long pages scroll.

The **right-click** menu is short: Open, Settings, About and Exit, plus **Update to X and
restart** when an update is waiting.

**Hotkeys** default to `Ctrl+Alt+PageUp` / `Ctrl+Alt+PageDown`, changing brightness by 3 on
every monitor. Hold the keys to keep going. A small indicator shows the result.

The tray app reloads the config file automatically when you save it.

## Updates

The tray app checks this project's GitHub releases a minute after it starts and then
twice a day. When a new version is out:

1. A notification tells you once.
2. The panel shows a card, and the menu has **Update to X and restart**.
3. **Update and restart** downloads the new version and checks it against the release's
   `SHA256SUMS.txt`. Then it installs it where this copy is and reopens the tray app.

How it installs depends on how you got tizenctl:

- **Installer:** it runs the new installer without the wizard; only a progress window
  shows. It keeps your folder and options. An install for all users asks for
  administrator rights.
- **Portable folder or single exes:** it replaces `tizenctl.exe` and `tizenctl-tray.exe`
  in their folder. A running exe is moved aside (`*.old`, deleted later), never
  overwritten.

Turn automatic checks off in **Settings** (**Check for updates**), or with
`check_updates = false` in the config file. **Check now** works either way, and the panel
shows the result.

**Release channels** (Settings › Release channel, or `update_channel` in the config file):

- **Stable** (the default) gets finished releases only.
- **Beta** also gets pre-releases (`vX.Y.Z-beta.N`), so new features arrive sooner but are
  less tested. It always takes the newest release, so a beta copy also moves on to the
  next stable one.

Switching back from beta to stable never downgrades. You stay on the beta you have until
a newer stable release comes out.

From the command line, `tizenctl update --check` only checks, and `tizenctl update`
installs the new version the same way. Both follow the configured channel; add
`--channel beta` or `--channel stable` to override it once.

## Command line

```text
tizenctl b                     show brightness of every monitor
tizenctl b 30                  set brightness (0-50) on every monitor
tizenctl b 60%                 same, as a percentage
tizenctl -m Left b +5          brighter on one monitor  (also: up / down [step])
tizenctl status                power, input, picture mode and every setting
tizenctl get contrast          read one setting (or `get` for all)
tizenctl set tint -3           set any of: backlight contrast sharpness shadow color tint volume
tizenctl volume 20 | mute toggle
tizenctl power on|off|reboot|status
tizenctl input HDMI1           switch input (careful: switching away blanks your screen)
tizenctl picture-mode | color-tone [name]
tizenctl raw getTVStates       any IP Control method; '{"param":value}' as a second argument
tizenctl discover [--scan]     list Samsung devices on the network
tizenctl setup | pair | add NAME IP | remove NAME | list | probe [--modes]
tizenctl autostart on|off
tizenctl update [--check]      install the newest release (see Updates)
```

`-m` accepts names separated by commas (`-m Left,Right`); without it, commands act on
every monitor in parallel. `--json` gives machine-readable output. The exit code is 0 on
success, 1 if any monitor failed, and 2 on a usage or config error.

## Configuration

`%APPDATA%\tizenctl\config.toml` (`tizenctl config-path` prints it). The CLI and the tray
app share it.

```toml
[general]
step = 3                          # hotkey / up / down step
link = true                       # tray sliders move together
hotkey_up = "Ctrl+Alt+PageUp"     # modifiers: Ctrl Alt Shift Win; keys: PageUp, F1-F24, A-Z, Num+ ...
hotkey_down = "Ctrl+Alt+PageDown"
show_indicator = true
follow_power = "off"              # "off" | "sleep" | "display"
wake_on_lan = true
latitude = 51.5                   # only needed for sunrise/sunset entries
longitude = -0.1
check_updates = true              # tray app looks for new releases twice a day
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
monitors = ["Left"]               # optional; default is every monitor
```

The `[[monitor]]` entries are written by `setup`/`pair`. The access token is encrypted
with Windows DPAPI, so it only works for your Windows account on this PC. Monitor names
may use letters, digits, spaces, `-` and `_` (`all` is reserved).

If the file has an error, the tray app keeps running on what it last loaded and never
overwrites the file; fix the error and it reloads.

How the schedule behaves:

- When the tray app starts, or the PC wakes, the entry currently in force is applied.
- A manual change (slider or hotkey) pauses the schedule for that monitor until its next
  entry, so the schedule never fights you.

`follow_power`:

- `"sleep"` turns the monitors off when the PC sleeps and on when you wake it. A wake
  that Windows starts by itself (maintenance, a wake timer) leaves them off.
- `"display"` does that too, and also follows Windows turning the displays off and on.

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
| Colour tone | `colorToneControl` | settable: Standard, Cool, Warm1, Warm2. **Natural** reads as `"9"` and cannot be set over IP. |
| Picture mode | `pictureModeControl` | only `GamePC` while Game Mode is on |
| Power | `powerControl` | off works; on: see below |
| Input | `inputSourceControl` | readable; switching to an input with no source connected is refused (`-32002`) |
| Peak brightness | `peakBrightnessControl` | not available |

Power on, as measured:

- After `powerOff` the monitor may drop off the network for about 30 s, then rejoin in
  network standby.
- In standby it refuses `powerOn`, but the virtual remote's power key
  (`remoteKeyControl` / `power`) wakes it.
- `tizenctl power on` handles all of this: it waits for the monitor to rejoin, sending
  wake-on-LAN meanwhile.
- The power key toggles, so it is only sent after the monitor confirms it is off.

Other behaviour seen on the G70D:

- A brightness change takes about 0.1–0.2 s and shows no on-screen popup.
- Out-of-range values, and settings locked by the current mode, are refused with
  error `-32002`.
- When Energy Saving Solution is on, the monitor refuses backlight changes. The app tells
  you when that happens.

`tizenctl probe` lists what your firmware answers. `tizenctl probe --modes` also finds the
accepted picture modes and colour tones and saves them for the tray menu. It only tries
values when it can restore the current one afterwards.

## Troubleshooting

- **Monitor shows as offline or unreachable:**
  - Check the monitor is on and on the network.
  - Check IP Remote is on.
  - Check the PC can reach it: `tizenctl discover`. Guest Wi-Fi and client isolation block it.
- **"Pair it again":** each monitor keeps only **one** IP Control token. Pairing another
  app (BetterDisplay, Home Assistant and so on) signs tizenctl out. Use *Pair again…* in
  the menu, or `tizenctl pair -m NAME`.
- **No Allow prompt:** switch the monitor to the PC input (not Samsung Home) and pair again.
- **Brightness refused:** turn off Energy Saving Solution, or check whether the picture
  mode or HDR locks it.
- **Power on doesn't work:**
  - The monitor must still be on the network in standby. tizenctl waits up to 60 s for it
    to rejoin, sending wake-on-LAN meanwhile.
  - If it never answers, turn on **Power On with Mobile** (Expert Settings), which keeps
    the network up in standby.
- Log file: `%APPDATA%\tizenctl\tray.log`.

## Building

You need Rust with the MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`) and
the Visual Studio Build Tools.

```text
cargo build --release
cargo test
```

The binaries are in `target\release\`: `tizenctl.exe` and `tizenctl-tray.exe`.

Layout:

- `crates/levels`: the step and clamp arithmetic for setting values, formally verified
  (see below).
- `crates/core`: protocol, config, discovery and schedule (the library).
- `crates/cli`: the command-line tool.
- `crates/tray`: the tray app (pure Win32 + Direct2D, no GUI framework).
- `installer/tizenctl.iss`: the Inno Setup installer script.

### Formal verification

`crates/levels` computes every brightness step: `add` (saturating), `clamp` and `step`.
It is proven correct with [Anneal](https://github.com/google/anneal), Google's verifier
for Rust built on Lean 4. For every possible `i64` input:

- none of the three functions panics, hits undefined behaviour or loops;
- `add` returns `a + b` limited to the `i64` range;
- `clamp v lo hi` returns `v` limited to `lo..=hi` (when `lo <= hi`);
- `step c d lo hi` returns the exact sum `c + d` limited to `lo..=hi`, so a huge step
  can never wrap around (`tizenctl b +9223372036854775807` once set the backlight to 0).

The specification is [crates/levels/verify/Spec.lean](crates/levels/verify/Spec.lean) and
the proof is [crates/levels/verify/Proof.lean](crates/levels/verify/Proof.lean). Anneal is
alpha software that runs only on x86-64 Linux, so on Windows use WSL:

```text
cargo install --locked cargo-anneal@0.2.0-alpha.18
cargo anneal setup
cd crates/levels/verify
cargo anneal verify --request request.json
```

A passing run prints `crate_verified`. The proof covers the code as Anneal captures it
(unoptimised MIR, no overflow checks, on Linux). The arithmetic is plain `i64`, so it means
the same on Windows. The [Verify workflow](.github/workflows/verify.yml) re-checks the proof
whenever `crates/levels` changes. Keep that crate free of dependencies: Anneal does not
accept crates that have them.

### Releases

GitHub Actions ([.github/workflows/build.yml](.github/workflows/build.yml)) runs on every
push and pull request: it tests, builds, and attaches the binaries to the run.

To publish a release:

1. Set `version` under `[workspace.package]` in `Cargo.toml`, and commit.
2. Tag the commit and push the tag:

   ```text
   git tag v0.2.0
   git push origin v0.2.0
   ```

The workflow checks that the tag matches the version in `Cargo.toml`. It then builds the
installer, the portable exes and zip, and checksums, and publishes them as a GitHub release.

For a **beta**, use a pre-release version such as `0.3.0-beta.1` (also `alpha.N` or `rc.N`)
in `Cargo.toml` and tag `v0.3.0-beta.1`. The workflow publishes it as a GitHub
pre-release, which only copies on the beta channel update to. Versions sort as you'd
expect: `0.3.0-beta.1` < `0.3.0-beta.2` < `0.3.0-rc.1` < `0.3.0`.

The updater depends on that release: its tag, and the assets
`tizenctl-<version>-x64-setup.exe`, `tizenctl.exe`, `tizenctl-tray.exe` and
`SHA256SUMS.txt`. It reads releases without signing in, so the repository must be public.
Drafts are never offered.

## Security notes

- With IP Remote on, any device on your LAN can *ask* to pair. The on-screen Allow prompt
  is what stops it.
- The monitor uses a self-signed certificate. Normal validation is replaced by pinning
  that certificate's SHA-256.
  - Every G70D seen so far presents the **same** certificate. So the pin only stops the
    token being sent to something that isn't a Samsung IP Control endpoint.
- The protocol is undocumented, and a firmware update could change it.
- Updates come only from this repository's GitHub releases, over HTTPS with normal
  certificate validation. Every file is checked against the release's `SHA256SUMS.txt`.
  That catches a corrupted or swapped download, but not a compromised release: the
  binaries are not signed. The only data sent is a request for the latest release, with
  the user agent `tizenctl/<version>`.

## Credits

The protocol details come from community work:

- [ha-samsungtv-smart's IP Control reference](https://github.com/TheFab21/ha-samsungtv-smart/blob/master/IP_Control_Protocol_Reference.md)
- [BetterDisplay issue #5861](https://github.com/waydabber/BetterDisplay/issues/5861)
- [samsung-ip-brightness](https://github.com/CottTheWizard/samsung-ip-brightness)
- [samsung-display-mate](https://github.com/EthanPany/samsung-display-mate)
