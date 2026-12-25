//! Control Samsung Tizen smart monitors (Odyssey G70D and relatives) through
//! Samsung's local IP Control API: JSON-RPC over HTTPS on port 1516, enabled by
//! Settings > All Settings > Connection > Network > Expert Settings > IP Remote.
//! Other monitors are controlled over DDC/CI ([`ddc`], [`mccs`]), and a laptop's own
//! screen through Windows ([`panel`]).
//!
//! This changes the monitor's real backlight, unlike software dimming overlays.

pub mod autostart;
pub mod config;
pub mod ddc;
pub mod device;
pub mod discovery;
pub mod error;
pub mod http;
pub mod lock;
pub mod mccs;
pub mod panel;
pub mod pending;
pub mod power;
pub mod probe;
pub mod registry;
pub mod rpc;
pub mod schedule;
pub mod secret;
pub mod settings;
pub mod transport;
pub mod update;
pub mod web;
pub mod wol;

pub use config::{Channel, Config, FollowPower, Monitor};
pub use device::{Choice, Device};
pub use error::{Error, Result};
pub use settings::{Setting, Target};
