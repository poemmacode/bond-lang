use serde::{Deserialize, Serialize};

/// Configuración completa de BondLang. Se guarda como JSON; los campos que falten
/// toman su valor por defecto, así un archivo viejo sigue funcionando.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// «local» (motor dentro de la app) o «voicestudio» (servidor VoiceStudio).
    pub engine: String,
    pub local: LocalConfig,
    pub server: ServerConfig,
    pub devices: DeviceConfig,
    /// La llamada (inglés) → tus audífonos (español).
    pub inbound: DirectionConfig,
    /// Tu micrófono (español) → la llamada (inglés, con la voz elegida).
    pub outbound: DirectionConfig,
    pub vad: VadConfig,
    pub transcript: TranscriptConfig,
    /// Asistente Claude para preguntar sobre la reunión.
    pub claude: crate::assistant::ClaudeConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalConfig {
    /// Hilos de CPU por modelo.
    pub threads: i32,
    /// Carpeta de modelos. Vacío = ~/.local/share/bondlang/models.
    pub models_dir: String,
    /// Pasos de la voz en español (Supertonic): más = mejor calidad, más lento.
    pub tts_steps: i32,
}

impl Default for LocalConfig {
    fn default() -> Self {
        let threads = std::thread::available_parallelism().map(|n| n.get() as i32).unwrap_or(2).clamp(1, 4);
        Self { threads, models_dir: String::new(), tts_steps: 4 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscriptConfig {
    /// Guardar la conversación (original + traducción) en un archivo Markdown.
    pub enabled: bool,
    /// Carpeta. Vacío = ~/Documents/BondLang (o tu carpeta de documentos).
    pub folder: String,
    /// Guardar el audio de lo que dices: tu voz original y la versión que oyó la llamada.
    pub save_audio: bool,
    /// Guardar también el audio de los demás (su voz original y la traducción que oíste).
    /// Apagado por defecto: grabar a otras personas suele requerir su consentimiento.
    pub save_audio_others: bool,
}

impl Default for TranscriptConfig {
    fn default() -> Self {
        Self { enabled: true, folder: String::new(), save_audio: true, save_audio_others: false }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Dirección de VoiceStudio, p. ej. http://127.0.0.1:3900 o la de una PC con GPU.
    pub url: String,
    /// OMNIVOICE_API_KEY (solo para servidores remotos).
    pub api_key: String,
    /// PIN de «Sharing & Remote Access» (solo para servidores remotos).
    pub pin: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// Micrófono del headset (nombre de fuente PipeWire/PulseAudio). Vacío = predeterminado.
    pub mic_source: String,
    /// Audífonos del headset (nombre de salida). Vacío = predeterminada.
    pub headset_sink: String,
    /// Crear/quitar solos los dispositivos virtuales «BondLang-Llamada» y «BondLang-Microfono».
    pub manage_virtual_devices: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DirectionConfig {
    pub enabled: bool,
    /// Idioma que se espera escuchar (ISO 639-1).
    pub from_lang: String,
    /// Idioma al que se traduce.
    pub to_lang: String,
    /// Traducir solo si Whisper detecta `from_lang`. Si no, la frase se ignora
    /// (p. ej. alguien de la llamada habla español: no hace falta traducirlo).
    pub only_from_lang: bool,
    /// Voz de VoiceStudio: id o nombre de un perfil (tu voz clonada), o «default».
    pub voice: String,
    /// Motor TTS («omnivoice», «kittentts», …). Vacío = el activo en VoiceStudio.
    pub tts_model: String,
    pub speed: f32,
    /// Motor de traducción de VoiceStudio («argos», «nllb», «deepl», …). Vacío = el activo.
    pub translate_provider: String,
    /// Volumen del audio original (0 = no pasa nada). Entrada: la voz en inglés de fondo.
    /// Salida: tu voz original hacia la llamada (normalmente 0, filtrada).
    pub passthrough_gain: f32,
    /// Volumen del audio original mientras suena la traducción.
    pub duck_gain: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VadConfig {
    /// Nivel mínimo (dBFS) para considerar que hay voz.
    pub min_level_db: f32,
    /// Cuántos dB por encima del ruido de fondo debe estar la voz.
    pub margin_db: f32,
    /// Voz continua necesaria para empezar una frase.
    pub start_ms: u32,
    /// Silencio que cierra la frase. Menos = menos retraso, pero corta frases a la mitad.
    pub silence_ms: u32,
    /// Frases más cortas que esto se descartan (toses, clics).
    pub min_speech_ms: u32,
    /// Una frase más larga que esto se manda en trozos para no acumular retraso.
    pub max_utterance_ms: u32,
    /// Audio previo que se incluye al detectar voz, para no comerse la primera sílaba.
    pub preroll_ms: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            engine: "local".into(),
            local: LocalConfig::default(),
            server: ServerConfig::default(),
            devices: DeviceConfig::default(),
            inbound: DirectionConfig {
                enabled: true,
                from_lang: "en".into(),
                to_lang: "es".into(),
                only_from_lang: true,
                voice: "default".into(),
                tts_model: String::new(),
                speed: 1.1,
                translate_provider: String::new(),
                passthrough_gain: 0.35,
                duck_gain: 0.12,
            },
            outbound: DirectionConfig {
                enabled: true,
                from_lang: "es".into(),
                to_lang: "en".into(),
                only_from_lang: false,
                voice: "default".into(),
                tts_model: String::new(),
                speed: 1.0,
                translate_provider: String::new(),
                passthrough_gain: 0.0,
                duck_gain: 0.0,
            },
            vad: VadConfig::default(),
            transcript: TranscriptConfig::default(),
            claude: Default::default(),
        }
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self { url: "http://127.0.0.1:3900".into(), api_key: String::new(), pin: String::new() }
    }
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self { mic_source: String::new(), headset_sink: String::new(), manage_virtual_devices: true }
    }
}

impl Default for DirectionConfig {
    fn default() -> Self {
        Config::default().inbound
    }
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            min_level_db: -48.0,
            margin_db: 10.0,
            start_ms: 100,
            silence_ms: 550,
            min_speech_ms: 300,
            max_utterance_ms: 9000,
            preroll_ms: 300,
        }
    }
}
