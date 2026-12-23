//! Motor de voz local de BondLang: todo corre en esta computadora, sin servidor.
//!
//! - Transcripción: Parakeet TDT 0.6B v3 (sherpa-onnx), inglés y español.
//! - Traducción: modelos de Argos Translate con CTranslate2.
//! - Voz: Supertonic 3 (español e inglés, 10 voces) y Pocket TTS (clona tu voz en inglés a partir
//!   de una muestra de ~10 s).
//!
//! Los modelos se cargan la primera vez que se usan y quedan en memoria (~1,2 GB).

pub mod import;
pub mod models;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use bondlang_core::backend::{AudioChunk, SpeechBackend};
use bondlang_core::config::LocalConfig;
use bondlang_core::text::split_sentences;
use bondlang_core::voicestudio::{wav_bytes, SpeechRequest, Transcript, VoiceInfo};
use ct2rs::tokenizers::sentencepiece::Tokenizer;
use ct2rs::{TranslationOptions, Translator};
use sherpa_onnx::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

type Mt = Translator<Tokenizer>;

struct Inner {
    cfg: LocalConfig,
    models_dir: PathBuf,
    voices_dir: PathBuf,
    asr: Mutex<Option<Arc<OfflineRecognizer>>>,
    mt: Mutex<HashMap<String, Arc<Mt>>>,
    supertonic: Mutex<Option<Arc<OfflineTts>>>,
    pocket: Mutex<Option<Arc<OfflineTts>>>,
    /// Muestras de voz para clonar, ya leídas: (audio, frecuencia).
    refs: Mutex<HashMap<PathBuf, Arc<(Vec<f32>, i32)>>>,
}

#[derive(Clone)]
pub struct LocalEngine(Arc<Inner>);

/// Voz elegida, ya interpretada.
enum Voice {
    Supertonic(i32),
    Clone(PathBuf),
}

impl LocalEngine {
    pub fn new(cfg: &LocalConfig) -> Self {
        let models_dir = models::resolve_models_dir(&cfg.models_dir);
        let voices_dir = models_dir.parent().unwrap_or(&models_dir).join("voices");
        Self(Arc::new(Inner {
            cfg: cfg.clone(),
            models_dir,
            voices_dir,
            asr: Default::default(),
            mt: Default::default(),
            supertonic: Default::default(),
            pocket: Default::default(),
            refs: Default::default(),
        }))
    }

    pub fn config(&self) -> &LocalConfig {
        &self.0.cfg
    }
    pub fn models_dir(&self) -> &Path {
        &self.0.models_dir
    }
    pub fn voices_dir(&self) -> &Path {
        &self.0.voices_dir
    }

    /// Guarda una muestra de tu voz (PCM 16 bits) como voz clonable. Devuelve la voz creada.
    pub fn save_clone(&self, name: &str, pcm: &[i16], rate: u32, ref_text: &str) -> Result<VoiceInfo> {
        let slug: String = name
            .trim()
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        if slug.is_empty() {
            bail!("Ponle un nombre a la voz");
        }
        std::fs::create_dir_all(&self.0.voices_dir)?;
        let wav = self.0.voices_dir.join(format!("{slug}.wav"));
        std::fs::write(&wav, wav_bytes(pcm, rate))?;
        std::fs::write(self.0.voices_dir.join(format!("{slug}.txt")), ref_text)?;
        self.0.refs.lock().unwrap().remove(&wav);
        Ok(clone_info(&slug))
    }

