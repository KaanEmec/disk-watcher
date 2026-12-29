//! Everything that asks macOS. Each module does one thing and returns plain values.

mod cf;
pub mod clock;
pub mod dialog;
pub mod events;
pub mod folders;
pub mod processes;
pub mod volumes;
