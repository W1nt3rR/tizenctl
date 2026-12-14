//! Results from background threads (the monitor workers, rediscovery, the look
//! for DDC/CI displays, update checks and downloads), delivered to the app on the UI thread by a GPUI task,
//! between GPUI updates.

use std::sync::OnceLock;

use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::AsyncApp;
use tizen_core::discovery::Found;

use crate::app::{app, DdcDisplay};
use crate::{updater, worker};

pub enum Msg {
    Worker(worker::Message),
    Discovered(Vec<Found>),
    Displays(Vec<DdcDisplay>),
    Update(updater::Event),
}

static TX: OnceLock<UnboundedSender<Msg>> = OnceLock::new();

/// Sends `m` to the app, from any thread. Dropped before [`start`] (in tests).
pub fn post(m: Msg) {
    if let Some(tx) = TX.get() {
        let _ = tx.unbounded_send(m);
    }
}

/// Starts delivering. Call once, before anything posts.
pub fn start(cx: &mut gpui::App) {
    let (tx, mut rx) = unbounded();
    let _ = TX.set(tx);
    cx.spawn(async move |_: &mut AsyncApp| {
        while let Some(m) = rx.next().await {
            let Some(app) = app() else { continue };
            match m {
                Msg::Worker(msg) => app.on_worker(msg),
                Msg::Discovered(found) => app.on_discovered(found),
                Msg::Displays(found) => app.on_displays(found),
                Msg::Update(ev) => app.updater.on_event(app, ev),
            }
        }
    })
    .detach();
}
