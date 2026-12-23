//! Audio en macOS (CoreAudio) y Windows (WASAPI) vía `cpal`.
//!
//! Ninguno de los dos deja que una app cree dispositivos de audio, así que se usan controladores
//! virtuales que se instalan aparte. En Windows: VB-CABLE (ver el módulo `virt` de Windows).
//!
//! macOS no permite que una app cree dispositivos de audio, así que BondLang usa BlackHole,
//! un controlador gratuito de audio virtual (`brew install blackhole-2ch blackhole-16ch`):
//! - En Meet/Zoom, altavoz = «BlackHole 16ch». BondLang escucha ese dispositivo, traduce
//!   y te lo manda a los audífonos.
//! - En Meet/Zoom, micrófono = «BlackHole 2ch». Por ahí solo suena la voz traducida.

use super::resample::Resampler;
use super::{Device, Devices, PlaybackStream};
use anyhow::{anyhow, bail, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(not(windows))]
mod virt {
    /// Donde Meet/Zoom suenan (BondLang lo escucha).
    pub const CALL_SINK: &str = "BlackHole 16ch";
    /// Donde BondLang pone tu voz traducida (Meet/Zoom lo usan como micrófono).
    pub const MIC_SINK: &str = "BlackHole 2ch";
    pub const MIC_SOURCE: &str = "BlackHole 2ch";
    pub const DRIVER: &str = "BlackHole";
    pub const INSTALL_HINT: &str = "Falta BlackHole, el audio virtual que usa BondLang en Mac. Instálalo con \
«brew install blackhole-2ch blackhole-16ch» y reinicia la Mac.";
    pub const MOVE_HINT: &str = "En Mac elige «BlackHole 16ch» como altavoz dentro de Meet o Zoom.";

    pub fn is_virtual(name: &str) -> bool {
        name.starts_with("BlackHole")
    }

    /// Nombres de los dispositivos virtuales según lo que hay instalado.
    pub fn resolve(_ins: &[String], _outs: &[String]) -> super::VirtualNames {
        super::VirtualNames {
            call_capture: CALL_SINK.into(),
            call_label: CALL_SINK.into(),
            mic_output: MIC_SINK.into(),
            mic_label: MIC_SOURCE.into(),
        }
    }
}

/// Windows: VB-CABLE (vb-audio.com). Cada cable tiene una salida «X Input» y una entrada «X Output»:
/// - Llamada: en Meet/Zoom, altavoz = «CABLE-A Input». BondLang escucha «CABLE-A Output».
/// - Micrófono: BondLang habla en «CABLE-B Input». En Meet/Zoom, micrófono = «CABLE-B Output».
/// Sirve VB-CABLE A+B, o el VB-CABLE normal más otro cable (Hi-Fi Cable, C+D).
#[cfg(windows)]
mod virt {
    pub const CALL_SINK: &str = "CABLE-A Input";
    pub const MIC_SINK: &str = "CABLE-B Input";
    pub const MIC_SOURCE: &str = "CABLE-B Output";
    pub const DRIVER: &str = "VB-CABLE";
    pub const INSTALL_HINT: &str = "Faltan los cables de audio virtual que usa BondLang en Windows. Instala \
«VB-CABLE A+B» de vb-audio.com (o el VB-CABLE gratuito más otro cable), reinicia Windows y vuelve a comprobar.";
    pub const MOVE_HINT: &str = "En Windows elige el cable de la llamada (p. ej. «CABLE-A Input») como altavoz dentro de Meet o Zoom.";

    /// Cables preferidos para cada uso, en orden.
    const CALL: [&str; 3] = ["CABLE-A", "Hi-Fi Cable", "CABLE-C"];
    const MIC: [&str; 3] = ["CABLE-B", "CABLE", "CABLE-D"];

    pub fn is_virtual(name: &str) -> bool {
        name.contains("VB-Audio") || name.starts_with("CABLE") || name.starts_with("Hi-Fi Cable")
    }

    fn find(list: &[String], cable: &str, end: &str) -> Option<String> {
        let prefix = format!("{cable} {end}");
        list.iter().find(|n| n.starts_with(&prefix)).cloned()
    }

    /// Un cable completo: (lado de reproducción «X Input», lado de grabación «X Output»).
    fn cable(ins: &[String], outs: &[String], cable: &str) -> Option<(String, String)> {
        Some((find(outs, cable, "Input")?, find(ins, cable, "Output")?))
    }

