//! Audio en Linux a través de PipeWire/PulseAudio (`pactl`, `parec`, `pacat`).
//!
//! Dispositivos virtuales que crea BondLang:
//! - Salida  «BondLang-Llamada»   (`bondlang_llamada`): pon aquí el altavoz de Meet/Zoom.
//!   BondLang escucha su monitor, traduce y te lo manda a los audífonos.
//! - Entrada «BondLang-Microfono» (`bondlang_mic`): elígelo como micrófono en Meet/Zoom.
//!   Solo suena por ahí la voz traducida (tu voz original queda filtrada).

use anyhow::{bail, Context, Result};
use super::{Device, Devices, PlaybackStream};
use serde_json::Value;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub const CALL_SINK: &str = "bondlang_llamada";
pub const MIC_SINK: &str = "bondlang_mic_interno";
pub const MIC_SOURCE: &str = "bondlang_mic";

/// Dispositivo que BondLang escucha para traducir la llamada.
pub fn call_capture_device() -> String {
    format!("{CALL_SINK}.monitor")
}

/// Dispositivo donde BondLang pone tu voz traducida.
pub fn mic_output_device() -> String {
    MIC_SINK.to_string()
}

async fn pactl(args: &[&str]) -> Result<String> {
    let out = Command::new("pactl")
        .args(args)
        .output()
        .await
        .context("No pude ejecutar «pactl». Instala pulseaudio-utils (Debian/Ubuntu: sudo apt install pulseaudio-utils).")?;
    if !out.status.success() {
        bail!("pactl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

async fn pactl_json(args: &[&str]) -> Result<Value> {
    let mut full = vec!["-f", "json"];
    full.extend_from_slice(args);
    let s = pactl(&full).await?;
    serde_json::from_str(&s).with_context(|| format!("Salida JSON inesperada de pactl {}", args.join(" ")))
}

fn str_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

pub async fn list_devices() -> Result<Devices> {
    let srcs = pactl_json(&["list", "sources"]).await?;
    let sinks = pactl_json(&["list", "sinks"]).await?;
    let map = |v: &Value, sources: bool| -> Vec<Device> {
        v.as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                let name = str_of(d, "name");
                let monitor_of = d.get("monitor_of_sink").and_then(|m| m.as_str()).unwrap_or("");
                Device {
                    description: str_of(d, "description"),
                    is_monitor: sources && (name.ends_with(".monitor") || (!monitor_of.is_empty() && monitor_of != "n/a")),
                    is_bondlang: name.starts_with("bondlang_"),
                    name,
                }
            })
            .collect()
    };
    let sources = map(&srcs, true);
    let sinks = map(&sinks, false);
    let virtual_ready = sinks.iter().any(|d| d.name == CALL_SINK) && sources.iter().any(|d| d.name == MIC_SOURCE);
    Ok(Devices {
        default_source: pactl(&["get-default-source"]).await.unwrap_or_default().trim().to_string(),
        default_sink: pactl(&["get-default-sink"]).await.unwrap_or_default().trim().to_string(),
        sources,
        sinks,
        virtual_ready,
        mic_label: "BondLang-Microfono".into(),
        call_label: "BondLang-Llamada".into(),
        can_create_virtual: true,
        can_move_streams: true,
        virtual_driver: String::new(),
    })
}

/// Crea los dispositivos virtuales si no existen (también recupera los de una sesión anterior).
pub async fn ensure_virtual_devices() -> Result<()> {
    let d = list_devices().await?;
    if !d.sinks.iter().any(|s| s.name == CALL_SINK) {
        pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={CALL_SINK}"),
            "sink_properties=device.description=BondLang-Llamada",
            "rate=48000",
            "channels=2",
        ])
        .await?;
    }
    if !d.sinks.iter().any(|s| s.name == MIC_SINK) {
        pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={MIC_SINK}"),
            "sink_properties=device.description=BondLang-Mic-Interno",
            "rate=48000",
            "channels=1",
        ])
        .await?;
    }
    if !d.sources.iter().any(|s| s.name == MIC_SOURCE) {
        // Una fuente «de verdad» (no un monitor): Chrome/Meet y Zoom la listan como micrófono.
        pactl(&[
            "load-module",
            "module-remap-source",
            &format!("master={MIC_SINK}.monitor"),
            &format!("source_name={MIC_SOURCE}"),
            "source_properties=device.description=BondLang-Microfono",
        ])
        .await?;
    }
    Ok(())
}

/// Quita los módulos de BondLang (los busca por nombre, aunque sean de otra sesión).
pub async fn remove_virtual_devices() -> Result<()> {
    // El JSON de pactl (en PipeWire) no trae el número de módulo: se usa el listado corto en texto.
    let mods = pactl(&["list", "short", "modules"]).await?;
    let mut ids: Vec<(u32, bool)> = vec![];
    for line in mods.lines() {
        let mut cols = line.splitn(3, '\t');
        let (Some(id), Some(_name), Some(arg)) = (cols.next(), cols.next(), cols.next()) else { continue };
        if arg.contains("bondlang_") {
            if let Ok(id) = id.trim().parse::<u32>() {
                ids.push((id, arg.contains("source_name=")));
            }
        }
    }
    // Primero la fuente remapeada, luego las salidas.
    ids.sort_by_key(|(_, is_source)| !*is_source);
    for (id, _) in ids {
        let _ = pactl(&["unload-module", &id.to_string()]).await;
    }
    Ok(())
}

