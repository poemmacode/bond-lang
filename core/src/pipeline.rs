//! El motor: dos tuberías independientes que corren a la vez.
//!
//! Entrada  (inbound):  monitor de «BondLang-Llamada» → detector de voz → Whisper → ¿es inglés?
//!                      → traducción → TTS en español → tus audífonos (+ voz original de fondo, atenuada).
//! Salida  (outbound):  micrófono del headset → detector de voz → Whisper → traducción
//!                      → TTS en inglés con tu voz → «BondLang-Microfono» (lo que oye la llamada).
//!
//! Cada tubería tiene tres etapas encadenadas con colas, así mientras suena una frase
//! ya se está transcribiendo la siguiente:
//!   captura+VAD  →  reconocer+traducir  →  sintetizar+reproducir

use crate::config::{Config, DirectionConfig, VadConfig};
use crate::audio::{self, Capture, Player};
use crate::text::is_hallucination;
use crate::transcript::AudioSaver;
use crate::vad::{level_db, Vad, FRAME_SAMPLES, SAMPLE_RATE};
use crate::backend::{AudioChunk, SpeechBackend};
use crate::voicestudio::SpeechRequest;
use anyhow::{Context, Result};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// La llamada → tú.
    Inbound,
    /// Tú → la llamada.
    Outbound,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Status { message: String },
    Level { dir: Direction, db: f32, speaking: bool },
    /// Una frase; se vuelve a emitir (mismo `id`) a medida que avanza.
    Line {
        id: u64,
        dir: Direction,
        stage: String,
        original: String,
        language: String,
        translated: String,
        note: String,
        /// Tiempos en ms desde que terminaste/terminaron de hablar.
        stt_ms: u64,
        translate_ms: u64,
        first_audio_ms: u64,
        audio_secs: f32,
    },
    Error { dir: Option<Direction>, message: String },
    /// Archivo donde se está guardando la transcripción de esta sesión.
    TranscriptFile { path: String },
    /// Se guardó el audio de una frase: `kind` = «original» o «traduccion»; `file` relativo a la carpeta.
    Audio { id: u64, dir: Direction, kind: String, file: String },
    Stopped,
}

pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, ev: Event);
}

impl<F: Fn(Event) + Send + Sync + 'static> EventSink for F {
    fn emit(&self, ev: Event) {
        self(ev)
    }
}

pub struct Running {
    cancel: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
}

