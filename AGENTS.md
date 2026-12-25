# AGENTS.md

Guide for coding agents (and people) working on **tizenctl**. It controls the real
backlight and picture settings of Samsung Tizen smart monitors (Odyssey G70D) from Windows,
using Samsung's local "IP Control" JSON-RPC API. Monitors like these ignore DDC/CI. Every
other monitor is controlled over DDC/CI, and a laptop's own screen through WMI.
User-facing docs are in [README.md](README.md); this file holds the rules and the map.

## Commands

```text
cargo fmt --all                        # format (CI fails on unformatted code)
cargo test --workspace                 # unit tests (no network)
cargo clippy --workspace --all-targets # must stay warning-free
cargo build --workspace --release      # target\release\tizenctl.exe, tizenctl-tray.exe
```

- **Live tests** talk to the real monitors in the user's config: they change the backlight
  and then restore it. Only run them when asked:
  `TIZENCTL_LIVE=1 cargo test -p tizen-core --test live -- --ignored`.
- **Scratch config:** `TIZENCTL_CONFIG=<path>` points the CLI at a throwaway config file.
  Use it to test failure paths instead of touching `%APPDATA%\tizenctl\config.toml`.
- **Trying a tray build** next to the installed one: `TIZENCTL_TRAY_INSTANCE=dev` gives it
  its own single-instance lock. Also point `APPDATA` and `LOCALAPPDATA` at a scratch folder
  whose config has placeholder monitors and no tokens, and turn off its schedule, power
  following and hotkeys. "Start with Windows" still writes the real HKCU Run key.
- **Looking at the panel without monitors** (debug builds only):
  - `TIZENCTL_TRAY_DEMO=1` gives the configured monitors sample values and starts no
    workers for them. The first two are on, the third is offline and the fourth is not
    paired. It also adds "Demo DDC" and "Laptop screen" (`ddc::FakeDisplay`) with real
    workers, and doesn't look for real ones. `[[ddc]]` entries with the ids `DEMO` and
    `LAPTOP` rename or hide them. These two answer as slowly as real monitors, so drag their
    sliders to see late replies. Demo DDC also has the bad habits of real ones: it comes
    back on with brightness 45, and ignores colour presets in Movie mode.
  - There is no DDC/CI monitor on the development PC (the G70Ds refuse it), so DDC/CI
    changes are tested against `FakeDisplay` and the demo, then released as a beta. It is a
    laptop, so its own screen can be tested, but only with the lid open: Windows leaves the
    screen out of the display configuration otherwise.
  - `TIZENCTL_TRAY_PIN=1` keeps the panel open without the focus and doesn't take it, to try
    it while the PC is in use.
  - `TIZENCTL_TRAY_THEME=light|dark` and `TIZENCTL_TRAY_SEED=RRGGBB` override the Windows
    mode and accent colour.
- **Formatting:** run `cargo fmt --all` before committing. [rustfmt.toml](rustfmt.toml)
  sets 120-column lines with `use_small_heuristics = "Max"`. CI runs
  `cargo fmt --all -- --check`.
- **Rust 1.100 or newer:** GPUI follows the latest stable Rust (`rust-version` in
  [Cargo.toml](Cargo.toml)).
- **Windows only:** everything targets Windows (MSVC). If you use a new Win32 API, add its
  `windows` crate feature in [crates/core/Cargo.toml](crates/core/Cargo.toml) or
  [crates/tray/Cargo.toml](crates/tray/Cargo.toml).

## Map