    pub fn resolve(ins: &[String], outs: &[String]) -> super::VirtualNames {
        let call = CALL.iter().find_map(|c| cable(ins, outs, c).map(|x| (*c, x)));
        let mic = MIC
            .iter()
            .filter(|m| call.as_ref().map_or(true, |(c, _)| c != *m))
            .find_map(|m| cable(ins, outs, m));
        let (call_label, call_capture) = call.map(|(_, x)| x).unwrap_or_else(|| (CALL_SINK.into(), "CABLE-A Output".into()));
        let (mic_output, mic_label) = mic.unwrap_or_else(|| (MIC_SINK.into(), MIC_SOURCE.into()));
        super::VirtualNames { call_capture, call_label, mic_output, mic_label }
    }
}

pub use virt::{CALL_SINK, MIC_SINK, MIC_SOURCE};
use virt::INSTALL_HINT;

/// Dispositivos virtuales: los que usa BondLang y los que eliges en Meet/Zoom.
pub struct VirtualNames {
    /// BondLang escucha aquí la llamada.
    pub call_capture: String,
    /// Altavoz que eliges en Meet/Zoom.
    pub call_label: String,
    /// BondLang pone aquí tu voz traducida.
    pub mic_output: String,
    /// Micrófono que eliges en Meet/Zoom.
    pub mic_label: String,
}

fn virtual_names() -> VirtualNames {
    // En Mac los nombres son fijos; en Windows dependen de los cables instalados.
    if cfg!(windows) {
        virt::resolve(&names(true), &names(false))
    } else {
        virt::resolve(&[], &[])
    }
}

/// Dispositivo que BondLang escucha para traducir la llamada.
pub fn call_capture_device() -> String {
    virtual_names().call_capture
}

/// Dispositivo donde BondLang pone tu voz traducida.
pub fn mic_output_device() -> String {
    virtual_names().mic_output
}

fn device_name(d: &cpal::Device) -> String {
    d.description().map(|x| x.name().to_string()).unwrap_or_default()
}

/// Busca un dispositivo por nombre ("" = el predeterminado del sistema).
fn find_device(name: &str, input: bool) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if name.is_empty() {
        let d = if input { host.default_input_device() } else { host.default_output_device() };
        return d.ok_or_else(|| anyhow!("No hay {} predeterminado", if input { "micrófono" } else { "altavoz" }));
    }
    let mut list = if input { host.input_devices() } else { host.output_devices() }
        .map_err(|e| anyhow!("No pude listar los dispositivos de audio: {e}"))?;
    list.find(|d| device_name(d) == name).ok_or_else(|| {
        if virt::is_virtual(name) {
            anyhow!("{INSTALL_HINT}")
        } else {
            anyhow!("No encuentro el dispositivo de audio «{name}»: ¿está conectado?")
        }
    })
}

fn names(input: bool) -> Vec<String> {
    let host = cpal::default_host();
    let list = if input { host.input_devices() } else { host.output_devices() };
    list.map(|l| l.map(|d| device_name(&d)).filter(|n| !n.is_empty()).collect()).unwrap_or_default()
}

fn to_devices(list: Vec<String>) -> Vec<Device> {
    list.into_iter()
        .map(|name| Device { description: name.clone(), is_monitor: false, is_bondlang: virt::is_virtual(&name), name })
        .collect()
}

pub async fn list_devices() -> Result<Devices> {
    tokio::task::spawn_blocking(|| {
        let host = cpal::default_host();
        let (ins, outs) = (names(true), names(false));
        let v = virt::resolve(&ins, &outs);
        let virtual_ready = ins.iter().any(|n| *n == v.call_capture) && outs.iter().any(|n| *n == v.mic_output);
        Devices {
            default_source: host.default_input_device().map(|d| device_name(&d)).unwrap_or_default(),
            default_sink: host.default_output_device().map(|d| device_name(&d)).unwrap_or_default(),
            sources: to_devices(ins),
            sinks: to_devices(outs),
            virtual_ready,
            mic_label: v.mic_label,
            call_label: v.call_label,
            can_create_virtual: false,
            can_move_streams: false,
            virtual_driver: virt::DRIVER.into(),
        }
    })
    .await
    .context("No pude listar los dispositivos de audio")
}

/// No se crean: se comprueba que el audio virtual (BlackHole / VB-CABLE) esté instalado.
pub async fn ensure_virtual_devices() -> Result<()> {
    if !list_devices().await?.virtual_ready {
        bail!("{INSTALL_HINT}");
    }
    Ok(())
}