impl Running {
    pub async fn stop(self) {
        self.cancel.cancel();
        for t in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(3), t).await;
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

struct Utterance {
    pcm: Vec<i16>,
    ended: Instant,
}

struct SayJob {
    id: u64,
    text: String,
    ended: Instant,
    line: LineState,
}

#[derive(Clone)]
struct LineState {
    dir: Direction,
    original: String,
    language: String,
    translated: String,
    stt_ms: u64,
    translate_ms: u64,
}

pub async fn start(cfg: Config, backend: Arc<dyn SpeechBackend>, sink: Arc<dyn EventSink>) -> Result<Running> {
    let health = backend.health().await?;
    sink.emit(Event::Status { message: health });

    let mut saver = None;
    let sink: Arc<dyn EventSink> = if cfg.transcript.enabled {
        let folder = crate::transcript::resolve_folder(&cfg.transcript.folder);
        let t = crate::transcript::TranscriptSink::create(&folder, sink.clone())?;
        sink.emit(Event::TranscriptFile { path: t.path().display().to_string() });
        if cfg.transcript.save_audio || cfg.transcript.save_audio_others {
            saver = Some(Arc::new(t.audio_saver(cfg.transcript.save_audio_others, cfg.transcript.save_audio)));
        }
        Arc::new(t)
    } else {
        sink
    };

    if cfg.devices.manage_virtual_devices {
        audio::ensure_virtual_devices().await.context("No pude crear los dispositivos virtuales")?;
    }

    let cancel = CancellationToken::new();
    let mut tasks = vec![];
    let headset = cfg.devices.headset_sink.clone();

    if cfg.inbound.enabled {
        tasks.extend(spawn_direction(
            Direction::Inbound,
            cfg.inbound.clone(),
            cfg.vad.clone(),
            audio::call_capture_device(),
            headset.clone(),
            backend.clone(),
            saver.clone().filter(|s| s.enabled(Direction::Inbound)),
            sink.clone(),
            cancel.clone(),
        ));
    }
    if cfg.outbound.enabled {
        tasks.extend(spawn_direction(
            Direction::Outbound,
            cfg.outbound.clone(),
            cfg.vad.clone(),
            cfg.devices.mic_source.clone(),
            audio::mic_output_device(),
            backend.clone(),
            saver.clone().filter(|s| s.enabled(Direction::Outbound)),
            sink.clone(),
            cancel.clone(),
        ));
    }
    sink.emit(Event::Status { message: "Traducción en marcha".into() });
    Ok(Running { cancel, tasks })
}

#[allow(clippy::too_many_arguments)]
fn spawn_direction(
    dir: Direction,
    dcfg: DirectionConfig,
    vad_cfg: VadConfig,
    capture_dev: String,
    output_dev: String,
    client: Arc<dyn SpeechBackend>,
    saver: Option<Arc<AudioSaver>>,
    sink: Arc<dyn EventSink>,
    cancel: CancellationToken,
) -> Vec<JoinHandle<()>> {
    let (utt_tx, utt_rx) = mpsc::channel::<Utterance>(6);
    let (say_tx, say_rx) = mpsc::channel::<SayJob>(6);
    // Hasta cuándo (ms Unix) se espera que siga sonando la traducción: para atenuar el original.
    let playing_until = Arc::new(AtomicU64::new(0));
    let dcfg = Arc::new(dcfg);

    let label = match dir {
        Direction::Inbound => "llamada",
        Direction::Outbound => "micrófono",
    };

    let h1 = {
        let (sink, cancel, dcfg, playing_until, output_dev) =
            (sink.clone(), cancel.clone(), dcfg.clone(), playing_until.clone(), output_dev.clone());
        tokio::spawn(async move {
            let fut = capture_loop(dir, &capture_dev, &output_dev, vad_cfg, &dcfg, utt_tx, &sink, &playing_until);
            tokio::select! {
                _ = cancel.cancelled() => {}
                r = fut => if let Err(e) = r {
                    sink.emit(Event::Error { dir: Some(dir), message: format!("Captura de {label}: {e:#}") });
                }
            }
        })
    };
    let h2 = {
        let (sink, cancel, dcfg, client, saver) = (sink.clone(), cancel.clone(), dcfg.clone(), client.clone(), saver.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = recognize_loop(dir, &dcfg, &client, saver.as_deref(), utt_rx, say_tx, &sink) => {}
            }
        })
    };
    let h3 = {
        let (sink, cancel) = (sink.clone(), cancel.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                r = speak_loop(dir, &dcfg, &client, saver.clone(), &output_dev, say_rx, &sink, &playing_until) => if let Err(e) = r {
                    sink.emit(Event::Error { dir: Some(dir), message: format!("Reproducción ({label}): {e:#}") });
                }
            }
        })
    };
    vec![h1, h2, h3]
}

#[allow(clippy::too_many_arguments)]
async fn capture_loop(
    dir: Direction,
    capture_dev: &str,
    output_dev: &str,
    vad_cfg: VadConfig,
    dcfg: &DirectionConfig,
    utt_tx: mpsc::Sender<Utterance>,
    sink: &Arc<dyn EventSink>,
    playing_until: &AtomicU64,
) -> Result<()> {
    let name = match dir {
        Direction::Inbound => "BondLang escucha la llamada",
        Direction::Outbound => "BondLang escucha tu micrófono",
    };
    let mut cap = Capture::spawn(capture_dev, SAMPLE_RATE, name)?;
    // Audio original: en la entrada, la voz en inglés de fondo hacia tus audífonos;
    // en la salida, tu voz sin traducir hacia la llamada (normalmente apagado).
    let mut passthrough = if dcfg.passthrough_gain > 0.0 || dcfg.duck_gain > 0.0 {
        Some(Player::spawn(output_dev, SAMPLE_RATE, "BondLang audio original")?)
    } else {
        None
    };
    let mut vad = Vad::new(vad_cfg);
    let mut frame = vec![0i16; FRAME_SAMPLES];
    let mut scratch = Vec::new();
    let mut out = vec![0i16; FRAME_SAMPLES];
    let mut n: u64 = 0;
    let mut peak_db = -100f32;

    loop {
        cap.read_frame(&mut frame, &mut scratch).await?;
        n += 1;

        if let Some(p) = passthrough.as_mut() {
            let gain = if now_ms() < playing_until.load(Ordering::Relaxed) { dcfg.duck_gain } else { dcfg.passthrough_gain };
            for (o, s) in out.iter_mut().zip(frame.iter()) {
                *o = (*s as f32 * gain).clamp(-32768.0, 32767.0) as i16;
            }
            if p.write_samples(&out).await.is_err() {
                passthrough = None;
            }
        }

        peak_db = peak_db.max(level_db(&frame));
        if let Some(pcm) = vad.push(&frame) {
            let utt = Utterance { pcm, ended: Instant::now() };
            if utt_tx.try_send(utt).is_err() {
                sink.emit(Event::Error {
                    dir: Some(dir),
                    message: "VoiceStudio va más lento que la conversación: se descartó una frase.".into(),
                });
            }
        }
        if n % 5 == 0 {
            sink.emit(Event::Level { dir, db: peak_db, speaking: vad.is_speaking() });
            peak_db = -100.0;
        }
    }
}

