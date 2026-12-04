//! Realer Xpad: sticky notes with Markdown and drawing. Powered by Rust.

pub mod app;
pub mod canvas;
mod cleanup;
pub mod cli;
pub mod drawing;
pub mod editor;
pub mod hypr;
pub mod manager;
pub mod markdown;
pub mod note_window;
pub mod store;
pub mod theme;
pub mod tray;
mod x11;
pub mod xpad;

pub const APP_ID: &str = "ch.giosuel.RealerXpad";
pub const APP_NAME: &str = "Realer Xpad";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
