//! Decodes audio files in common formats (WAV, MP3, FLAC, OGG/Opus/Vorbis, WebM, M4A/AAC)
//! to mono f32. Used to import voices recorded elsewhere (e.g. VoiceStudio profiles).

use anyhow::{anyhow, bail, Context, Result};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Decodes a whole file. `ext` (e.g. "webm") helps detect the format. Returns mono samples and their rate.
pub fn decode_audio(bytes: Vec<u8>, ext: Option<&str>) -> Result<(Vec<f32>, u32)> {
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = ext.filter(|e| !e.is_empty()) {
        hint.with_extension(e);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| anyhow!("Formato de audio no reconocido: {e}"))?;
    let track = format.default_track(TrackType::Audio).context("El archivo no tiene audio")?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .context("El archivo no trae los datos del códec")?
        .clone();

    // Symphonia's own codecs plus a pure-Rust Opus decoder (browser recordings are usually WebM/Opus).
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
    let mut decoder = codecs
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| anyhow!("Códec de audio no soportado: {e}"))?;

    let (mut mono, mut rate) = (Vec::<f32>::new(), params.sample_rate.unwrap_or(0));
    let mut frame = Vec::<f32>::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(Error::ResetRequired) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => bail!("No pude leer el audio: {e}"),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
            Err(e) => bail!("No pude decodificar el audio: {e}"),
        };
        let spec = decoded.spec();
        rate = spec.rate();
        let channels = spec.channels().count().max(1);
        frame.clear();
        decoded.copy_to_vec_interleaved(&mut frame);
        mono.extend(frame.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32));
    }
    if mono.is_empty() || rate == 0 {
        bail!("El archivo de audio está vacío");
    }
    Ok((mono, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_our_own_wavs() {
        let pcm: Vec<i16> = (0..24_000).map(|i| ((i as f32 * 0.05).sin() * 10_000.0) as i16).collect();
        let (out, rate) = decode_audio(crate::voicestudio::wav_bytes(&pcm, 24_000), Some("wav")).unwrap();
        assert_eq!(rate, 24_000);
        assert_eq!(out.len(), pcm.len());
        assert!((out[100] - pcm[100] as f32 / 32768.0).abs() < 1e-3);
        assert!(decode_audio(b"not audio at all".to_vec(), None).is_err());
    }
}