    fn resolve_voice(&self, voice: &str, language: &str) -> Result<Voice> {
        let v = voice.trim();
        if let Some(n) = v.strip_prefix("supertonic:") {
            return Ok(Voice::Supertonic(n.parse().unwrap_or(0)));
        }
        if let Some(name) = v.strip_prefix("clone:") {
            let p = self.0.voices_dir.join(format!("{name}.wav"));
            if !p.exists() {
                bail!("No encuentro la voz clonada «{name}» (¿la borraste?). Elige otra en la pestaña Voces.");
            }
            return Ok(Voice::Clone(p));
        }
        if let Some(name) = v.strip_prefix("pocket:") {
            let dir = models::find(&self.0.models_dir, models::TTS_CLONE).context("Falta el modelo Pocket TTS")?;
            return Ok(Voice::Clone(dir.join("test_wavs").join(format!("{name}.wav"))));
        }
        // «default»: en inglés, tu voz clonada más reciente si hay; si no, la voz 1 de Supertonic.
        if language == "en" {
            if let Some(newest) = list_clones(&self.0.voices_dir).into_iter().next() {
                return Ok(Voice::Clone(self.0.voices_dir.join(format!("{newest}.wav"))));
            }
        }
        Ok(Voice::Supertonic(0))
    }
}

impl Inner {
    fn asr(&self) -> Result<Arc<OfflineRecognizer>> {
        let mut g = self.asr.lock().unwrap();
        if let Some(a) = &*g {
            return Ok(a.clone());
        }
        let dir = models::find(&self.models_dir, models::STT).context("Falta el modelo de transcripción (Parakeet)")?;
        let p = |f: &str| Some(dir.join(f).display().to_string());
        let mut cfg = OfflineRecognizerConfig::default();
        cfg.model_config.transducer.encoder = p("encoder.int8.onnx");
        cfg.model_config.transducer.decoder = p("decoder.int8.onnx");
        cfg.model_config.transducer.joiner = p("joiner.int8.onnx");
        cfg.model_config.tokens = p("tokens.txt");
        cfg.model_config.model_type = Some("nemo_transducer".into());
        cfg.model_config.num_threads = self.cfg.threads.max(1);
        let a = Arc::new(OfflineRecognizer::create(&cfg).ok_or_else(|| anyhow!("No pude cargar Parakeet"))?);
        *g = Some(a.clone());
        Ok(a)
    }

    fn mt(&self, from: &str, to: &str) -> Result<Arc<Mt>> {
        let pair = format!("{from}_{to}");
        let mut g = self.mt.lock().unwrap();
        if let Some(t) = g.get(&pair) {
            return Ok(t.clone());
        }
        let id = match pair.as_str() {
            "en_es" => models::MT_EN_ES,
            "es_en" => models::MT_ES_EN,
            _ => bail!("El motor local solo traduce inglés⇄español (pediste {from}→{to})"),
        };
        let dir = models::find(&self.models_dir, id).with_context(|| format!("Falta el modelo de traducción {from}→{to}"))?;
        let spm = dir.join("sentencepiece.model");
        let cfg = ct2rs::Config { num_threads_per_replica: self.cfg.threads.max(1) as usize, ..Default::default() };
        let t = Arc::new(Translator::with_tokenizer(dir.join("model"), Tokenizer::from_file(&spm, &spm)?, &cfg)?);
        g.insert(pair, t.clone());
        Ok(t)
    }

    fn supertonic(&self) -> Result<Arc<OfflineTts>> {
        let mut g = self.supertonic.lock().unwrap();
        if let Some(t) = &*g {
            return Ok(t.clone());
        }
        let dir = models::find(&self.models_dir, models::TTS).context("Falta el modelo de voz Supertonic")?;
        let p = |f: &str| Some(dir.join(f).display().to_string());
        let mut cfg = OfflineTtsConfig::default();
        cfg.model.supertonic = OfflineTtsSupertonicModelConfig {
            duration_predictor: p("duration_predictor.int8.onnx"),
            text_encoder: p("text_encoder.int8.onnx"),
            vector_estimator: p("vector_estimator.int8.onnx"),
            vocoder: p("vocoder.int8.onnx"),
            tts_json: p("tts.json"),
            unicode_indexer: p("unicode_indexer.bin"),
            voice_style: p("voice.bin"),
        };
        cfg.model.num_threads = self.cfg.threads.max(1);
        let t = Arc::new(OfflineTts::create(&cfg).ok_or_else(|| anyhow!("No pude cargar Supertonic"))?);
        *g = Some(t.clone());
        Ok(t)
    }

