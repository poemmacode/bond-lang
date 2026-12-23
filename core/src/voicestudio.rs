//! Cliente HTTP para VoiceStudio (github.com/debpalash/VoiceStudio).
//!
//! Endpoints usados:
//! - GET  /health
//! - POST /v1/audio/transcriptions   (Whisper, verbose_json → texto + idioma detectado)
//! - GET  /engines/translation       (motor de traducción activo)
//! - POST /dub/translate             (traducción de texto)
//! - POST /v1/audio/speech           (TTS; pcm 24 kHz s16le mono en streaming)
//! - GET  /profiles, /v1/audio/voices (voces)
//! - POST /profiles                  (clonar una voz a partir de una muestra)

use crate::config::ServerConfig;
use crate::text::{looks_degenerate, normalize_lang};
use anyhow::{anyhow, bail, Context, Result};
use reqwest::{multipart, Method, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// Frecuencia del PCM que devuelve /v1/audio/speech con response_format=pcm.
pub const TTS_SAMPLE_RATE: u32 = 24_000;

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    api_key: String,
    pin: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Transcript {
    pub text: String,
    pub language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceInfo {
    pub id: String,
    pub name: String,
    /// «profile» (perfil de VoiceStudio, p. ej. tu voz clonada) o «builtin».
    pub kind: String,
    pub language: String,
    pub description: String,
}

/// Perfil de voz de VoiceStudio (para importarlo al motor local).
#[derive(Debug, Clone, Serialize)]
pub struct VsProfile {
    pub id: String,
    pub name: String,
    pub language: String,
    pub ref_text: String,
    /// Tiene grabación de referencia (las voces diseñadas pueden no tenerla aún).
    pub has_audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranslationEngine {
    pub id: String,
    pub name: String,
    pub ready: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SpeechRequest {
    pub text: String,
    pub voice: String,
    pub model: String,
    pub language: String,
    pub speed: f32,
}

impl Client {
    pub fn new(cfg: &ServerConfig) -> Result<Self> {
        let base = cfg.url.trim().trim_end_matches('/').to_string();
        if !base.starts_with("http") {
            bail!("La dirección de VoiceStudio debe empezar con http:// (p. ej. http://127.0.0.1:3900)");
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(90))
            .build()?;
        Ok(Self { http, base, api_key: cfg.api_key.trim().into(), pin: cfg.pin.trim().into() })
    }

    fn req(&self, method: Method, path: &str) -> RequestBuilder {
        let mut r = self.http.request(method, format!("{}{}", self.base, path));
        if !self.api_key.is_empty() {
            r = r.bearer_auth(&self.api_key);
        }
        if !self.pin.is_empty() {
            r = r.header("X-OmniVoice-Pin", &self.pin);
        }
        r
    }

    /// Convierte una respuesta de error de VoiceStudio en un mensaje legible.
    async fn check(resp: Response, what: &str) -> Result<Response> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("detail"))
                    .or_else(|| v.get("error"))
                    .map(|m| m.as_str().map(String::from).unwrap_or_else(|| m.to_string()))
            })
            .unwrap_or_else(|| body.chars().take(300).collect());
        if status.as_u16() == 401 {
            bail!("{what}: VoiceStudio pidió autenticación ({msg}). Revisa la API key o el PIN.");
        }
        bail!("{what} ({status}): {msg}")
    }

    pub async fn health(&self) -> Result<String> {
        let r = self
            .req(Method::GET, "/health")
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .with_context(|| format!("No llego a VoiceStudio en {}. ¿Está abierto?", self.base))?;
        let v: Value = Self::check(r, "Health").await?.json().await?;
        // Comprueba también la autenticación con una ruta protegida.
        let r = self.req(Method::GET, "/v1/audio/voices").timeout(Duration::from_secs(8)).send().await?;
        Self::check(r, "Autenticación").await?;
        Ok(format!(
            "VoiceStudio {} OK (motor {}, {})",
            v["version"].as_str().unwrap_or("?"),
            v["engine"].as_str().unwrap_or("?"),
            v["device"].as_str().unwrap_or("?")
        ))
    }

    /// Transcribe PCM 16 kHz mono. Devuelve el texto y el idioma detectado.
    pub async fn transcribe(&self, pcm16k: &[i16], language: Option<&str>) -> Result<Transcript> {
        let wav = wav_bytes(pcm16k, 16_000);
        let mut form = multipart::Form::new()
            .part("file", multipart::Part::bytes(wav).file_name("frase.wav").mime_str("audio/wav")?)
            .text("model", "whisper-1")
            .text("response_format", "verbose_json")
            .text("temperature", "0");
        if let Some(l) = language.filter(|l| !l.is_empty()) {
            form = form.text("language", l.to_string());
        }
        let r = self
            .req(Method::POST, "/v1/audio/transcriptions")
            .multipart(form)
            .timeout(Duration::from_secs(120))
            .send()
            .await?;
        let v: Value = Self::check(r, "Transcripción").await?.json().await?;
        Ok(Transcript {
            text: v["text"].as_str().unwrap_or("").trim().to_string(),
            language: normalize_lang(v["language"].as_str().unwrap_or("")),
        })
    }

    pub async fn translation_engines(&self) -> Result<Vec<TranslationEngine>> {
        let r = self.req(Method::GET, "/engines/translation").timeout(Duration::from_secs(10)).send().await?;
        let v: Value = Self::check(r, "Motores de traducción").await?.json().await?;
        let active = v["active"].as_str().unwrap_or("").to_string();
        Ok(v["engines"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|e| {
                        let id = e["id"].as_str().unwrap_or("").to_string();
                        TranslationEngine {
                            name: e["display_name"].as_str().unwrap_or(&id).to_string(),
                            ready: e["ready"].as_bool().unwrap_or(false),
                            active: id == active,
                            id,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn active_translation_engine(&self) -> Result<String> {
        let r = self.req(Method::GET, "/engines/translation").timeout(Duration::from_secs(10)).send().await?;
        let v: Value = Self::check(r, "Motores de traducción").await?.json().await?;
        Ok(v["active"].as_str().unwrap_or("argos").to_string())
    }

    pub async fn translate(&self, text: &str, source: &str, target: &str, provider: &str) -> Result<String> {
        let mut body = json!({
            "segments": [{ "id": "s0", "text": text }],
            "target_lang": target,
            "source_lang": source,
            // Sin glosario ni «reflexión» por LLM: queremos la menor latencia posible.
            "auto_glossary": false,
            "reflect": false,
        });
        // Sin «provider» VoiceStudio usa Google (no el motor elegido en su interfaz): se resuelve aquí.
        let provider = if provider.is_empty() { self.active_translation_engine().await? } else { provider.to_string() };
        body["provider"] = json!(provider);
        let r = self
            .req(Method::POST, "/dub/translate")
            .json(&body)
            .timeout(Duration::from_secs(60))
            .send()
            .await?;
        let v: Value = Self::check(r, "Traducción").await?.json().await?;
        if let Some(e) = v["error"].as_str().filter(|e| !e.is_empty()) {
            bail!("Traducción: {e}");
        }
        let parts = v["translated"].as_array().ok_or_else(|| anyhow!("Traducción: respuesta inesperada"))?;
        if let Some(e) = parts.iter().find_map(|p| p["error"].as_str().filter(|e| !e.is_empty())) {
            bail!("Traducción: {e}");
        }
        let out = parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" ").trim().to_string();
        if looks_degenerate(text, &out) {
            bail!(
                "El motor de traducción «{provider}» devolvió texto sin sentido para {source}→{target}. \
                 Reinstala ese paquete de idioma en VoiceStudio o elige otro motor en Ajustes."
            );
        }
        Ok(out)
    }

    /// Pide TTS en PCM crudo (24 kHz, s16le, mono) en streaming. Lee el cuerpo con `bytes_stream()`.
    pub async fn speech_stream(&self, s: &SpeechRequest) -> Result<Response> {
        let mut body = json!({
            "input": s.text,
            "voice": if s.voice.is_empty() { "default" } else { s.voice.as_str() },
            "response_format": "pcm",
            "stream_format": "audio",
            "speed": if s.speed > 0.0 { s.speed } else { 1.0 },
        });
        if !s.model.is_empty() {
            body["model"] = json!(s.model);
        }
        if !s.language.is_empty() {
            body["language"] = json!(s.language);
        }
        let r = self
            .req(Method::POST, "/v1/audio/speech")
            .json(&body)
            .timeout(Duration::from_secs(300))
            .send()
            .await?;
        Self::check(r, "Síntesis de voz").await
    }

    /// Perfiles de VoiceStudio (voces clonadas o diseñadas) + voces integradas.
    pub async fn list_voices(&self) -> Result<Vec<VoiceInfo>> {
        let mut out = vec![VoiceInfo {
            id: "default".into(),
            name: "Voz por defecto del motor".into(),
            kind: "builtin".into(),
            language: String::new(),
            description: String::new(),
        }];
        let r = self.req(Method::GET, "/profiles").timeout(Duration::from_secs(10)).send().await?;
        let v: Value = Self::check(r, "Perfiles de voz").await?.json().await?;
        for p in v.as_array().into_iter().flatten() {
            out.push(VoiceInfo {
                id: p["id"].as_str().unwrap_or("").into(),
                name: p["name"].as_str().unwrap_or("").into(),
                kind: "profile".into(),
                language: p["language"].as_str().unwrap_or("").into(),
                description: p["description"].as_str().unwrap_or("").into(),
            });
        }
        // Voces predefinidas de algunos motores (p. ej. KittenTTS). Los alias de OpenAI se omiten:
        // todos suenan igual (la voz por defecto del motor).
        if let Ok(r) = self.req(Method::GET, "/v1/audio/voices").timeout(Duration::from_secs(10)).send().await {
            if let Ok(v) = r.json::<Value>().await {
                for p in v["voices"].as_array().into_iter().flatten() {
                    let kind = p["type"].as_str().unwrap_or("");
                    if kind == "openai_alias" || kind == "profile" {
                        continue;
                    }
                    let id = p["id"].as_str().or(p["voice_id"].as_str()).unwrap_or("").to_string();
                    if id.is_empty() || out.iter().any(|o| o.id == id) {
                        continue;
                    }
                    out.push(VoiceInfo {
                        name: p["name"].as_str().unwrap_or(&id).into(),
                        id,
                        kind: "builtin".into(),
                        language: String::new(),
                        description: p["description"].as_str().unwrap_or("").into(),
                    });
                }
            }
        }
        Ok(out)
    }

    /// Perfiles de voz guardados en VoiceStudio.
    pub async fn list_profiles(&self) -> Result<Vec<VsProfile>> {
        let r = self.req(Method::GET, "/profiles").timeout(Duration::from_secs(10)).send().await?;
        let v: Value = Self::check(r, "Perfiles de voz").await?.json().await?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .map(|p| VsProfile {
                id: p["id"].as_str().unwrap_or("").into(),
                name: p["name"].as_str().unwrap_or("").into(),
                language: p["language"].as_str().unwrap_or("").into(),
                ref_text: p["ref_text"].as_str().unwrap_or("").into(),
                has_audio: p["audio_url"].as_str().is_some_and(|u| !u.is_empty()),
            })
            .filter(|p| !p.id.is_empty())
            .collect())
    }

    /// Grabación de referencia de un perfil: bytes y extensión (wav, webm, mp3…).
    pub async fn profile_audio(&self, id: &str) -> Result<(Vec<u8>, String)> {
        let r = self
            .req(Method::GET, &format!("/profiles/{id}/audio"))
            .timeout(Duration::from_secs(300))
            .send()
            .await?;
        let r = Self::check(r, "Grabación de la voz").await?;
        let ext = match r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("") {
            t if t.contains("webm") => "webm",
            t if t.contains("mpeg") => "mp3",
            t if t.contains("mp4") || t.contains("aac") => "m4a",
            t if t.contains("flac") => "flac",
            t if t.contains("ogg") => "ogg",
            _ => "wav",
        }
        .to_string();
        Ok((r.bytes().await?.to_vec(), ext))
    }

    /// Crea un perfil de voz clonada a partir de una grabación WAV.
    pub async fn create_clone(&self, name: &str, wav: Vec<u8>, ref_text: &str) -> Result<VoiceInfo> {
        let form = multipart::Form::new()
            .text("name", name.to_string())
            .text("kind", "clone")
            .text("language", "Auto")
            .text("ref_text", ref_text.to_string())
            .text("description", "Creada con BondLang")
            .part("ref_audio", multipart::Part::bytes(wav).file_name("mi-voz.wav").mime_str("audio/wav")?);
        let r = self
            .req(Method::POST, "/profiles")
            .multipart(form)
            .timeout(Duration::from_secs(300))
            .send()
            .await?;
        let p: Value = Self::check(r, "Crear voz clonada").await?.json().await?;
        let id = p["id"].as_str().unwrap_or("").to_string();
        // Declara que es tu propia voz (VoiceStudio lo registra como consentimiento).
        let _ = self
            .req(Method::POST, &format!("/profiles/{id}/attestation"))
            .json(&json!({ "basis": "own_voice" }))
            .timeout(Duration::from_secs(10))
            .send()
            .await;
        Ok(VoiceInfo {
            id,
            name: p["name"].as_str().unwrap_or(name).into(),
            kind: "profile".into(),
            language: p["language"].as_str().unwrap_or("").into(),
            description: String::new(),
        })
    }
}

/// WAV PCM 16-bit mono.
pub fn wav_bytes(pcm: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_len = (pcm.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&sample_rate.to_le_bytes());
    v.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}