| Path | What it is |
|---|---|
| [crates/levels](crates/levels/src/lib.rs) | `add`/`clamp`/`step` arithmetic for setting values. No dependencies, formally verified (see below). |
| [crates/core](crates/core/src/lib.rs) | Library `tizen_core`, used by both executables. |
| [crates/cli/src/main.rs](crates/cli/src/main.rs) | `tizenctl.exe` (clap): setup, pair, discover, probe, status, get/set, power, input, vcp… [mon.rs](crates/cli/src/mon.rs) puts Samsung and DDC/CI monitors and laptop screens behind one type. |
| [crates/tray/src](crates/tray/src/main.rs) | `tizenctl-tray.exe`: a Win32 app (tray icon, hotkeys, power events) whose panel and indicator are [GPUI](https://gpui.rs) windows. |
| [installer/tizenctl.iss](installer/tizenctl.iss) | Inno Setup installer script. |
| [CHANGELOG.md](CHANGELOG.md) | What's new in each version; the source of the release notes. |
| [.github/workflows/build.yml](.github/workflows/build.yml) | Windows test/build, and the release on `v*` tags. |
| [.github/workflows/verify.yml](.github/workflows/verify.yml) | Anneal proof check (Linux) when `crates/levels` changes. |

`crates/core/src`:

- `transport.rs`: TLS to port 1516 with a SHA-256 certificate pin. It maps socket errors to
  `Timeout`/`Unreachable`/`Tls`.
- `http.rs`: hand-written HTTP/1.1, generic over a stream so it can be tested without TLS.
- `rpc.rs`: the JSON-RPC envelope and mapping of error codes.
- `device.rs`: the typed API for one monitor. It handles locking, the retry policy
  (`is_repeatable`), pairing and `read_all`.
- `settings.rs`: `Setting` (measured ranges, method names) and `Target` (parsing `30`,
  `60%`, `+3`).
- `config.rs`: TOML config, `Config::update` (load-modify-save under a lock), name rules and
  host updates.
- `secret.rs`: DPAPI for tokens.
- `lock.rs`: named mutexes, `NamedLock::device`/`power`/`config` and `PairingMarker`.
- `discovery.rs`: SSDP, an optional /24 sweep, and `:8001/api/v2` identification.
- `power.rs`, `wol.rs`: power-on from standby, and wake-on-LAN.
- `schedule.rs`: time-of-day and sunrise/sunset schedule with fades. Pure logic, plus the
  `Runner`.
- `probe.rs`: capability checks. `pending.rs`: latest-wins coalescing of requests.
- `ddc.rs`: DDC/CI monitors through dxva2: finding and naming them, VCP reads and writes
  (retried, 50 ms apart, under a per-display lock), the `Vcp` trait and `FakeDisplay`.
- `panel.rs`: a laptop's own screen, through WMI (`WmiMonitorBrightness`): a `Vcp` display
  that only has brightness. `ddc::displays` finds it.
- `mccs.rs`: the VCP codes tizenctl uses and the names of their values, and the
  capabilities-string parser.
- `autostart.rs`: the HKCU Run key. `registry.rs`: reading registry strings.
- `update.rs`: updates from GitHub releases. It checks, downloads, verifies against
  `SHA256SUMS.txt`, runs the installer or swaps a portable copy's exes, and cleans up.
- `web.rs`: HTTPS GET over WinHTTP, with normal certificate validation, redirects and
  the system proxy. Only `update.rs` uses it; the monitors keep their pinned client.

`crates/tray/src`:

- `app.rs`: state, the hidden window, the message loop, power events, rediscovery,
  `Action` (everything the menu and the panel can do) and the short right-click menu.
- `updater.rs`: update checks, the "Update and restart" flow, its card on the main page,
  its row in Settings and About, and its menu text.
- `worker.rs`: one thread per monitor: `run` for IP Control, `run_ddc` for DDC/CI and
  laptop screens.
- `bus.rs`: results from background threads (workers, rediscovery, updates), delivered
  to the app on the UI thread.
- `flyout.rs`: the panel window (GPUI): the `Cmd` channel between the app and GPUI,
  the GPU on demand (connected while a window shows, let go 30 s after), pages and
  navigation, sizing the window to its page (drawn off-screen first, then moved next
  to the tray icon), scrolling under a pinned top bar, and keys.
- `pages.rs`: the pages. Main has a slider per monitor; a monitor's row opens its page
  (Picture, Mode and input, Power); there are also Settings and About.
- `ui.rs`: Material 3 widgets as GPUI elements (top bar, tabs, grouped list `Row`s with
  switches, sliders, segmented buttons, chips, colour swatches and buttons, `Notice`
  cards), the type scale and the icon glyphs. A `Ui` collects a page's elements; GPUI lays
  them out and handles hover, press and keyboard focus.
- `motion.rs`: Material 3 motion: the springs, `Surface` (what is behind a control: fill,
  outline, hover layer, ripple, squarer corners while pressed), the tabs' `Indicator`, and
  `on_change` for a new page or word.
- `osd.rs`: the hotkey indicator (a GPUI window that never takes focus).
- `theme.rs`: Material 3 colour roles generated from the Windows accent colour or the
  user's own hue (`general.hue`; `material-colors`, tonal spot scheme), and dark mode for
  the right-click menu. The scheme only takes the hue from a colour, so a hue is all there
  is to pick.
- `icon.rs`: the tray icon, drawn in code.
- `hotkeys.rs`, `log.rs`: hotkey parsing and the log (`%APPDATA%\tizenctl\tray.log`).

## Hard rules

- **No personal data in the repo.** Real MACs, device IDs/UUIDs, LAN IPs, locations or
  coordinates were scrubbed from history once. Use placeholders such as `192.0.2.10` (the
  documentation IP range).
- **Tokens never leave `%APPDATA%\tizenctl\config.toml`**, where they are DPAPI-encrypted.
  Never print, log or commit one.
- **Hardware safety:**
  - Ask before power or input-switching tests, because they blank a screen.
  - Only probe picture mode or colour tone when the original value can be restored, and
    restore it.
  - Never re-pair a monitor unless its token was rejected. Each monitor has one token slot,
    and pairing again signs other tools out.
  - Over DDC/CI, only write the codes in `mccs::CODES` (`Display::set` refuses others).
    Never send factory reset (04, 05, 06, 08), degauss (01), save settings (B0) or OSD
    lock (CA). DDC/CI power off may need the monitor's own button to undo.
- **Don't stop or replace the user's installed tray app**
  (`C:\Program Files\tizenctl\tizenctl-tray.exe`) without asking. To try a build, run a
  separate instance (see Commands).
- **Git:** commit or push only when asked. Releases are tag-driven (see Releases).

## Invariants to keep

Protocol facts, measured on the G70D:

- JSON-RPC 2.0 over HTTPS on port 1516, TLS 1.2 only.
- Always send a JSON object (an array once crashed the service).
- A setter without its value field is the getter.
- The monitor resets overlapping connections, so there is one connection per call and calls
  never overlap. The per-host `NamedLock::device` serialises the CLI and the tray.
- While pairing is open (up to 75 s for the Allow prompt), a `PairingMarker` exists and
  every other call returns `Error::Busy` at once.
- Retry only repeatable calls. `remoteKeyControl` and `powerControl` setters are toggles or
  actions and must never be re-sent (`device.rs` `is_repeatable`).
- Backlight is 0–50 and is stored per picture mode, so re-read it instead of caching.
- `powerOn` is refused in network standby. The remote power key wakes the monitor but
  toggles, so check the state first, under `NamedLock::power` so no other caller sends
  the key too (`power.rs`).
- Port 1516 goes silent for ~30 s after the monitor turns off, then it answers again in
  network standby while reporting `powerOff`. The tray treats that as off
  (`MonState::standby`): no writes, and the schedule skips it until it is on.
- Any connection to port 1516, even a bare TCP probe, goes through the device lock and
  the pairing check (`Device::port_open`).
- Energy Saving Solution, HDR and some picture modes make writes fail with `-32002`. Name the
  likely cause instead of failing silently.

Code rules:

- **Config writes go through `Config::update`.** It takes the config lock, reloads, edits,
  validates and saves, so the CLI and the tray don't overwrite each other. Never overwrite a
  config file that doesn't parse.
- **Matching found monitors:** by device ID first, by host only when one side has no ID
  (`Config::find_found`).
- **Monitor names** follow `config::check_name`: letters, digits, space, `-` and `_`; at most
  32 characters; `all` is reserved.
- **Step arithmetic goes through `Setting::step` / `tizen_levels`.** Values come from the
  command line, the config file and the monitor, so never assume they are small. Plain `+`
  wraps in release builds; use saturating operations.
- **Updates** (`update.rs`, `updater.rs`, installer script):
  - A silent install repeats the first install's choices, so anything the app can change
    later (such as "Start with Windows") needs a `Check:` in the installer script.
  - Download only from this repo's release URLs and verify every file against
    `SHA256SUMS.txt` before using it.
  - Never overwrite a running exe. The installer closes the tray app first; a portable
    copy renames running exes to `*.old`.
  - Everything is matched by name, so renaming any of these breaks updating for copies
    already installed:
    - the release asset names (`tizenctl-X.Y.Z-x64-setup.exe`, `tizenctl.exe`,
      `tizenctl-tray.exe`, `SHA256SUMS.txt`);
    - the installer's `AppId` (`update.rs` reads its uninstall key);
    - the tray window class `TizenCtlTrayMain` (the installer and `tizenctl update`
      find the tray app by it).
  - The tray app restarts itself with `--wait-pid <old pid>`, so the new instance waits
    for the old one to exit.
- **Scales:** Samsung settings use `Setting::range`; a DDC/CI monitor reports its own
  range per setting (`MonState::range`). The config's `step` and schedule values are on
  the Samsung 0–50 scale and are converted with `settings::scale`/`scale_step`, as are
  synced sliders. Never compare or copy raw values between monitors.
- **Laptop screens** (`Link::Panel`) only have brightness. Anything else returns
  `Error::Unsupported`, and a CLI command for all monitors skips them then. WMI calls a
  screen active with the lid closed, so only list those in the display configuration too.
- **DDC/CI displays** are found by `ddc::displays` (the tray in the background, the CLI
  with `quick` set) and named from their EDID, or from `[[ddc]]` in the config. Leave them
  out of following the PC's power: Windows already blanks them.
  - `displays` also returns monitors that don't answer (`Display::answered`), so that names
    don't depend on who is awake. The tray keeps a silent one it has heard from before, as
    offline; the CLI only picks one by its name.
  - Windows drops monitor handles on a display mode change and when a monitor goes away
    for a moment. Every look hands the new handles to the running workers
    (`Worker::use_display`).
  - A change of displays must not touch the Samsung monitors' workers or the schedule's
    `Runner`: one may be waiting for a monitor to wake, the other holds manual pauses.
  - While Windows has the screens off (`App::screens_on`), nothing the user didn't ask for
    may talk to them: some monitors wake up or flicker. Use `refresh_quietly` and
    `detect_quietly` for that, and `MonState::resting` for anything new.
  - Many monitors come back on with the brightness from their own menu. `App::levels` keeps
    the last one tizenctl set, by display id, and `Job::Keep` sets it again while the
    monitor settles (`SETTLE`). Until then, what it reports is not taken as chosen by the
    user. Only do this after a sign that it was off or gone: turning on HDR or a game's
    display mode changes the brightness too, and that must stay.
  - A monitor can't refuse a change over DDC/CI, it just ignores it. `ddc::set_choice`
    reads colour presets and display modes back and returns `Error::Kept`.
  - `mccs::Maker` has the makers whose own list values are known (AOC). Add values only from
    a source that names them, and check for ones that reset something: `mccs::resets` keeps
    those from being offered or sent.
  - Set a step with `Target::Rel`, so that a laptop screen with few levels moves
    (`Vcp::step`), and everything else with `Target::Abs`, so that it doesn't flicker.
- **What the panel shows** (`MonState` in `app.rs`, `Message::asof` in `worker.rs`):
  - A change shows at once; the monitor's reply comes 50 to 150 ms later, or after a minute
    for power. Requests are numbered, and what a monitor said before it got the last change
    to a field is ignored (`up_to_date`). Without that, sliders jump back while dragged.
  - While a slider is dragged, its handle follows the pointer (`Drag::at`) and the monitor's
    own value waits in `held` until it is let go. This covers synced sliders too.
  - A full refresh takes about a second and starts when the panel opens. A waiting change
    interrupts it, so check `waiting()` between two calls in it.
  - A refused change stays visible next to its control (`MonState::problem`). Anything slow
    says that it is under way (`Doing`).
- **Tray UI:**
  - The right-click menu stays at Open, Settings, About and Exit (plus "Update to X and
    restart"). New features go in the panel: add an `Action` in `app.rs` and a `Row` (or
    other widget) in `pages.rs`.
  - Follow Material 3. Take colours from `Theme` roles, never hard-coded values, and use
    the `ui::Type` scale. Build new controls in `ui.rs` with state layers and a focus
    ring.
  - Animate with `motion.rs`, not with timers or GPUI's `hover`/`active` styles (they switch
    at once). A new control gets a `Surface` as its first child, and a value that changes
    gets `with_spring(motion::to(..))`. Three rules: a slider follows the pointer without
    easing while it is dragged (`Drag::moved`); nothing animates as the panel opens, because
    the window first shows its old picture; and nothing may keep moving, because an idle
    panel uses no CPU. "Animation effects" off in Windows turns all of it off
    (`motion::follow_windows`).
  - Nothing moves under the pointer: a control's outcome goes in its own row, in the space
    that is already there (see `Updater::status`), not in a card at the top of the page. The
    tabs of a monitor's page are all as tall as the tallest one so far.
  - Only the main page's sliders may take the wheel from a page that scrolls.
  - Another page is measured before it is drawn (`Cmd::Turn`), and a resized window is drawn
    at once. Otherwise the wrong size flashes up.
  - The app and GPUI never call into each other directly. GPUI event handlers hand
    work to the app with `flyout::later`; the app reaches the windows through the
    `Flyout`/`Osd` methods, which send a `flyout::Cmd`. Win32 calls on GPUI windows
    (show, hide, move) run in the command task, never inside a GPUI update.
  - Background threads report to the app with `bus::post`, never through window
    messages.
  - GPUI runs headless while nothing is shown. Open GPUI windows only after
    `flyout::ensure_gpu`, and only from the command task.
  - Check changes in both light and dark mode (see "Looking at the panel" above).