/// Nada que quitar: el audio virtual es un controlador del sistema.
pub async fn remove_virtual_devices() -> Result<()> {
    Ok(())
}

/// macOS y Windows no dejan mover el audio de otras apps: el altavoz se elige dentro de Meet/Zoom.
pub async fn list_playback_streams() -> Result<Vec<PlaybackStream>> {
    Ok(vec![])
}

pub async fn move_stream(_index: u32, _sink: &str) -> Result<()> {
    bail!("{}", virt::MOVE_HINT)
}

/// Mantiene vivo un stream de cpal en su propio hilo (en macOS no se puede mover entre hilos).
/// Al soltarlo, el stream se detiene.
struct StreamThread {
    _stop: std::sync::mpsc::Sender<()>,
}

impl StreamThread {
    fn spawn<R: Send + 'static>(
        build: impl FnOnce() -> Result<(cpal::Stream, R)> + Send + 'static,
    ) -> Result<(Self, R)> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<R>>();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("bondlang-audio".into())
            .spawn(move || {
                let started = build().and_then(|(stream, r)| {
                    stream.play().map_err(|e| anyhow!("No pude iniciar el audio: {e}"))?;
                    Ok((stream, r))
                });
                match started {
                    Ok((stream, r)) => {
                        let _ = ready_tx.send(Ok(r));
                        let _ = stop_rx.recv(); // espera a que suelten el StreamThread
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .context("No pude crear el hilo de audio")?;
        let r = ready_rx.recv().context("El hilo de audio terminó antes de tiempo")??;
        Ok((Self { _stop: stop_tx }, r))
    }
}

/// Captura PCM mono a `rate` Hz de un dispositivo de entrada.
pub struct Capture {
    rx: tokio::sync::mpsc::Receiver<Vec<i16>>,
    pending: VecDeque<i16>,
    _stream: StreamThread,
}

impl Capture {
    pub fn spawn(device: &str, rate: u32, _stream_name: &str) -> Result<Self> {
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<i16>>(512);
        let device = device.to_string();
        let (stream, ()) = StreamThread::spawn(move || {
            let dev = find_device(&device, true)?;
            let sc = dev.default_input_config().map_err(|e| anyhow!("«{device}» no ofrece entrada de audio: {e}"))?;
            let channels = sc.channels() as usize;
            let rs = Resampler::new(sc.sample_rate(), rate);
            let config = sc.config();
            let stream = match sc.sample_format() {
                SampleFormat::F32 => input_stream::<f32>(&dev, config, channels, rs, tx),
                SampleFormat::I16 => input_stream::<i16>(&dev, config, channels, rs, tx),
                SampleFormat::I32 => input_stream::<i32>(&dev, config, channels, rs, tx),
                SampleFormat::U16 => input_stream::<u16>(&dev, config, channels, rs, tx),
                other => bail!("Formato de audio no soportado en «{device}»: {other}"),
            }?;
            Ok((stream, ()))
        })?;
        Ok(Self { rx, pending: VecDeque::new(), _stream: stream })
    }

    /// Lee exactamente `out.len()` muestras.
    pub async fn read_frame(&mut self, out: &mut [i16], _scratch: &mut Vec<u8>) -> Result<()> {
        while self.pending.len() < out.len() {
            // Los dispositivos mandan audio continuo (silencio incluido): si nada llega, se desconectó.
            match tokio::time::timeout(Duration::from_secs(3), self.rx.recv()).await {
                Ok(Some(block)) => self.pending.extend(block),
                _ => bail!("La captura de audio se cerró (¿se desconectó el dispositivo?)"),
            }
        }
        for s in out.iter_mut() {
            *s = self.pending.pop_front().unwrap_or(0);
        }
        Ok(())
    }
}

fn input_stream<T>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    mut rs: Resampler,
    tx: tokio::sync::mpsc::Sender<Vec<i16>>,
) -> Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    // Solo los dos primeros canales: BlackHole 16ch trae la llamada en 1-2 y silencio en el resto.
    let used = channels.clamp(1, 2);
    let (mut mono, mut out) = (Vec::<f32>::new(), Vec::<f32>::new());
    dev.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            mono.clear();
            for frame in data.chunks(channels.max(1)) {
                let sum: f32 = frame.iter().take(used).map(|s| s.to_sample::<f32>()).sum();
                mono.push(sum / used as f32);
            }
            out.clear();
            rs.process(&mono, &mut out);
            let pcm: Vec<i16> = out.iter().map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
            let _ = tx.try_send(pcm);
        },
        |e| eprintln!("BondLang: error de captura de audio: {e}"),
        None,
    )
    .map_err(|e| anyhow!("No pude abrir la captura de audio: {e}"))
}

