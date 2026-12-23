//! Catálogo de modelos del motor local y su descarga.

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Archive {
    TarBz2,
    /// Paquete .argosmodel (zip con una carpeta dentro).
    ArgosZip,
}

pub struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub purpose: &'static str,
    pub url: &'static str,
    pub size_mb: u32,
    /// Carpeta dentro de la carpeta de modelos.
    pub dir: &'static str,
    pub archive: Archive,
    /// Archivo que debe existir para dar el modelo por instalado.
    pub check: &'static str,
    /// Licencia, para mostrarla.
    pub license: &'static str,
}

pub const STT: &str = "stt";
pub const MT_EN_ES: &str = "mt-en-es";
pub const MT_ES_EN: &str = "mt-es-en";
pub const TTS: &str = "tts";
pub const TTS_CLONE: &str = "tts-clone";

pub const CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: STT,
        name: "Parakeet TDT 0.6B v3",
        purpose: "Transcripción (inglés y español)",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
        size_mb: 466,
        dir: "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
        archive: Archive::TarBz2,
        check: "encoder.int8.onnx",
        license: "CC-BY-4.0",
    },
    ModelSpec {
        id: MT_EN_ES,
        name: "Argos inglés → español",
        purpose: "Traducción de lo que oyes",
        url: "https://argos-net.com/v1/translate-en_es-1_0.argosmodel",
        size_mb: 90,
        dir: "argos/en_es",
        archive: Archive::ArgosZip,
        check: "model/model.bin",
        license: "CC0 / MIT",
    },
    ModelSpec {
        id: MT_ES_EN,
        name: "Argos español → inglés",
        purpose: "Traducción de lo que dices",
        url: "https://argos-net.com/v1/translate-es_en-1_9.argosmodel",
        size_mb: 90,
        dir: "argos/es_en",
        archive: Archive::ArgosZip,
        check: "model/model.bin",
        license: "CC0 / MIT",
    },
    ModelSpec {
        id: TTS,
        name: "Supertonic 3",
        purpose: "Voz en español (y voces en inglés)",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-supertonic-3-tts-int8-2026-05-11.tar.bz2",
        size_mb: 123,
        dir: "sherpa-onnx-supertonic-3-tts-int8-2026-05-11",
        archive: Archive::TarBz2,
        check: "tts.json",
        license: "ver LICENSE del modelo",
    },
    ModelSpec {
        id: TTS_CLONE,
        name: "Pocket TTS",
        purpose: "Tu voz clonada en inglés",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/sherpa-onnx-pocket-tts-int8-2026-01-26.tar.bz2",
        size_mb: 94,
        dir: "sherpa-onnx-pocket-tts-int8-2026-01-26",
        archive: Archive::TarBz2,
        check: "lm_main.int8.onnx",
        license: "CC-BY-4.0",
    },
];

pub fn spec(id: &str) -> Option<&'static ModelSpec> {
    CATALOG.iter().find(|m| m.id == id)
}

/// Windows: %LOCALAPPDATA%\BondLang\models (las voces quedan al lado, en ...\BondLang\voices).
#[cfg(windows)]
pub fn default_models_dir() -> PathBuf {
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData\\Local"));
    data.join("BondLang").join("models")
}

/// Carpeta personal: HOME (Linux/Mac) o USERPROFILE (Windows).
fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default())
}

#[cfg(not(windows))]
pub fn default_models_dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"));
    data.join("bondlang/models")
}

pub fn resolve_models_dir(configured: &str) -> PathBuf {
    if configured.trim().is_empty() {
        default_models_dir()
    } else {
        PathBuf::from(configured.trim())
    }
}

/// Copias ya presentes en esta computadora (de VoiceStudio o Argos Translate): se usan sin descargar.
fn existing_copies(id: &str) -> Vec<PathBuf> {
    let home = home();
    match id {
        STT => {
            let snaps = home.join(".cache/huggingface/hub/models--csukuangfj--sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/snapshots");
            std::fs::read_dir(snaps).into_iter().flatten().flatten().map(|e| e.path()).collect()
        }
        MT_EN_ES => vec![home.join(".local/share/argos-translate/packages/en_es")],
        MT_ES_EN => vec![home.join(".local/share/argos-translate/packages/es_en")],
        _ => vec![],
    }
}