- **Tray power events:**
  - `PBT_APMRESUMEAUTOMATIC` fires on every resume: refresh only.
  - `PBT_APMRESUMESUSPEND` means a user woke the PC: only then power the monitors on.

## Formally verified crate (`crates/levels`)

The crate is proven with Google's [Anneal](https://github.com/google/anneal) (alpha, Lean 4,
x86-64 Linux only). The spec is [Spec.lean](crates/levels/verify/Spec.lean), the proof is
[Proof.lean](crates/levels/verify/Proof.lean), and
[request.json](crates/levels/verify/request.json) is the request. Rules:

- **Allowed Rust.** The crate takes no dependencies (Anneal refuses them) and stays in
  Anneal's Profile v1 subset:
  - allowed: integer, `bool` and `char` arithmetic and comparisons, `if`/`else`, and calls
    between this crate's own functions;
  - not allowed: structs, references, slices, floats, generics, closures, or `std` calls
    such as `saturating_add`.
- **Any change to `src/lib.rs` breaks the proof.** `Proof.lean` writes out each function's
  symbolic path tree and checks it by `rfl`. After changing the Rust, update the trees and
  proofs, then re-run verification. `#[cfg(test)]` code is not captured.
- **Don't weaken `Spec.lean` to make a proof pass.** A spec change needs the user's
  agreement.
