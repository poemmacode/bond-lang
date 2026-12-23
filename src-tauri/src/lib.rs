use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use tokio::sync::Mutex;
use bondlang_core::backend::{Remote, SpeechBackend};
use bondlang_core::config::{LocalConfig, ServerConfig};
use bondlang_local::models::{self, ModelStatus};
use bondlang_local::LocalEngine;
use bondlang_core::audio::{self, Devices, PlaybackStream};
use bondlang_core::voicestudio::{wav_bytes, Client, SpeechRequest, TranslationEngine, VoiceInfo, VsProfile};
use bondlang_core::assistant::{AskResult, ClaudeChat, ClaudeConfig, TranscriptFileInfo};
use bondlang_core::{Config, Event, Running};

/// Nombre del evento que recibe la interfaz con todo lo que pasa en el motor.
const EVENT: &str = "vp-event";

#[derive(Default)]
struct AppState {
    /// Grabación sonando: (id, aviso para cortarla; al soltarlo se detiene).
    playback: std::sync::Mutex<Option<(u64, tokio::sync::oneshot::Sender<()>)>>,
    playback_id: std::sync::atomic::AtomicU64,
    running: Mutex<Option<Running>>,
    local: Mutex<Option<LocalEngine>>,
    claude: Mutex<Option<ClaudeChat>>,
}

type CmdResult<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    format!("{e:#}")
}

fn anyhow_err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

fn config_path(app: &AppHandle) -> CmdResult<PathBuf> {
    let dir = app.path().app_config_dir().map_err(err)?;
    std::fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir.join("config.json"))
}