    fn pocket(&self) -> Result<Arc<OfflineTts>> {
        let mut g = self.pocket.lock().unwrap();
        if let Some(t) = &*g {
            return Ok(t.clone());
        }
        let dir = models::find(&self.models_dir, models::TTS_CLONE).context("Falta el modelo de voz clonada (Pocket TTS)")?;
        let p = |f: &str| Some(dir.join(f).display().to_string());
        let mut cfg = OfflineTtsConfig::default();
        cfg.model.pocket = OfflineTtsPocketModelConfig {
            lm_flow: p("lm_flow.int8.onnx"),
            lm_main: p("lm_main.int8.onnx"),
            encoder: p("encoder.onnx"),
            decoder: p("decoder.int8.onnx"),
            text_conditioner: p("text_conditioner.onnx"),
            vocab_json: p("vocab.json"),
            token_scores_json: p("token_scores.json"),
            voice_embedding_cache_capacity: 8,
        };
        cfg.model.num_threads = self.cfg.threads.max(1);
        let t = Arc::new(OfflineTts::create(&cfg).ok_or_else(|| anyhow!("No pude cargar Pocket TTS"))?);
        *g = Some(t.clone());
        Ok(t)
    }

    fn reference(&self, wav: &Path) -> Result<Arc<(Vec<f32>, i32)>> {
        let mut g = self.refs.lock().unwrap();
        if let Some(r) = g.get(wav) {
            return Ok(r.clone());
        }
        let w = Wave::read(&wav.display().to_string()).with_context(|| format!("No pude leer {}", wav.display()))?;
        let r = Arc::new((w.samples().to_vec(), w.sample_rate()));
        g.insert(wav.to_path_buf(), r.clone());
        Ok(r)
    }
}

fn to_i16(samples: &[f32]) -> Vec<i16> {
    samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect()
}

fn clone_info(name: &str) -> VoiceInfo {
    VoiceInfo {
        id: format!("clone:{name}"),
        name: format!("{name} (tu voz clonada)"),
        kind: "profile".into(),
        language: "en".into(),
        description: "Clonada en esta computadora con Pocket TTS".into(),
    }
}

/// Voces clonadas guardadas, la más reciente primero.
fn list_clones(dir: &Path) -> Vec<String> {
    let mut v: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "wav"))
        .filter_map(|e| {
            let t = e.metadata().ok()?.modified().ok()?;
            Some((t, e.path().file_stem()?.to_string_lossy().to_string()))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|(_, n)| n).collect()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.context("tarea interna")?
}

#[async_trait]
impl SpeechBackend for LocalEngine {
    async fn health(&self) -> Result<String> {
        let missing: Vec<&str> = models::status(&self.0.models_dir)
            .iter()
            .filter(|m| !m.installed && m.id != models::TTS_CLONE)
            .map(|m| models::spec(&m.id).map(|s| s.name).unwrap_or(""))
            .collect();
        if !missing.is_empty() {
            bail!("Faltan modelos del motor local: {}. Descárgalos en Preparar → Motor local.", missing.join(", "));
        }
        // Cargar ya los modelos, para que la primera frase no espere.
        let inner = self.0.clone();
        let t = std::time::Instant::now();
        blocking(move || {
            inner.asr()?;
            inner.mt("en", "es")?;
            inner.mt("es", "en")?;
            inner.supertonic()?;
            if models::find(&inner.models_dir, models::TTS_CLONE).is_some() {
                inner.pocket()?;
            }
            Ok(())
        })
        .await?;
        Ok(format!("Motor local listo (modelos cargados en {:.1} s, {} hilos)", t.elapsed().as_secs_f32(), self.0.cfg.threads))
    }

    async fn transcribe(&self, pcm16k: Vec<i16>) -> Result<Transcript> {
        let inner = self.0.clone();
        blocking(move || {
            let asr = inner.asr()?;
            let samples: Vec<f32> = pcm16k.iter().map(|&s| s as f32 / 32768.0).collect();
            let stream = asr.create_stream();
            stream.accept_waveform(16_000, &samples);
            asr.decode(&stream);
            let r = stream.get_result().context("Parakeet no devolvió resultado")?;
            Ok(Transcript { text: r.text.trim().to_string(), language: String::new() })
        })
        .await
    }

