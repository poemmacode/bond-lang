//! Guarda la transcripción de la llamada en un archivo Markdown, frase por frase.
//!
//! Se escribe una línea por frase cuando termina de procesarse (cuando se dijo la traducción,
//! se ignoró o falló), con hora, quién habló, el original y la traducción. Cada frase se
//! escribe en cuanto termina, así un cierre inesperado no pierde lo anterior.

use crate::pipeline::{Direction, Event, EventSink};
use anyhow::{Context, Result};
use chrono::Local;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Carpeta por defecto en Windows: Documentos\BondLang.
#[cfg(windows)]
pub fn default_folder() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Documents").join("BondLang")
}

/// Carpeta por defecto: ~/Documents/BondLang (o la carpeta de documentos de XDG).
#[cfg(not(windows))]
pub fn default_folder() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let docs = std::process::Command::new("xdg-user-dir")
        .arg("DOCUMENTS")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| !p.as_os_str().is_empty() && p != &home)
        .unwrap_or_else(|| home.join("Documents"));
    docs.join("BondLang")
}

pub fn resolve_folder(folder: &str) -> PathBuf {
    if folder.trim().is_empty() {
        default_folder()
    } else {
        PathBuf::from(folder.trim())
    }
}

struct State {
    file: File,
    written: HashSet<u64>,
    /// Frases ya transcritas que aún no terminan (si se detiene la llamada, se escriben igual).
    pending: BTreeMap<u64, Event>,
    /// Índice de la llamada (frases + audios), se reescribe en `llamada-….json`.
    index: BTreeMap<u64, IndexLine>,
}

#[derive(Serialize, Clone, Default)]
struct IndexLine {
    id: u64,
    time: String,
    dir: String,
    language: String,
    original: String,
    translated: String,
    stage: String,
    note: String,
    /// Rutas relativas a la carpeta de transcripciones.
    audio_original: String,
    audio_translated: String,
}

#[derive(Serialize)]
struct Index<'a> {
    started: &'a str,
    transcript: &'a str,
    lines: Vec<&'a IndexLine>,
}

/// Guarda el audio de cada frase en la carpeta de la llamada (`llamada-…/`).
pub struct AudioSaver {
    folder: PathBuf,
    subdir: String,
    pub inbound: bool,
    pub outbound: bool,
}

impl AudioSaver {
    /// Guarda un WAV y devuelve su ruta relativa a la carpeta de transcripciones.
    pub fn save(&self, id: u64, dir: Direction, kind: &str, pcm: &[i16], rate: u32) -> Result<String> {
        let who = match dir {
            Direction::Inbound => "ellos",
            Direction::Outbound => "tu",
        };
        let rel = format!("{}/{id:04}-{who}-{kind}.wav", self.subdir);
        let path = self.folder.join(&rel);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::write(&path, crate::voicestudio::wav_bytes(pcm, rate))?;
        Ok(rel)
    }

    pub fn enabled(&self, dir: Direction) -> bool {
        match dir {
            Direction::Inbound => self.inbound,
            Direction::Outbound => self.outbound,
        }
    }
}

/// Envuelve otro `EventSink`: le pasa todos los eventos y además escribe las frases terminadas.
pub struct TranscriptSink {
    inner: Arc<dyn EventSink>,
    state: Mutex<State>,
    path: PathBuf,
    started: String,
}

fn dir_name(d: Direction) -> &'static str {
    match d {
        Direction::Inbound => "inbound",
        Direction::Outbound => "outbound",
    }
}