/// Carpeta del modelo si está instalado (en la carpeta de modelos o una copia existente).
pub fn find(models_dir: &Path, id: &str) -> Option<PathBuf> {
    let spec = spec(id)?;
    std::iter::once(models_dir.join(spec.dir))
        .chain(existing_copies(id))
        .find(|d| d.join(spec.check).exists())
}

#[derive(Serialize, Clone, Debug)]
pub struct ModelStatus {
    pub id: String,
    pub name: String,
    pub purpose: String,
    pub size_mb: u32,
    pub license: String,
    pub installed: bool,
    pub path: String,
}

pub fn status(models_dir: &Path) -> Vec<ModelStatus> {
    CATALOG
        .iter()
        .map(|m| {
            let found = find(models_dir, m.id);
            ModelStatus {
                id: m.id.into(),
                name: m.name.into(),
                purpose: m.purpose.into(),
                size_mb: m.size_mb,
                license: m.license.into(),
                installed: found.is_some(),
                path: found.map(|p| p.display().to_string()).unwrap_or_default(),
            }
        })
        .collect()
}

/// Descarga e instala un modelo. `progress(bytes, total)` se llama durante la descarga.
pub async fn download(models_dir: &Path, id: &str, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
    let spec = spec(id).with_context(|| format!("modelo desconocido: {id}"))?;
    let target = models_dir.join(spec.dir);
    if target.join(spec.check).exists() {
        return Ok(target);
    }
    let tmp = models_dir.join(".descargas");
    tokio::fs::create_dir_all(&tmp).await?;
    let part = tmp.join(format!("{id}.part"));

    let resp = reqwest::Client::builder()
        .user_agent("BondLang")
        .build()?
        .get(spec.url)
        .send()
        .await
        .with_context(|| format!("No pude descargar {}", spec.name))?;
    if !resp.status().is_success() {
        bail!("Descarga de {} falló: HTTP {}", spec.name, resp.status());
    }
    let total = resp.content_length().unwrap_or(spec.size_mb as u64 * 1_048_576);
    let mut file = tokio::fs::File::create(&part).await?;
    let mut done = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.with_context(|| format!("Se cortó la descarga de {}", spec.name))?;
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        progress(done, total);
    }
    file.flush().await?;
    drop(file);

    // Extraer en una carpeta temporal y mover al final: así nunca queda un modelo a medias.
    let staging = tmp.join(format!("{id}.dir"));
    let _ = tokio::fs::remove_dir_all(&staging).await;
    tokio::fs::create_dir_all(&staging).await?;
    #[cfg(not(windows))]
    let (prog, args): (String, Vec<String>) = match spec.archive {
        Archive::TarBz2 => ("tar".into(), vec!["-xjf".into(), part.display().to_string(), "-C".into(), staging.display().to_string()]),
        Archive::ArgosZip => ("unzip".into(), vec!["-q".into(), part.display().to_string(), "-d".into(), staging.display().to_string()]),
    };
    // Windows no trae unzip: su tar.exe (bsdtar) abre tanto .tar.bz2 como .zip. Se usa el del sistema
    // por su ruta completa, porque el tar de Git for Windows confunde «C:\...» con un servidor remoto.
    #[cfg(windows)]
    let (prog, args): (String, Vec<String>) = {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        let tar = root.join("System32").join("tar.exe").display().to_string();
        (tar, vec!["-xf".into(), part.display().to_string(), "-C".into(), staging.display().to_string()])
    };
    let mut cmd = tokio::process::Command::new(&prog);
    cmd.args(&args);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: sin ventana de consola
    let st = cmd.status().await.with_context(|| format!("No pude ejecutar {prog}"))?;
    if !st.success() {
        bail!("No pude descomprimir {} ({prog} terminó con {st})", spec.name);
    }
    // El archivo trae una sola carpeta dentro: esa es el modelo.
    let inner = std::fs::read_dir(&staging)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join(spec.check).exists())
        .with_context(|| format!("El paquete de {} no tiene la forma esperada", spec.name))?;
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let _ = tokio::fs::remove_dir_all(&target).await;
    tokio::fs::rename(&inner, &target).await?;
    let _ = tokio::fs::remove_dir_all(&staging).await;
    let _ = tokio::fs::remove_file(&part).await;
    Ok(target)
}
