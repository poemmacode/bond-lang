//! Importa una voz de VoiceStudio como voz clonada del motor local.
//!
//! Se usa la grabación de referencia del perfil (WAV, MP3, WebM/Opus…). Si el perfil no tiene
//! grabación (voces diseñadas) o no se puede decodificar, VoiceStudio lee una muestra con esa voz.

use crate::LocalEngine;
use anyhow::{bail, Context, Result};
use bondlang_core::audio::decode::decode_audio;
use bondlang_core::audio::resample::Resampler;
use bondlang_core::backend::{AudioChunk, Remote, SpeechBackend};
use bondlang_core::voicestudio::{Client, SpeechRequest, VoiceInfo};
use tokio::sync::mpsc;

const RATE: u32 = 24_000;
/// Más que suficiente para clonar (el motor usa los primeros ~10 s).
const MAX_SECS: usize = 20;
const SAMPLE_TEXT: &str = "Hi, this is my voice. I'm recording this short sample so that my translated \
answers sound just like me. I usually speak calmly and clearly.";

pub async fn import_from_voicestudio(
    engine: &LocalEngine,
    client: &Client,
    profile_id: &str,
    name: &str,
    mut status: impl FnMut(String),
) -> Result<VoiceInfo> {
    let profiles = client.list_profiles().await?;
    let p = profiles
        .into_iter()
        .find(|p| p.id == profile_id)
        .context("Esa voz ya no existe en VoiceStudio: actualiza la lista")?;
    let name = if name.trim().is_empty() { p.name.clone() } else { name.trim().to_string() };

    status(format!("Descargando «{}» de VoiceStudio…", p.name));
    let original = match client.profile_audio(&p.id).await {
        Ok((bytes, ext)) => tokio::task::spawn_blocking(move || decode_audio(bytes, Some(&ext)))
            .await
            .context("La decodificación se interrumpió")?,
        Err(e) => Err(e),
    };
    let (pcm, rate, ref_text) = match original {
        Ok((pcm, rate)) => (pcm, rate, p.ref_text.clone()),
        Err(e) => {
            status(format!(
                "No pude usar su grabación ({e:#}). VoiceStudio leerá una muestra con esa voz; puede tardar un par de minutos…"
            ));
            let text = if p.ref_text.trim().is_empty() { SAMPLE_TEXT.to_string() } else { p.ref_text.clone() };
            let (pcm, rate) = synthesize_sample(client, &p.id, &text).await?;
            (pcm, rate, text)
        }
    };

    let mut out = Vec::with_capacity(pcm.len());
    Resampler::new(rate, RATE).process(&pcm, &mut out);
    out.truncate(RATE as usize * MAX_SECS);
    if out.len() < RATE as usize * 3 {
        bail!("La grabación de esa voz dura menos de 3 segundos: no alcanza para clonarla");
    }
    // Las grabaciones del navegador suelen venir bajitas: se sube el volumen sin saturar.
    let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
    let gain = if peak > 0.0 && peak < 0.5 { 0.9 / peak } else { 1.0 };
    let pcm16: Vec<i16> = out.iter().map(|s| ((s * gain).clamp(-1.0, 1.0) * 32767.0) as i16).collect();

    let voice = engine.save_clone(&name, &pcm16, RATE, &ref_text)?;
    status(format!("Voz «{}» importada de VoiceStudio", voice.name));
    Ok(voice)
}

/// Pide a VoiceStudio que lea `text` con la voz `voice` y devuelve el audio.
async fn synthesize_sample(client: &Client, voice: &str, text: &str) -> Result<(Vec<f32>, u32)> {
    let backend = Remote(client.clone());
    let req = SpeechRequest {
        text: text.into(),
        voice: voice.into(),
        language: bondlang_core::text::guess_lang(text),
        speed: 1.0,
        ..Default::default()
    };
    let (tx, mut rx) = mpsc::channel::<AudioChunk>(64);
    let collect = async {
        let (mut pcm, mut rate) = (Vec::<f32>::new(), 0u32);
        while let Some(c) = rx.recv().await {
            rate = c.rate;
            pcm.extend(c.samples.iter().map(|s| *s as f32 / 32768.0));
        }
        (pcm, rate)
    };
    let (res, (pcm, rate)) = tokio::join!(backend.synthesize(&req, tx), collect);
    res.context("VoiceStudio no pudo leer la muestra")?;
    if pcm.is_empty() || rate == 0 {
        bail!("VoiceStudio no devolvió audio");
    }
    Ok((pcm, rate))
}
