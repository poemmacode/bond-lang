//! BondLang: traducción de voz en tiempo real para llamadas (Meet, Zoom…) usando VoiceStudio.

pub mod assistant;
pub mod audio;
pub mod backend;
pub mod config;
pub mod pipeline;
pub mod text;
pub mod transcript;
pub mod vad;
pub mod voicestudio;

pub use config::Config;
pub use pipeline::{start, Direction, Event, EventSink, Running};
