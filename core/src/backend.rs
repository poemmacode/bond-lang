//! Motor de voz intercambiable: el local (dentro de la app) o VoiceStudio (servidor, p. ej. una PC con GPU).

use crate::voicestudio::{Client, SpeechRequest, Transcript, VoiceInfo, TTS_SAMPLE_RATE};
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use tokio::sync::mpsc;

/// Trozo de audio sintetizado (PCM 16 bits mono).
pub struct AudioChunk {
    pub rate: u32,
    pub samples: Vec<i16>,
}

#[async_trait]
pub trait SpeechBackend: Send + Sync {
    /// Comprueba que el motor está listo; devuelve una descripción corta.
    async fn health(&self) -> Result<String>;
    /// Transcribe audio de 16 kHz. `language` vacío si el motor no lo sabe.
    async fn transcribe(&self, pcm16k: Vec<i16>) -> Result<Transcript>;
    /// `provider` solo lo usa VoiceStudio (vacío = su motor activo).
    async fn translate(&self, text: &str, from: &str, to: &str, provider: &str) -> Result<String>;
    /// Sintetiza y manda el audio por `tx` a medida que está listo.
    async fn synthesize(&self, req: &SpeechRequest, tx: mpsc::Sender<AudioChunk>) -> Result<()>;
    async fn list_voices(&self) -> Result<Vec<VoiceInfo>>;
}

/// VoiceStudio como motor.
pub struct Remote(pub Client);

#[async_trait]
impl SpeechBackend for Remote {
    async fn health(&self) -> Result<String> {
        self.0.health().await
    }
    async fn transcribe(&self, pcm16k: Vec<i16>) -> Result<Transcript> {
        self.0.transcribe(&pcm16k, None).await
    }
    async fn translate(&self, text: &str, from: &str, to: &str, provider: &str) -> Result<String> {
        self.0.translate(text, from, to, provider).await
    }
    async fn synthesize(&self, req: &SpeechRequest, tx: mpsc::Sender<AudioChunk>) -> Result<()> {
        let resp = self.0.speech_stream(req).await?;
        let mut stream = resp.bytes_stream();
        let mut carry: Option<u8> = None;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("Se cortó el audio de VoiceStudio")?;
            let mut bytes = Vec::with_capacity(chunk.len() + 1);
            bytes.extend(carry.take());
            bytes.extend_from_slice(&chunk);
            if bytes.len() % 2 == 1 {
                carry = bytes.pop();
            }
            let samples = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            if tx.send(AudioChunk { rate: TTS_SAMPLE_RATE, samples }).await.is_err() {
                break;
            }
        }
        Ok(())
    }
    async fn list_voices(&self) -> Result<Vec<VoiceInfo>> {
        self.0.list_voices().await
    }
}