impl TranscriptSink {
    pub fn create(folder: &Path, inner: Arc<dyn EventSink>) -> Result<Self> {
        std::fs::create_dir_all(folder)
            .with_context(|| format!("No pude crear la carpeta de transcripciones {}", folder.display()))?;
        let now = Local::now();
        let path = folder.join(format!("llamada-{}.md", now.format("%Y-%m-%d_%H-%M-%S")));
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("No pude crear {}", path.display()))?;
        writeln!(file, "# Llamada — {}\n", now.format("%d/%m/%Y %H:%M"))?;
        writeln!(file, "_Transcripción de BondLang. «Ellos» = la llamada, «Tú» = tu micrófono._\n")?;
        file.flush()?;
        Ok(Self {
            inner,
            state: Mutex::new(State { file, written: HashSet::new(), pending: BTreeMap::new(), index: BTreeMap::new() }),
            path,
            started: now.format("%Y-%m-%d %H:%M:%S").to_string(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Ruta del índice JSON de esta llamada.
    pub fn index_path(&self) -> PathBuf {
        self.path.with_extension("json")
    }

    /// Quien guarda los audios de esta llamada (en `llamada-…/` junto al .md).
    pub fn audio_saver(&self, inbound: bool, outbound: bool) -> AudioSaver {
        AudioSaver {
            folder: self.path.parent().map(Path::to_path_buf).unwrap_or_default(),
            subdir: self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
            inbound,
            outbound,
        }
    }

    fn update_index(&self, ev: &Event) {
        let Ok(mut st) = self.state.lock() else { return };
        match ev {
            Event::Line { id, dir, stage, original, language, translated, note, .. } => {
                if original.trim().is_empty() {
                    return;
                }
                // Una frase terminada no vuelve a un estado anterior.
                if st.index.get(id).is_some_and(|e| matches!(e.stage.as_str(), "done" | "skipped" | "error"))
                    && !matches!(stage.as_str(), "done" | "skipped" | "error")
                {
                    return;
                }
                let e = st.index.entry(*id).or_default();
                e.id = *id;
                if e.time.is_empty() {
                    e.time = Local::now().format("%H:%M:%S").to_string();
                }
                e.dir = dir_name(*dir).into();
                e.language = language.clone();
                e.original = original.trim().into();
                if !translated.trim().is_empty() {
                    e.translated = translated.trim().into();
                }
                e.stage = stage.clone();
                e.note = note.clone();
            }
            Event::Audio { id, dir, kind, file } => {
                let e = st.index.entry(*id).or_default();
                e.id = *id;
                e.dir = dir_name(*dir).into();
                if kind == "original" {
                    e.audio_original = file.clone();
                } else {
                    e.audio_translated = file.clone();
                }
            }
            _ => return,
        }
        // Solo frases con texto (los audios llegan antes de que la frase termine).
        let lines: Vec<&IndexLine> = st.index.values().filter(|l| !l.original.is_empty()).collect();
        let name = self.path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let idx = Index { started: &self.started, transcript: &name, lines };
        if let Ok(json) = serde_json::to_string_pretty(&idx) {
            let tmp = self.index_path().with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, self.index_path());
            }
        }
    }

    fn write_line(&self, ev: &Event) {
        let Event::Line { id, stage, original, .. } = ev else { return };
        if original.trim().is_empty() {
            return;
        }
        let Ok(mut st) = self.state.lock() else { return };
        if !matches!(stage.as_str(), "done" | "skipped" | "error") {
            if !st.written.contains(id) {
                st.pending.insert(*id, ev.clone());
            }
            return;
        }
        st.pending.remove(id);
        Self::write_entry(&mut st, ev);
    }

    fn write_entry(st: &mut State, ev: &Event) {
        let Event::Line { id, dir, stage, original, language, translated, note, .. } = ev else { return };
        if !st.written.insert(*id) {
            return;
        }
        let who = match dir {
            Direction::Inbound => "Ellos",
            Direction::Outbound => "Tú",
        };
        let lang = if language.is_empty() { String::new() } else { format!(" ({})", language.to_uppercase()) };
        let mut text = format!("**[{}] {who}{lang}:** {}\n", Local::now().format("%H:%M:%S"), original.trim());
        if !translated.trim().is_empty() && translated.trim() != original.trim() {
            text.push_str(&format!("> {}\n", translated.trim()));
        }
        match stage.as_str() {
            "done" => {}
            "skipped" => text.push_str(&format!("> _(sin traducir: {note})_\n")),
            "error" => text.push_str(&format!("> _(error: {note})_\n")),
            _ => text.push_str("> _(la llamada se detuvo antes de terminar esta frase)_\n"),
        }
        text.push('\n');
        let _ = st.file.write_all(text.as_bytes()).and_then(|_| st.file.flush());
    }

    fn write_footer(&self) {
        if let Ok(mut st) = self.state.lock() {
            let pending: Vec<Event> = std::mem::take(&mut st.pending).into_values().collect();
            for ev in &pending {
                Self::write_entry(&mut st, ev);
            }
            let _ = writeln!(st.file, "---\n_Fin: {}_", Local::now().format("%H:%M:%S"));
            let _ = st.file.flush();
        }
    }
}

impl EventSink for TranscriptSink {
    fn emit(&self, ev: Event) {
        self.write_line(&ev);
        self.update_index(&ev);
        self.inner.emit(ev);
    }
}

impl Drop for TranscriptSink {
    fn drop(&mut self) {
        self.write_footer();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: u64, dir: Direction, stage: &str, orig: &str, tr: &str, note: &str) -> Event {
        Event::Line {
            id,
            dir,
            stage: stage.into(),
            original: orig.into(),
            language: if dir == Direction::Inbound { "en".into() } else { "es".into() },
            translated: tr.into(),
            note: note.into(),
            stt_ms: 0,
            translate_ms: 0,
            first_audio_ms: 0,
            audio_secs: 0.0,
        }
    }

