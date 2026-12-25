//! tizenctl-tray: tray icon, slider flyout, global hotkeys, schedule and power
//! following for Samsung Tizen monitors' real backlight.

#![windows_subsystem = "windows"]

mod app;
mod bus;
mod flyout;
mod hotkeys;
mod icon;
#[macro_use]
mod log;
mod motion;
mod osd;
mod pages;
mod theme;
mod ui;
mod updater;
mod worker;

use tizen_core::Config;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

fn main() {
    std::panic::set_hook(Box::new(|info| log::write(&format!("PANIC: {info}"))));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Started by an older instance after an update: let it exit first, so its
        // instance mutex, hotkeys and tray icon are gone.
        if let Some(pid) = wait_pid() {
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                let _ = WaitForSingleObject(h, 15_000);
                let _ = CloseHandle(h);
            }
        }

        // Single instance: a second launch just opens the existing flyout.
        // TIZENCTL_TRAY_INSTANCE=<name> starts a separate one, for trying a
        // development build next to the installed app (give it its own APPDATA).
        let instance = match std::env::var("TIZENCTL_TRAY_INSTANCE") {
            Ok(name) => format!("Local\\tizenctl-tray-instance-{name}"),
            Err(_) => "Local\\tizenctl-tray-instance".to_string(),
        };
        let _mutex = CreateMutexW(None, true, &windows::core::HSTRING::from(instance));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(app::MAIN_CLASS, None) {
                let _ = PostMessageW(Some(h), app::WM_APP_SHOW, WPARAM(0), LPARAM(0));
            }
            return;
        }

        let (cfg, cfg_error) = match Config::load() {
            Ok(c) => (c, None),
            Err(e) => (Config::default(), Some(e.to_string())),
        };

        // GPUI runs the message loop: it dispatches every window's messages, the
        // hidden main window's (tray, hotkeys, power) included. WM_QUIT ends it.
        // It starts headless (no GPU): the panel connects it when it opens. The app
        // outlives its windows, which close while it idles; Exit quits it.
        let gpui = gpui_platform::application()
            .with_windowing(gpui::WindowingRequest::Headless)
            .with_quit_mode(gpui::QuitMode::Explicit);
        gpui.run(move |cx| {
            flyout::start(cx);
            bus::start(cx);
            let hinst = GetModuleHandleW(None).expect("module handle");
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(app::main_wndproc),
                hInstance: hinst.into(),
                lpszClassName: app::MAIN_CLASS,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            // A real (never shown) top-level window, so it receives TaskbarCreated and power broadcasts.
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                app::MAIN_CLASS,
                w!("tizenctl"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .expect("create main window");
            app::App::init(hwnd, cfg, cfg_error);
        });
        log!("exiting");
    }
}

/// `--wait-pid <pid>`
fn wait_pid() -> Option<u32> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--wait-pid" {
            return args.next()?.parse().ok();
        }
    }
    None
}