    async fn translate(&self, text: &str, from: &str, to: &str, _provider: &str) -> Result<String> {
        let (inner, text, from, to) = (self.0.clone(), text.to_string(), from.to_string(), to.to_string());
        blocking(move || {
            let mt = inner.mt(&from, &to)?;
            // Por frases: el modelo a veces se «come» la segunda frase si van juntas.
            let sentences = split_sentences(&text);
            if sentences.is_empty() {
                return Ok(String::new());
            }
            let opts = TranslationOptions::<String, String> { beam_size: 2, max_decoding_length: 256, ..Default::default() };
            let out = mt.translate_batch(&sentences, &opts, None)?;
            Ok(out.into_iter().map(|(t, _)| t).collect::<Vec<_>>().join(" "))
        })
        .await
    }

    async fn synthesize(&self, req: &SpeechRequest, tx: mpsc::Sender<AudioChunk>) -> Result<()> {
        let voice = self.resolve_voice(&req.voice, &req.language)?;
        let (inner, req) = (self.0.clone(), req.clone());
        blocking(move || {
            let (tts, gen) = match &voice {
                Voice::Supertonic(sid) => {
                    let lang = if req.language.is_empty() { "es".to_string() } else { req.language.clone() };
                    let gen = GenerationConfig {
                        sid: *sid,
                        num_steps: inner.cfg.tts_steps.clamp(2, 16),
                        speed: if req.speed > 0.0 { req.speed } else { 1.0 },
                        extra: Some([("lang".to_string(), serde_json::json!(lang))].into()),
                        ..Default::default()
                    };
                    (inner.supertonic()?, gen)
                }
                Voice::Clone(wav) => {
                    if !req.language.is_empty() && req.language != "en" {
                        bail!("La voz clonada solo habla inglés; para {} elige una voz de Supertonic", req.language);
                    }
                    let r = inner.reference(wav)?;
                    let gen = GenerationConfig {
                        speed: if req.speed > 0.0 { req.speed } else { 1.0 },
                        reference_audio: Some(r.0.clone()),
                        reference_sample_rate: r.1,
                        extra: Some([("seed".to_string(), serde_json::json!(42))].into()),
                        ..Default::default()
                    };
                    (inner.pocket()?, gen)
                }
            };
            // Frase por frase: la primera empieza a sonar mientras se genera el resto.
            for sentence in split_sentences(&req.text) {
                let audio = tts
                    .generate_with_config(&sentence, &gen, None::<fn(&[f32], f32) -> bool>)
                    .ok_or_else(|| anyhow!("La síntesis de voz falló"))?;
                let chunk = AudioChunk { rate: audio.sample_rate() as u32, samples: to_i16(audio.samples()) };
                if tx.blocking_send(chunk).is_err() {
                    break; // se detuvo la traducción
                }
            }
            Ok(())
        })
        .await
    }

    async fn list_voices(&self) -> Result<Vec<VoiceInfo>> {
        let mut out: Vec<VoiceInfo> = list_clones(&self.0.voices_dir).iter().map(|n| clone_info(n)).collect();
        if models::find(&self.0.models_dir, models::TTS).is_some() {
            out.extend((0..10).map(|i| VoiceInfo {
                id: format!("supertonic:{i}"),
                name: format!("Voz {} (Supertonic)", i + 1),
                kind: "builtin".into(),
                language: "multi".into(),
                description: "Español, inglés y otros 29 idiomas".into(),
            }));
        }
        if models::find(&self.0.models_dir, models::TTS_CLONE).is_some() {
            out.extend(["bria", "loona"].iter().map(|n| VoiceInfo {
                id: format!("pocket:{n}"),
                name: format!("{} (Pocket TTS, inglés)", n[..1].to_uppercase() + &n[1..]),
                kind: "builtin".into(),
                language: "en".into(),
                description: "Voz de ejemplo para clonar".into(),
            }));
        }
        Ok(out)
    }
}