pub async fn list_playback_streams() -> Result<Vec<PlaybackStream>> {
    let v = pactl_json(&["list", "sink-inputs"]).await?;
    let sinks = pactl_json(&["list", "short", "sinks"]).await?;
    let sink_name = |idx: u64| -> String {
        sinks
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s.get("index").and_then(|i| i.as_u64()) == Some(idx))
            .map(|s| str_of(s, "name"))
            .unwrap_or_default()
    };
    let mut out = vec![];
    for s in v.as_array().into_iter().flatten() {
        let props = s.get("properties").cloned().unwrap_or(Value::Null);
        let app = str_of(&props, "application.name");
        if app == "BondLang" || str_of(&props, "application.process.binary") == "pacat" {
            continue;
        }
        let sink = sink_name(s.get("sink").and_then(|i| i.as_u64()).unwrap_or(u64::MAX));
        out.push(PlaybackStream {
            index: s.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as u32,
            app,
            media: str_of(&props, "media.name"),
            in_call_sink: sink == CALL_SINK,
            sink,
        });
    }
    Ok(out)
}

/// Mueve el audio de una app (p. ej. Chrome con Meet, o Zoom) a otra salida.
pub async fn move_stream(index: u32, sink: &str) -> Result<()> {
    pactl(&["move-sink-input", &index.to_string(), sink]).await.map(|_| ())
}

/// Captura PCM s16le mono de una fuente (o del monitor de una salida).
pub struct Capture {
    _child: Child,
    stdout: ChildStdout,
}

impl Capture {
    pub fn spawn(device: &str, rate: u32, stream_name: &str) -> Result<Self> {
        let mut cmd = Command::new("parec");
        cmd.args([
            "--format=s16le",
            &format!("--rate={rate}"),
            "--channels=1",
            "--raw",
            "--latency-msec=20",
            "--client-name=BondLang",
            &format!("--stream-name={stream_name}"),
        ]);
        if !device.is_empty() {
            cmd.arg(format!("--device={device}"));
        }
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("No pude ejecutar «parec» (paquete pulseaudio-utils).")?;
        let stdout = child.stdout.take().context("parec sin stdout")?;
        Ok(Self { _child: child, stdout })
    }

    /// Lee exactamente `out.len()` muestras.
    pub async fn read_frame(&mut self, out: &mut [i16], scratch: &mut Vec<u8>) -> Result<()> {
        scratch.resize(out.len() * 2, 0);
        self.stdout.read_exact(scratch).await.context("La captura de audio se cerró")?;
        for (i, s) in out.iter_mut().enumerate() {
            *s = i16::from_le_bytes([scratch[2 * i], scratch[2 * i + 1]]);
        }
        Ok(())
    }
}

/// Reproduce PCM s16le mono en una salida.
pub struct Player {
    _child: Child,
    stdin: ChildStdin,
    carry: Option<u8>,
}

impl Player {
    pub fn spawn(device: &str, rate: u32, stream_name: &str) -> Result<Self> {
        let mut cmd = Command::new("pacat");
        cmd.args([
            "--playback",
            "--format=s16le",
            &format!("--rate={rate}"),
            "--channels=1",
            "--raw",
            "--latency-msec=40",
            "--client-name=BondLang",
            &format!("--stream-name={stream_name}"),
        ]);
        if !device.is_empty() {
            cmd.arg(format!("--device={device}"));
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("No pude ejecutar «pacat» (paquete pulseaudio-utils).")?;
        let stdin = child.stdin.take().context("pacat sin stdin")?;
        Ok(Self { _child: child, stdin, carry: None })
    }

    /// Escribe bytes crudos; si llega un número impar de bytes guarda el sobrante.
    pub async fn write_bytes(&mut self, data: &[u8]) -> Result<()> {
        let mut buf = Vec::with_capacity(data.len() + 1);
        if let Some(b) = self.carry.take() {
            buf.push(b);
        }
        buf.extend_from_slice(data);
        if buf.len() % 2 == 1 {
            self.carry = buf.pop();
        }
        self.stdin.write_all(&buf).await.context("La reproducción de audio se cerró")?;
        Ok(())
    }

    pub async fn write_samples(&mut self, samples: &[i16]) -> Result<()> {
        let mut buf = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        self.stdin.write_all(&buf).await.context("La reproducción de audio se cerró")?;
        Ok(())
    }

    /// Cierra la entrada y espera a que termine de sonar.
    pub async fn finish(mut self) -> Result<()> {
        self.stdin.shutdown().await.ok();
        drop(self.stdin);
        let _ = self._child.wait().await;
        Ok(())
    }
}