#[tauri::command]
fn get_config(app: AppHandle) -> CmdResult<Config> {
    let p = config_path(&app)?;
    Ok(std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

#[tauri::command]
fn save_config(app: AppHandle, config: Config) -> CmdResult<()> {
    let p = config_path(&app)?;
    std::fs::write(&p, serde_json::to_string_pretty(&config).map_err(err)?).map_err(err)?;
    // Contiene la clave de Claude: solo legible por tu usuario.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[tauri::command]
async fn list_devices() -> CmdResult<Devices> {
    audio::list_devices().await.map_err(anyhow_err)
}

#[tauri::command]
async fn setup_virtual_devices() -> CmdResult<Devices> {
    audio::ensure_virtual_devices().await.map_err(anyhow_err)?;
    audio::list_devices().await.map_err(anyhow_err)
}

#[tauri::command]
async fn remove_virtual_devices() -> CmdResult<Devices> {
    audio::remove_virtual_devices().await.map_err(anyhow_err)?;
    audio::list_devices().await.map_err(anyhow_err)
}

#[tauri::command]
async fn list_streams() -> CmdResult<Vec<PlaybackStream>> {
    audio::list_playback_streams().await.map_err(anyhow_err)
}

/// Mueve el audio de una app a «BondLang-Llamada» (`to_call = true`) o a los audífonos.
#[tauri::command]
async fn move_stream(index: u32, to_call: bool, headset_sink: String) -> CmdResult<()> {
    let target = if to_call {
        audio::ensure_virtual_devices().await.map_err(anyhow_err)?;
        audio::CALL_SINK.to_string()
    } else if headset_sink.is_empty() {
        audio::list_devices().await.map_err(anyhow_err)?.default_sink
    } else {
        headset_sink
    };
    audio::move_stream(index, &target).await.map_err(anyhow_err)
}

#[tauri::command]
async fn test_server(server: ServerConfig) -> CmdResult<String> {
    Client::new(&server).map_err(anyhow_err)?.health().await.map_err(anyhow_err)
}

/// El motor local, compartido (sus modelos quedan en memoria). Se recrea si cambian sus ajustes.
async fn local_engine(state: &AppState, cfg: &LocalConfig) -> LocalEngine {
    let mut g = state.local.lock().await;
    let same = g.as_ref().map(|e| {
        let c = e.config();
        c.threads == cfg.threads && c.models_dir == cfg.models_dir && c.tts_steps == cfg.tts_steps
    });
    if same != Some(true) {
        *g = Some(LocalEngine::new(cfg));
    }
    g.clone().expect("creado arriba")
}

async fn backend(state: &AppState, cfg: &Config) -> CmdResult<Arc<dyn SpeechBackend>> {
    if cfg.engine == "voicestudio" {
        Ok(Arc::new(Remote(Client::new(&cfg.server).map_err(anyhow_err)?)))
    } else {
        Ok(Arc::new(local_engine(state, &cfg.local).await))
    }
}

/// Comprueba el motor elegido (y en el local, carga los modelos).
#[tauri::command]
async fn engine_health(state: State<'_, AppState>, config: Config) -> CmdResult<String> {
    backend(&state, &config).await?.health().await.map_err(anyhow_err)
}

#[tauri::command]
async fn list_voices(state: State<'_, AppState>, config: Config) -> CmdResult<Vec<VoiceInfo>> {
    backend(&state, &config).await?.list_voices().await.map_err(anyhow_err)
}

#[tauri::command]
async fn list_translation_engines(server: ServerConfig) -> CmdResult<Vec<TranslationEngine>> {
    Client::new(&server).map_err(anyhow_err)?.translation_engines().await.map_err(anyhow_err)
}

/// Dice un texto con una voz, por tus audífonos. Devuelve ms hasta el primer audio.
#[tauri::command]
async fn preview_voice(
    state: State<'_, AppState>,
    config: Config,
    voice: String,
    model: String,
    language: String,
    text: String,
) -> CmdResult<u64> {
    let b = backend(&state, &config).await?;
    let req = SpeechRequest { text, voice, model, language, speed: 1.0 };
    bondlang_core::pipeline::say(&b, &req, &config.devices.headset_sink).await.map_err(anyhow_err)
}

/// Graba tu voz desde el micrófono y crea con ella una voz clonada (local o en VoiceStudio).
#[tauri::command]
async fn record_and_clone(
    app: AppHandle,
    state: State<'_, AppState>,
    config: Config,
    seconds: f32,
    name: String,
    ref_text: String,
) -> CmdResult<VoiceInfo> {
    let seconds = seconds.clamp(5.0, 20.0);
    let _ = app.emit(EVENT, Event::Status { message: format!("Grabando tu voz {seconds:.0} s… lee el texto en voz alta") });
    let pcm = audio::record(&config.devices.mic_source, 24_000, seconds).await.map_err(anyhow_err)?;
    let voice = if config.engine == "voicestudio" {
        let _ = app.emit(EVENT, Event::Status { message: "Subiendo la muestra a VoiceStudio…".into() });
        let client = Client::new(&config.server).map_err(anyhow_err)?;
        client.create_clone(&name, wav_bytes(&pcm, 24_000), &ref_text).await.map_err(anyhow_err)?
    } else {
        local_engine(&state, &config.local).await.save_clone(&name, &pcm, 24_000, &ref_text).map_err(anyhow_err)?
    };
    let _ = app.emit(EVENT, Event::Status { message: format!("Voz «{}» creada", voice.name) });
    Ok(voice)
}

/// Voces guardadas en VoiceStudio (para importarlas).
#[tauri::command]
async fn list_voicestudio_profiles(server: ServerConfig) -> CmdResult<Vec<VsProfile>> {
    Client::new(&server).map_err(anyhow_err)?.list_profiles().await.map_err(anyhow_err)
}

/// Copia una voz de VoiceStudio al motor local como voz clonada.
#[tauri::command]
async fn import_voicestudio_voice(
    app: AppHandle,
    state: State<'_, AppState>,
    config: Config,
    profile_id: String,
    name: String,
) -> CmdResult<VoiceInfo> {
    let client = Client::new(&config.server).map_err(anyhow_err)?;
    let engine = local_engine(&state, &config.local).await;
    bondlang_local::import::import_from_voicestudio(&engine, &client, &profile_id, &name, |message| {
        let _ = app.emit(EVENT, Event::Status { message });
    })
    .await
    .map_err(anyhow_err)
}

#[tauri::command]
fn models_status(config: Config) -> Vec<ModelStatus> {
    models::status(&models::resolve_models_dir(&config.local.models_dir))
}

/// Descarga los modelos que falten. El avance llega con el evento «model-progress».
#[tauri::command]
async fn download_models(app: AppHandle, config: Config, ids: Vec<String>) -> CmdResult<()> {
    let dir = models::resolve_models_dir(&config.local.models_dir);
    for id in ids {
        let handle = app.clone();
        let id2 = id.clone();
        let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let r = models::download(&dir, &id, move |done, total| {
            if last.elapsed().as_millis() >= 250 || done == total {
                last = std::time::Instant::now();
                let _ = handle.emit("model-progress", serde_json::json!({ "id": id2, "done": done, "total": total }));
            }
        })
        .await;
        match r {
            Ok(_) => {
                let _ = app.emit("model-progress", serde_json::json!({ "id": id, "installed": true }));
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let _ = app.emit("model-progress", serde_json::json!({ "id": id, "error": msg }));
                return Err(msg);
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn start_engine(app: AppHandle, state: State<'_, AppState>, config: Config) -> CmdResult<()> {
    let mut guard = state.running.lock().await;
    if let Some(r) = guard.take() {
        r.stop().await;
    }
    let handle = app.clone();
    let sink = Arc::new(move |ev: Event| {
        let _ = handle.emit(EVENT, ev);
    });
    if config.engine != "voicestudio" {
        let _ = app.emit(EVENT, Event::Status { message: "Cargando los modelos del motor local…".into() });
    }
    let b = backend(&state, &config).await?;
    let running = bondlang_core::start(config, b, sink).await.map_err(anyhow_err)?;
    *guard = Some(running);
    Ok(())
}

#[tauri::command]
async fn stop_engine(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    if let Some(r) = state.running.lock().await.take() {
        r.stop().await;
    }
    let _ = app.emit(EVENT, Event::Stopped);
    Ok(())
}

/// Carpeta real de las transcripciones (resuelve la predeterminada si está vacía).
#[tauri::command]
fn transcript_folder(folder: String) -> String {
    bondlang_core::transcript::resolve_folder(&folder).display().to_string()
}

/// Abre la carpeta de transcripciones, o un archivo de ella, con la app predeterminada.
#[tauri::command]
fn open_transcript(folder: String, file: Option<String>) -> CmdResult<()> {
    let dir = bondlang_core::transcript::resolve_folder(&folder);
    std::fs::create_dir_all(&dir).map_err(err)?;
    let target = match file.filter(|f| !f.is_empty()) {
        // Solo archivos de la carpeta de transcripciones.
        Some(f) if std::path::Path::new(&f).starts_with(&dir) => std::path::PathBuf::from(f),
        _ => dir,
    };
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener).arg(&target).spawn().map_err(err)?;
    Ok(())
}

/// Ruta canónica dentro de la carpeta de transcripciones (rechaza cualquier otra, p. ej. con «..»).
fn inside_transcripts(folder: &str, path: &std::path::Path) -> CmdResult<PathBuf> {
    let dir = bondlang_core::transcript::resolve_folder(folder).canonicalize().map_err(err)?;
    let full = if path.is_absolute() { path.to_path_buf() } else { dir.join(path) };
    let full = full.canonicalize().map_err(|_| format!("No encuentro {}", path.display()))?;
    if !full.starts_with(&dir) {
        return Err("Ese archivo no está en la carpeta de transcripciones".into());
    }
    Ok(full)
}

/// Frases y audios guardados de una llamada (del índice `llamada-….json`; vacío si no tiene).
#[tauri::command]
fn load_call(folder: String, transcript_path: String) -> CmdResult<serde_json::Value> {
    let md = inside_transcripts(&folder, std::path::Path::new(&transcript_path))?;
    match std::fs::read_to_string(md.with_extension("json")) {
        Ok(s) => serde_json::from_str(&s).map_err(err),
        Err(_) => Ok(serde_json::json!({ "lines": [] })),
    }
}

/// Texto de una transcripción (.md), para leerla dentro de la app.
#[tauri::command]
fn read_transcript(folder: String, transcript_path: String) -> CmdResult<String> {
    let path = inside_transcripts(&folder, std::path::Path::new(&transcript_path))?;
    if path.extension().map(|e| e != "md").unwrap_or(true) {
        return Err("Solo se pueden leer transcripciones .md".into());
    }
    std::fs::read_to_string(path).map_err(err)
}

/// Reproduce una grabación guardada en tus audífonos. Devuelve su id; al terminar
/// se emite «recording-ended» con `{id, ok}`. Reproducir otra detiene la anterior.
#[tauri::command]
async fn play_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    folder: String,
    file: String,
    device: String,
) -> CmdResult<u64> {
    let path = inside_transcripts(&folder, std::path::Path::new(&file))?;
    if path.extension().map(|e| e != "wav").unwrap_or(true) {
        return Err("Solo se pueden reproducir audios .wav".into());
    }
    let bytes = std::fs::read(&path).map_err(err)?;
    let (pcm, rate) = audio::read_wav(&bytes).map_err(anyhow_err)?;
    let player = audio::Player::spawn(&device, rate, "BondLang grabación").map_err(anyhow_err)?;
    let id = state.playback_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    // Reemplazar el aviso anterior lo suelta, y eso corta la grabación que sonaba.
    *state.playback.lock().map_err(err)? = Some((id, stop_tx));
    tauri::async_runtime::spawn(async move {
        let play = async move {
            let mut player = player;
            // En trozos de 0,2 s para que detenerla sea inmediato.
            for chunk in pcm.chunks((rate / 5).max(1) as usize) {
                player.write_samples(chunk).await?;
            }
            player.finish().await
        };
        let ok = tokio::select! {
            r = play => r.is_ok(),
            _ = &mut stop_rx => return, // soltar el reproductor la corta
        };
        let _ = app.emit("recording-ended", serde_json::json!({ "id": id, "ok": ok }));
    });
    Ok(id)
}

#[tauri::command]
fn stop_recording(state: State<'_, AppState>) -> CmdResult<()> {
    state.playback.lock().map_err(err)?.take();
    Ok(())
}

/// Bytes de un audio guardado (WAV), para reproducirlo en la interfaz.
#[tauri::command]
fn read_audio(folder: String, file: String) -> CmdResult<tauri::ipc::Response> {
    let path = inside_transcripts(&folder, std::path::Path::new(&file))?;
    if path.extension().map(|e| e != "wav").unwrap_or(true) {
        return Err("Solo se pueden leer audios .wav".into());
    }
    Ok(tauri::ipc::Response::new(std::fs::read(path).map_err(err)?))
}

#[tauri::command]
fn list_transcripts(folder: String) -> Vec<TranscriptFileInfo> {
    bondlang_core::assistant::list_transcripts(&bondlang_core::transcript::resolve_folder(&folder))
}

/// Pregunta a Claude sobre una transcripción. El texto llega en vivo con el evento «claude-delta».
/// Se mantiene la conversación mientras sea la misma transcripción (para preguntas de seguimiento).
#[tauri::command]
async fn ask_claude(
    app: AppHandle,
    state: State<'_, AppState>,
    config: ClaudeConfig,
    transcript_path: String,
    question: String,
) -> CmdResult<AskResult> {
    let path = PathBuf::from(&transcript_path);
    let mut guard = state.claude.lock().await;
    if guard.as_ref().map(|c| c.transcript_path != path).unwrap_or(true) {
        *guard = Some(ClaudeChat::new(path));
    }
    let chat = guard.as_mut().expect("conversación creada arriba");
    let handle = app.clone();
    chat.ask(&config, &question, move |t| {
        let _ = handle.emit("claude-delta", t);
    })
    .await
    .map_err(anyhow_err)
}

/// Olvida la conversación con Claude (la próxima pregunta vuelve a mandar toda la transcripción).
#[tauri::command]
async fn reset_claude(state: State<'_, AppState>) -> CmdResult<()> {
    *state.claude.lock().await = None;
    Ok(())
}

#[tauri::command]
async fn engine_running(state: State<'_, AppState>) -> CmdResult<bool> {
    Ok(state.running.lock().await.is_some())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            list_devices,
            setup_virtual_devices,
            remove_virtual_devices,
            list_streams,
            move_stream,
            test_server,
            engine_health,
            models_status,
            list_voicestudio_profiles,
            import_voicestudio_voice,
            download_models,
            list_voices,
            list_translation_engines,
            preview_voice,
            record_and_clone,
            start_engine,
            stop_engine,
            engine_running,
            transcript_folder,
            open_transcript,
            list_transcripts,
            load_call,
            read_transcript,
            read_audio,
            play_recording,
            stop_recording,
            ask_claude,
            reset_claude,
        ])
        .build(tauri::generate_context!())
        .expect("no se pudo iniciar BondLang")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                // Al salir: parar el motor y quitar los dispositivos virtuales
                // (si no, Meet/Zoom se quedarían con un micrófono mudo).
                let app = app.clone();
                tauri::async_runtime::block_on(async move {
                    let state = app.state::<AppState>();
                    if let Some(r) = state.running.lock().await.take() {
                        r.stop().await;
                    }
                    let manage = get_config(app.clone()).map(|c| c.devices.manage_virtual_devices).unwrap_or(true);
                    if manage {
                        let _ = audio::remove_virtual_devices().await;
                    }
                });
            }
        });
}
