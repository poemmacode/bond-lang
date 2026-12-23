//! Audio del sistema: captura, reproducción y dispositivos virtuales para Meet/Zoom.
//!
//! - Linux: PipeWire/PulseAudio (`pulse.rs`). BondLang crea sus propios dispositivos virtuales.
//! - macOS: CoreAudio (`coreaudio.rs`) con BlackHole como dispositivos virtuales
//!   (`brew install blackhole-2ch blackhole-16ch`).
//!
//! Las dos implementaciones ofrecen la misma interfaz: `Capture`, `Player`, `record`,
//! `list_devices`, `ensure_virtual_devices`, etc.

pub mod decode;
pub mod resample;

#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "linux")]
pub use pulse::*;

#[cfg(not(target_os = "linux"))]
mod coreaudio;
#[cfg(not(target_os = "linux"))]
pub use coreaudio::*;

use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub name: String,
    pub description: String,
    /// Monitor de una salida (no es un micrófono real).
    pub is_monitor: bool,
    /// Dispositivo virtual que usa BondLang (no se ofrece como headset).
    pub is_bondlang: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Devices {
    pub sources: Vec<Device>,
    pub sinks: Vec<Device>,
    pub default_source: String,
    pub default_sink: String,
    pub virtual_ready: bool,
    /// Nombre que ves en Meet/Zoom para elegir el micrófono.
    pub mic_label: String,
    /// Nombre que ves en Meet/Zoom para elegir el altavoz.
    pub call_label: String,
    /// BondLang puede crear y quitar los dispositivos virtuales él mismo (Linux).
    pub can_create_virtual: bool,
    /// Se puede mover el audio de una app a otra salida desde BondLang (Linux).
    pub can_move_streams: bool,
    /// Audio virtual que hay que instalar aparte: "" (Linux), "BlackHole" (Mac), "VB-CABLE" (Windows).
    pub virtual_driver: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlaybackStream {
    pub index: u32,
    pub app: String,
    pub media: String,
    pub sink: String,
    pub in_call_sink: bool,
}

/// Graba `seconds` segundos de una fuente.
pub async fn record(device: &str, rate: u32, seconds: f32) -> Result<Vec<i16>> {
    let mut cap = Capture::spawn(device, rate, "BondLang grabación de voz")?;
    let total = (rate as f32 * seconds) as usize;
    let mut out = Vec::with_capacity(total);
    let mut frame = vec![0i16; (rate / 50) as usize];
    let mut scratch = vec![];
    while out.len() < total {
        cap.read_frame(&mut frame, &mut scratch).await?;
        out.extend_from_slice(&frame);
    }
    out.truncate(total);
    Ok(out)
}

/// Lee un WAV PCM de 16 bits (como los que guarda BondLang). Si tiene varios canales, los mezcla.
pub fn read_wav(bytes: &[u8]) -> Result<(Vec<i16>, u32)> {
    use anyhow::{bail, Context};
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("No es un archivo WAV");
    }
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into()?) as usize;
        let body = &bytes[pos + 8..(pos + 8 + len).min(bytes.len())];
        if id == b"fmt " {
            if body.len() < 16 {
                bail!("WAV dañado");
            }
            let format = u16::from_le_bytes([body[0], body[1]]);
            channels = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes(body[4..8].try_into()?);
            bits = u16::from_le_bytes([body[14], body[15]]);
            if format != 1 || bits != 16 {
                bail!("Solo se reproducen WAV PCM de 16 bits");
            }
        } else if id == b"data" {
            if rate == 0 || channels == 0 {
                bail!("WAV sin formato");
            }
            let ch = channels as usize;
            let samples: Vec<i16> = body
                .chunks_exact(2 * ch)
                .map(|f| {
                    let sum: i32 = f.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as i32).sum();
                    (sum / ch as i32) as i16
                })
                .collect();
            return Ok((samples, rate));
        }
        pos += 8 + len + (len & 1);
    }
    let _ = bits;
    Err(anyhow::anyhow!("WAV sin audio")).context("No pude leer la grabación")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_wavs_we_write() {
        let pcm = vec![0i16, 1000, -1000, 32767, -32768];
        let (got, rate) = read_wav(&crate::voicestudio::wav_bytes(&pcm, 24_000)).unwrap();
        assert_eq!(rate, 24_000);
        assert_eq!(got, pcm);
        assert!(read_wav(b"hola").is_err());
    }
}