struct Shared {
    queue: Mutex<VecDeque<f32>>,
    failed: AtomicBool,
}

/// Reproduce PCM mono en un dispositivo de salida.
pub struct Player {
    shared: Arc<Shared>,
    rs: Resampler,
    out_rate: u32,
    carry: Option<u8>,
    _stream: StreamThread,
}

impl Player {
    pub fn spawn(device: &str, rate: u32, _stream_name: &str) -> Result<Self> {
        let shared = Arc::new(Shared { queue: Mutex::new(VecDeque::new()), failed: AtomicBool::new(false) });
        let device = device.to_string();
        let sh = shared.clone();
        let (stream, out_rate) = StreamThread::spawn(move || {
            let dev = find_device(&device, false)?;
            let sc = dev.default_output_config().map_err(|e| anyhow!("«{device}» no ofrece salida de audio: {e}"))?;
            let channels = sc.channels() as usize;
            let out_rate = sc.sample_rate();
            let config = sc.config();
            let stream = match sc.sample_format() {
                SampleFormat::F32 => output_stream::<f32>(&dev, config, channels, sh),
                SampleFormat::I16 => output_stream::<i16>(&dev, config, channels, sh),
                SampleFormat::I32 => output_stream::<i32>(&dev, config, channels, sh),
                SampleFormat::U16 => output_stream::<u16>(&dev, config, channels, sh),
                other => bail!("Formato de audio no soportado en «{device}»: {other}"),
            }?;
            Ok((stream, out_rate))
        })?;
        Ok(Self { shared, rs: Resampler::new(rate, out_rate), out_rate, carry: None, _stream: stream })
    }

    /// Escribe bytes crudos s16le; si llega un número impar de bytes guarda el sobrante.
    pub async fn write_bytes(&mut self, data: &[u8]) -> Result<()> {
        let mut buf = Vec::with_capacity(data.len() + 1);
        if let Some(b) = self.carry.take() {
            buf.push(b);
        }
        buf.extend_from_slice(data);
        if buf.len() % 2 == 1 {
            self.carry = buf.pop();
        }
        let samples: Vec<i16> = buf.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        self.write_samples(&samples).await
    }

    pub async fn write_samples(&mut self, samples: &[i16]) -> Result<()> {
        let input: Vec<f32> = samples.iter().map(|s| *s as f32 / 32768.0).collect();
        let mut out = Vec::with_capacity(input.len() * 3);
        self.rs.process(&input, &mut out);
        // Como pacat: no adelantarse más de ~2 s a lo que está sonando.
        loop {
            if self.shared.failed.load(Ordering::Relaxed) {
                bail!("La reproducción de audio se cerró");
            }
            let queued = self.shared.queue.lock().map(|q| q.len()).unwrap_or(0);
            if queued < self.out_rate as usize * 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.shared.queue.lock().map_err(|_| anyhow!("audio bloqueado"))?.extend(out);
        Ok(())
    }

    /// Espera a que termine de sonar lo que queda.
    pub async fn finish(self) -> Result<()> {
        loop {
            if self.shared.failed.load(Ordering::Relaxed) {
                break;
            }
            let queued = self.shared.queue.lock().map(|q| q.len()).unwrap_or(0);
            if queued == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Lo último que entregamos todavía está en el búfer del dispositivo.
        tokio::time::sleep(Duration::from_millis(150)).await;
        Ok(())
    }
}

fn output_stream<T>(dev: &cpal::Device, config: cpal::StreamConfig, channels: usize, shared: Arc<Shared>) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let on_error = shared.clone();
    dev.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut q = match shared.queue.lock() {
                Ok(q) => q,
                Err(_) => return,
            };
            for frame in data.chunks_mut(channels.max(1)) {
                let v = q.pop_front().unwrap_or(0.0);
                for s in frame.iter_mut() {
                    *s = T::from_sample(v);
                }
            }
        },
        move |e| {
            eprintln!("BondLang: error de reproducción de audio: {e}");
            on_error.failed.store(true, Ordering::Relaxed);
        },
        None,
    )
    .map_err(|e| anyhow!("No pude abrir la salida de audio: {e}"))
}
