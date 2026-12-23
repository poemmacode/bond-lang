//! Asistente con Claude sobre la transcripción de la llamada.
//!
//! Llama a la API de Mensajes de Anthropic por HTTP (no hay SDK oficial para Rust), en streaming.
//! La transcripción va en el primer mensaje y la conversación se mantiene: las preguntas siguientes
//! solo añaden lo nuevo, así el prefijo es idéntico y la API lo sirve desde la caché de prompts
//! (más rápido y ~10× más barato en tokens de entrada).

use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const API_URL: &str = "https://api.anthropic.com/v1/messages";
const API_VERSION: &str = "2026-10-21";
/// Reintento en el servidor si un clasificador de seguridad rechaza la petición (opt-in).
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ClaudeConfig {
    /// Clave de la API de Anthropic (platform.claude.com → API keys).
    pub api_key: String,
    pub model: String,
    /// low | medium | high | xhigh | max
    pub effort: String,
    /// Tu nombre, para que «Tú» en la transcripción se entienda como tú (tareas para ti, etc.).
    pub my_name: String,
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self { api_key: String::new(), model: "claude-opus-5-5".into(), effort: "medium".into(), my_name: String::new() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TranscriptFileInfo {
    pub path: String,
    pub name: String,
    /// Segundos Unix de la última modificación.
    pub modified: u64,
    pub bytes: u64,
}

/// Transcripciones de la carpeta, la más reciente primero.
pub fn list_transcripts(folder: &Path) -> Vec<TranscriptFileInfo> {
    let mut out: Vec<TranscriptFileInfo> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some(TranscriptFileInfo {
                path: e.path().display().to_string(),
                name: e.file_name().to_string_lossy().to_string(),
                modified: meta
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                bytes: meta.len(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    out
}

fn system_prompt(my_name: &str) -> String {
    let me = if my_name.trim().is_empty() {
        "la persona que usa la app".to_string()
    } else {
        format!("{} (la persona que usa la app)", my_name.trim())
    };
    format!(
        "Ayudas a entender una reunión o llamada a partir de su transcripción, generada en vivo por \
BondLang (un traductor de voz inglés⇄español). Cada frase tiene hora, quién habló y el texto original; \
debajo, tras «>», la traducción automática.\n\n\
- «Tú» es {me}. «Ellos» agrupa a todas las demás personas de la llamada: la transcripción no separa \
quién es quién dentro de «Ellos». Si te preguntan qué dijo una persona concreta, usa los nombres que \
aparezcan en la conversación (saludos, «gracias, Ana», etc.) para atribuirlo, y di claramente cuando \
la atribución es una inferencia o no se puede saber.\n\
- La transcripción y la traducción son automáticas y pueden tener errores; si algo no tiene sentido, \
dilo en vez de inventarlo.\n\
- Responde en español, breve y al grano, con viñetas cuando ayuden. Cita la hora entre corchetes \
cuando te refieras a un momento concreto.\n\
- Si la pregunta no se puede responder con la transcripción, dilo."
    )
}

/// Conversación con Claude sobre una transcripción.
pub struct ClaudeChat {
    pub transcript_path: PathBuf,
    /// Bytes de la transcripción ya enviados a Claude.
    sent_len: usize,
    messages: Vec<Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AskResult {
    pub text: String,
    pub stop_reason: String,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
}

impl ClaudeChat {
    pub fn new(transcript_path: PathBuf) -> Self {
        Self { transcript_path, sent_len: 0, messages: vec![] }
    }

    /// Hace una pregunta. `on_text` recibe el texto a medida que llega.
    pub async fn ask(
        &mut self,
        cfg: &ClaudeConfig,
        question: &str,
        mut on_text: impl FnMut(&str),
    ) -> Result<AskResult> {
        let key = cfg.api_key.trim();
        if key.is_empty() {
            bail!("Falta la clave de la API de Claude: ponla en Ajustes → Claude.");
        }
        let transcript = std::fs::read_to_string(&self.transcript_path)
            .with_context(|| format!("No pude leer {}", self.transcript_path.display()))?;

        // Primera pregunta: toda la transcripción. Siguientes: solo lo que se añadió desde entonces.
        let user_text = if self.messages.is_empty() {
            format!("<transcripcion>\n{transcript}\n</transcripcion>\n\n{question}")
        } else if transcript.len() > self.sent_len && transcript.is_char_boundary(self.sent_len) {
            let new_part = &transcript[self.sent_len..];
            format!("<transcripcion_nueva>\nFrases añadidas desde mi última pregunta:\n{new_part}\n</transcripcion_nueva>\n\n{question}")
        } else {
            question.to_string()
        };

        let mut messages = self.messages.clone();
        messages.push(json!({ "role": "user", "content": [{ "type": "text", "text": user_text }] }));

        let model = if cfg.model.trim().is_empty() { "claude-opus-5-5" } else { cfg.model.trim() };
        let effort = if cfg.effort.trim().is_empty() { "medium" } else { cfg.effort.trim() };
        let body = json!({
            "model": model,
            "max_tokens": 64000,
            "stream": true,
            "system": system_prompt(&cfg.my_name),
            // Caché automática en el último bloque: la transcripción y la conversación previa se reutilizan.
            "cache_control": { "type": "ephemeral" },
            "output_config": { "effort": effort },
            "fallbacks": "default",
            "messages": messages,
        });

        let http = reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build()?;
        let resp = http
            .post(API_URL)
            .header("x-api-key", key)
            .header("anthropic-version", API_VERSION)
            .header("anthropic-beta", FALLBACK_BETA)
            .json(&body)
            .timeout(Duration::from_secs(600))
            .send()
            .await
            .context("No pude conectar con la API de Claude (¿hay internet?)")?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(String::from))
                .unwrap_or_else(|| text.chars().take(300).collect());
            match status.as_u16() {
                401 => bail!("La clave de la API de Claude no es válida ({msg})."),
                403 => bail!("Tu clave no tiene permiso para este modelo ({msg})."),
                404 => bail!("Modelo no encontrado: «{model}» ({msg})."),
                429 => bail!("Límite de uso de la API alcanzado; espera un momento ({msg})."),
                529 => bail!("Claude está saturado ahora mismo; prueba en unos segundos."),
                _ => bail!("La API de Claude respondió {status}: {msg}"),
            }
        }

        let mut stream = resp.bytes_stream();
        let mut parser = SseParser::default();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("Se cortó la respuesta de Claude")?;
            parser.feed(&chunk, &mut on_text)?;
        }
        let content = parser.history_content();
        let (answer, mut result) = (parser.answer, parser.result);

        if result.stop_reason == "refusal" {
            bail!("Claude declinó responder a esta pregunta.");
        }
        if answer.trim().is_empty() {
            bail!("Claude no devolvió texto (motivo: {}).", if result.stop_reason.is_empty() { "desconocido" } else { &result.stop_reason });
        }

        // Guardar el turno para que las siguientes preguntas reutilicen el prefijo en caché.
        self.messages = messages;
        self.messages.push(json!({ "role": "assistant", "content": content }));
        self.sent_len = transcript.len();
        result.text = answer;
        Ok(result)
    }
}

/// Lector del stream SSE de la API de Mensajes.
/// Guarda bytes (no texto) hasta tener un evento completo: así una «á» partida entre dos
/// trozos de red no se convierte en «�».
#[derive(Default)]
struct SseParser {
    buf: Vec<u8>,
    /// Bloques completos de la respuesta (texto, razonamiento con su firma, «fallback»…):
    /// hay que devolverlos tal cual en el historial; quitar los de razonamiento rompe el turno.
    blocks: std::collections::BTreeMap<u64, Value>,
    answer: String,
    result: AskResult,
}

impl SseParser {
    fn feed(&mut self, bytes: &[u8], on_text: &mut impl FnMut(&str)) -> Result<()> {
        self.buf.extend_from_slice(bytes);
        while let Some(pos) = self.buf.windows(2).position(|w| w == b"\n\n") {
            let event: Vec<u8> = self.buf.drain(..pos + 2).collect();
            let event = String::from_utf8_lossy(&event);
            for line in event.lines() {
                let Some(data) = line.strip_prefix("data: ") else { continue };
                let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
                self.apply(&v, on_text)?;
            }
        }
        Ok(())
    }

    fn apply(&mut self, v: &Value, on_text: &mut impl FnMut(&str)) -> Result<()> {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &v["message"]["usage"];
                self.result.input_tokens =
                    u["input_tokens"].as_u64().unwrap_or(0) + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                self.result.cache_read_tokens = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
            }
            "content_block_start" => {
                self.blocks.insert(v["index"].as_u64().unwrap_or(0), v["content_block"].clone());
            }
            "content_block_delta" => {
                let idx = v["index"].as_u64().unwrap_or(0);
                let Some(block) = self.blocks.get_mut(&idx) else { return Ok(()) };
                let append = |block: &mut Value, field: &str, piece: &str| {
                    let cur = block[field].as_str().unwrap_or("").to_string();
                    block[field] = Value::String(cur + piece);
                };
                let d = &v["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("");
                        append(block, "text", t);
                        // Solo el texto se muestra (no el razonamiento ni los bloques «fallback»).
                        self.answer.push_str(t);
                        on_text(t);
                    }
                    "thinking_delta" => append(block, "thinking", d["thinking"].as_str().unwrap_or("")),
                    "signature_delta" => append(block, "signature", d["signature"].as_str().unwrap_or("")),
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.result.stop_reason = r.to_string();
                }
                self.result.output_tokens = v["usage"]["output_tokens"].as_u64().unwrap_or(self.result.output_tokens);
            }
            "error" => {
                let msg = v.pointer("/error/message").and_then(|m| m.as_str()).unwrap_or("error desconocido");
                bail!("Claude devolvió un error a mitad de la respuesta: {msg}");
            }
            _ => {}
        }
        Ok(())
    }

    /// Contenido del turno para el historial. Si el modelo cambió a mitad de respuesta (bloque
    /// «fallback»), antes de ese bloque solo se conservan el texto y el propio bloque «fallback».
    fn history_content(&self) -> Vec<Value> {
        let blocks: Vec<&Value> = self.blocks.values().collect();
        let last_fallback = blocks.iter().rposition(|b| b["type"] == "fallback");
        blocks
            .iter()
            .enumerate()
            .filter(|(i, b)| match last_fallback {
                Some(fb) if *i < fb => matches!(b["type"].as_str(), Some("text") | Some("fallback")),
                _ => true,
            })
            .map(|(_, b)| (*b).clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sse(events: &[Value]) -> Vec<u8> {
        events.iter().map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e)).collect::<String>().into_bytes()
    }

    #[test]
    fn parses_stream_with_thinking_and_split_utf8() {
        let bytes = sse(&[
            json!({"type":"message_start","message":{"usage":{"input_tokens":20,"cache_creation_input_tokens":5000,"cache_read_input_tokens":0}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"abc"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Decisión: "}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lanzar el piloto en enero."}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":42}}),
            json!({"type":"message_stop"}),
        ]);
        let mut p = SseParser::default();
        let mut shown = String::new();
        // Trozos de 7 bytes: parten la «ó» y los eventos por la mitad.
        for chunk in bytes.chunks(7) {
            p.feed(chunk, &mut |t: &str| shown.push_str(t)).unwrap();
        }
        assert_eq!(shown, "Decisión: lanzar el piloto en enero.");
        assert_eq!(p.answer, shown);
        assert_eq!(p.result.stop_reason, "end_turn");
        assert_eq!(p.result.input_tokens, 5020);
        assert_eq!(p.result.output_tokens, 42);
        let content = p.history_content();
        assert_eq!(content.len(), 2, "el bloque de razonamiento se conserva");
        assert_eq!(content[0]["type"], "thinking");
        assert_eq!(content[0]["signature"], "abc");
        assert_eq!(content[1]["text"], shown);
    }

    #[test]
    fn drops_thinking_before_fallback_boundary() {
        let mut p = SseParser::default();
        let bytes = sse(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":"s1"}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Parcial "}}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"fallback","from":{"model":"a"},"to":{"model":"b"}}}),
            json!({"type":"content_block_start","index":3,"content_block":{"type":"thinking","thinking":"","signature":"s2"}}),
            json!({"type":"content_block_start","index":4,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":4,"delta":{"type":"text_delta","text":"resto"}}),
        ]);
        p.feed(&bytes, &mut |_: &str| {}).unwrap();
        let types: Vec<String> = p.history_content().iter().map(|b| b["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types, ["text", "fallback", "thinking", "text"]);
    }

    #[test]
    fn mid_stream_error_is_reported() {
        let mut p = SseParser::default();
        let bytes = sse(&[json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}})]);
        let e = p.feed(&bytes, &mut |_: &str| {}).unwrap_err();
        assert!(e.to_string().contains("Overloaded"));
    }
}
