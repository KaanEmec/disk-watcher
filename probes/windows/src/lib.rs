//! What the Windows probes share. One program for each experiment is in `src/bin`.
#![cfg(windows)]

pub mod journal;
pub mod own;
pub mod processes;