    #[test]
    fn writes_finished_lines_once() {
        let dir = std::env::temp_dir().join(format!("bondlang-test-{}", std::process::id()));
        let forwarded = Arc::new(Mutex::new(0usize));
        let f2 = forwarded.clone();
        let inner: Arc<dyn EventSink> = Arc::new(move |_ev: Event| *f2.lock().unwrap() += 1);
        let t = TranscriptSink::create(&dir, inner).unwrap();
        let path = t.path().to_path_buf();
        t.emit(line(1, Direction::Inbound, "translating", "Hello there", "", ""));
        t.emit(line(1, Direction::Inbound, "done", "Hello there", "Hola", ""));
        t.emit(line(1, Direction::Inbound, "done", "Hello there", "Hola", ""));
        t.emit(line(2, Direction::Outbound, "done", "Sí, claro", "Yes, sure", ""));
        t.emit(line(3, Direction::Inbound, "skipped", "Buenos días", "", "no está en EN"));
        t.emit(line(4, Direction::Inbound, "error", "", "", "timeout"));
        t.emit(line(5, Direction::Outbound, "translating", "Esto quedó a medias", "", ""));
        let saver = t.audio_saver(false, true);
        let rel = saver.save(2, Direction::Outbound, "traduccion", &[0, 100, -100], 24_000).unwrap();
        t.emit(Event::Audio { id: 2, dir: Direction::Outbound, kind: "traduccion".into(), file: rel.clone() });
        let index: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(t.index_path()).unwrap()).unwrap();
        assert!(dir.join(&rel).exists());
        drop(t);
        let s = std::fs::read_to_string(&path).unwrap();
        let lines = index["lines"].as_array().unwrap();
        assert_eq!(lines.len(), 4, "{index}");
        assert_eq!(lines[3]["stage"], "translating");
        assert_eq!(lines[1]["translated"], "Yes, sure");
        assert_eq!(lines[1]["audio_translated"], rel);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(*forwarded.lock().unwrap(), 8, "todos los eventos llegan a la interfaz");
        assert!(s.contains("Esto quedó a medias\n> _(la llamada se detuvo antes de terminar esta frase)_"));
        assert_eq!(s.matches("Hello there").count(), 1);
        assert!(s.contains("Ellos (EN):** Hello there\n> Hola"));
        assert!(s.contains("Tú (ES):** Sí, claro\n> Yes, sure"));
        assert!(s.contains("sin traducir: no está en EN"));
        assert!(!s.contains("timeout"), "frases sin texto no se escriben");
        assert!(s.contains("_Fin: "));
        println!("{s}");
    }
}
