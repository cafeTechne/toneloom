//! toneloom core library: pure-Rust DSP, surgical RIFF/WAV I/O, target profiles,
//! audio catalog & collation, and Ableton / SF2 / SFZ / MIDI bridges.

pub mod catalog;
pub mod chain;
pub mod collate;
pub mod dsp;
pub mod error;
pub mod formats;
pub mod notation;
pub mod profiles;
pub mod riff;

pub use error::{Result, ToneloomError};