- **Proof modules** use `module` + `prelude` + targeted `Init.*` imports, because
  `import Init` is rejected. `omega` (`Init.Omega`) does the integer reasoning.
- **Pinned version:** `cargo-anneal 0.2.0-alpha.18`, in both `verify.yml` and the README.
  Bump it on purpose; the Lean API changes between alphas.
- **How to run it:**
  - Run `cargo anneal verify --request request.json` from `crates/levels/verify` on Linux
    or WSL, about 40 s.
  - A pass prints `[OK] CRATE VERIFIED`.
  - `--fast-check` is quicker while iterating but never counts as a pass.

## Releases

- The version lives only in `[workspace.package]` in [Cargo.toml](Cargo.toml).
- Bump it, add its section to [CHANGELOG.md](CHANGELOG.md), commit, then push a `vX.Y.Z` tag.
- **What's new:** `build.yml` puts the version's `## X.Y.Z` section of the changelog at the
  top of the release notes, and fails any build whose version has none. Write it for the
  people who use tizenctl: what they can now do or what was fixed, not how. Keep each
  bullet on one line, because GitHub shows line breaks in release notes as they are. A final
  release covers everything since the last final one, so repeat what its betas added.
- `build.yml` refuses a tag that doesn't match the version. It builds the installer, the
  portable exes, a zip and checksums. Its `release` job checks them, attests their build
  provenance and publishes the GitHub release.
- **Workflows:** jobs get a read-only token; only the `release` job, which runs no build
  code, can write. Pin actions to a commit SHA with the tag in a comment (Dependabot keeps
  them current), and check out with `persist-credentials: false`.
- The release is what installed copies update to, so keep the asset names (see Updates
  under Code rules). The updater reads releases anonymously, so the repo must be public.
- **Betas:** version `X.Y.Z-beta.N` (or `alpha.N`, `rc.N`), tag `vX.Y.Z-beta.N`. The workflow
  publishes it as a pre-release; only copies on the beta channel take it.
  `update::Version` orders `beta.1 < beta.2 < rc.1 < X.Y.Z`.