async fn recognize_loop(
    dir: Direction,
    dcfg: &DirectionConfig,
    client: &Arc<dyn SpeechBackend>,
    saver: Option<&AudioSaver>,
    mut utt_rx: mpsc::Receiver<Utterance>,
    say_tx: mpsc::Sender<SayJob>,
    sink: &Arc<dyn EventSink>,
) {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    while let Some(utt) = utt_rx.recv().await {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let audio_secs = utt.pcm.len() as f32 / SAMPLE_RATE as f32;
        let emit = |stage: &str, l: &LineState, note: &str| {
            sink.emit(Event::Line {
                id,
                dir,
                stage: stage.into(),
                original: l.original.clone(),
                language: l.language.clone(),
                translated: l.translated.clone(),
                note: note.into(),
                stt_ms: l.stt_ms,
                translate_ms: l.translate_ms,
                first_audio_ms: 0,
                audio_secs,
            })
        };
        let mut line = LineState {
            dir,
            original: String::new(),
            language: String::new(),
            translated: String::new(),
            stt_ms: 0,
            translate_ms: 0,
        };
        emit("transcribing", &line, "");

        let tr = match client.transcribe(utt.pcm.clone()).await {
            Ok(t) => t,
            Err(e) => {
                emit("error", &line, &format!("{e:#}"));
                continue;
            }
        };
        line.stt_ms = utt.ended.elapsed().as_millis() as u64;
        line.original = tr.text.clone();
        // El motor local no dice el idioma: lo deducimos del texto.
        let language = if tr.language.is_empty() { crate::text::guess_lang(&tr.text) } else { tr.language.clone() };
        line.language = language.clone();

        if is_hallucination(&tr.text) {
            emit("skipped", &line, "ruido / sin voz clara");
            continue;
        }
        if let Some(s) = saver.filter(|_| !tr.text.trim().is_empty()) {
            match s.save(id, dir, "original", &utt.pcm, SAMPLE_RATE) {
                Ok(file) => sink.emit(Event::Audio { id, dir, kind: "original".into(), file }),
                Err(e) => sink.emit(Event::Error { dir: Some(dir), message: format!("No pude guardar el audio: {e:#}") }),
            }
        }
        let lang = if language.is_empty() { dcfg.from_lang.clone() } else { language };
        if dcfg.only_from_lang && lang != dcfg.from_lang {
            emit("skipped", &line, &format!("no está en {}", dcfg.from_lang.to_uppercase()));
            continue;
        }

        let text = if lang == dcfg.to_lang {
            // Ya está en el idioma destino (p. ej. dijiste la frase directamente en inglés).
            tr.text.clone()
        } else {
            emit("translating", &line, "");
            let t0 = Instant::now();
            match client.translate(&tr.text, &lang, &dcfg.to_lang, &dcfg.translate_provider).await {
                Ok(t) => {
                    line.translate_ms = t0.elapsed().as_millis() as u64;
                    t
                }
                Err(e) => {
                    emit("error", &line, &format!("{e:#}"));
                    continue;
                }
            }
        };
        line.translated = text.clone();
        emit("speaking_queued", &line, "");
        if say_tx.send(SayJob { id, text, ended: utt.ended, line }).await.is_err() {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn speak_loop(
    dir: Direction,
    dcfg: &DirectionConfig,
    client: &Arc<dyn SpeechBackend>,
    saver: Option<Arc<AudioSaver>>,
    output_dev: &str,
    mut say_rx: mpsc::Receiver<SayJob>,
    sink: &Arc<dyn EventSink>,
    playing_until: &AtomicU64,
) -> Result<()> {
    let name = match dir {
        Direction::Inbound => "BondLang traducción al español",
        Direction::Outbound => "BondLang tu voz en inglés",
    };
    // Salida de audio abierta a la frecuencia de la voz en uso (cada motor/voz tiene la suya).
    let mut player: Option<(u32, Player)> = None;

    while let Some(job) = say_rx.recv().await {
        let emit = |stage: &str, first_audio_ms: u64, note: &str| {
            sink.emit(Event::Line {
                id: job.id,
                dir: job.line.dir,
                stage: stage.into(),
                original: job.line.original.clone(),
                language: job.line.language.clone(),
                translated: job.line.translated.clone(),
                note: note.into(),
                stt_ms: job.line.stt_ms,
                translate_ms: job.line.translate_ms,
                first_audio_ms,
                audio_secs: 0.0,
            })
        };
        let req = SpeechRequest {
            text: job.text.clone(),
            voice: dcfg.voice.clone(),
            model: dcfg.tts_model.clone(),
            language: dcfg.to_lang.clone(),
            speed: dcfg.speed,
        };
        emit("synthesizing", 0, "");
        let (tx, mut rx) = mpsc::channel::<AudioChunk>(32);
        // La síntesis corre en su propia tarea y guarda el audio al terminar: si detienes la llamada
        // a media frase, la grabación de cómo te oyeron queda completa igual.
        let synth = {
            let (client, req, saver, sink) = (client.clone(), req.clone(), saver.clone(), sink.clone());
            let id = job.id;
            tokio::spawn(async move {
                let (stx, mut srx) = mpsc::channel::<AudioChunk>(32);
                let forward = async {
                    let mut tx = Some(tx);
                    // Si la frecuencia cambia a mitad, se guarda solo lo primero.
                    let (mut said, mut said_rate) = (Vec::<i16>::new(), 0u32);
                    while let Some(chunk) = srx.recv().await {
                        if saver.is_some() && (said_rate == 0 || said_rate == chunk.rate) {
                            said_rate = chunk.rate;
                            said.extend_from_slice(&chunk.samples);
                        }
                        if let Some(t) = &tx {
                            if t.send(chunk).await.is_err() {
                                tx = None; // ya no se reproduce (llamada detenida): solo se guarda
                            }
                        }
                    }
                    (said, said_rate)
                };
                let (res, (said, said_rate)) = tokio::join!(client.synthesize(&req, stx), forward);
                if let Some(s) = saver.filter(|_| !said.is_empty()) {
                    match s.save(id, dir, "traduccion", &said, said_rate) {
                        Ok(file) => sink.emit(Event::Audio { id, dir, kind: "traduccion".into(), file }),
                        Err(e) => sink.emit(Event::Error { dir: Some(dir), message: format!("No pude guardar el audio: {e:#}") }),
                    }
                }
                res
            })
        };
        let mut first = 0u64;
        while let Some(chunk) = rx.recv().await {
            if first == 0 {
                first = job.ended.elapsed().as_millis() as u64;
                emit("playing", first, "");
            }
            // Ventana de «está sonando» para atenuar el audio original.
            let dur = chunk.samples.len() as u64 * 1000 / chunk.rate.max(1) as u64;
            let now = now_ms();
            let until = playing_until.load(Ordering::Relaxed).max(now) + dur;
            playing_until.store(until + 150, Ordering::Relaxed);
            if player.as_ref().map(|(r, _)| *r != chunk.rate).unwrap_or(true) {
                player = Some((chunk.rate, Player::spawn(output_dev, chunk.rate, name)?));
            }
            let (rate, p) = player.as_mut().expect("abierto arriba");
            if let Err(e) = p.write_samples(&chunk.samples).await {
                // pacat murió (p. ej. se desconectó el headset): lo reabrimos.
                sink.emit(Event::Error { dir: Some(dir), message: format!("{e:#}; reabriendo la salida de audio") });
                *p = Player::spawn(output_dev, *rate, name)?;
            }
        }
        match synth.await {
            Ok(Err(e)) => emit("error", first, &format!("{e:#}")),
            Err(e) => emit("error", first, &format!("La síntesis falló: {e}")),
            Ok(Ok(())) => emit("done", first, ""),
        }
    }
    Ok(())
}

/// Sintetiza un texto y lo reproduce en una salida; devuelve los ms hasta el primer audio.
pub async fn say(client: &Arc<dyn SpeechBackend>, req: &SpeechRequest, output_dev: &str) -> Result<u64> {
    let t = Instant::now();
    let (tx, mut rx) = mpsc::channel::<AudioChunk>(32);
    let synth = {
        let (client, req) = (client.clone(), req.clone());
        tokio::spawn(async move { client.synthesize(&req, tx).await })
    };
    let mut player: Option<Player> = None;
    let mut first = 0;
    while let Some(chunk) = rx.recv().await {
        if first == 0 {
            first = t.elapsed().as_millis() as u64;
        }
        if player.is_none() {
            player = Some(Player::spawn(output_dev, chunk.rate, "BondLang prueba de voz")?);
        }
        player.as_mut().expect("abierto arriba").write_samples(&chunk.samples).await?;
    }
    synth.await.context("La síntesis falló")??;
    if let Some(p) = player {
        p.finish().await?;
    }
    Ok(first)
}
