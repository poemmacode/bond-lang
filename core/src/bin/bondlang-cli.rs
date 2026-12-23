//! Herramienta de línea de comandos para probar el motor sin la interfaz.
//!
//!   bondlang-cli health
//!   bondlang-cli devices
//!   bondlang-cli voices
//!   bondlang-cli translate <de> <a> <texto…>
//!   bondlang-cli say <voz> <idioma> <texto…>        (suena en tus audífonos)
//!   bondlang-cli transcribe-mic <segundos>
//!   bondlang-cli run [config.json]                  (Ctrl+C para parar)
//!   bondlang-cli virtual-up | virtual-down
//!
//! Variable VOICESTUDIO_URL para otro servidor (por defecto http://127.0.0.1:3900).

use anyhow::{bail, Result};
use std::sync::Arc;
use bondlang_core::{audio, voicestudio::*, Config, Event};

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = match args.first().map(String::as_str) {
        Some("run") if args.len() > 1 => serde_json::from_str(&std::fs::read_to_string(&args[1])?)?,
        _ => Config::default(),
    };
    if let Ok(u) = std::env::var("VOICESTUDIO_URL") {
        cfg.server.url = u;
    }
    let client = Client::new(&cfg.server)?;
    let backend: std::sync::Arc<dyn bondlang_core::backend::SpeechBackend> =
        std::sync::Arc::new(bondlang_core::backend::Remote(client.clone()));
    let rest = |i: usize| args.get(i..).map(|s| s.join(" ")).unwrap_or_default();

    match args.first().map(String::as_str) {
        Some("health") => println!("{}", client.health().await?),
        Some("devices") => println!("{}", serde_json::to_string_pretty(&audio::list_devices().await?)?),
        Some("streams") => println!("{}", serde_json::to_string_pretty(&audio::list_playback_streams().await?)?),
        Some("voices") => println!("{}", serde_json::to_string_pretty(&client.list_voices().await?)?),
        Some("engines") => println!("{}", serde_json::to_string_pretty(&client.translation_engines().await?)?),
        Some("translate") if args.len() > 3 => {
            let provider = std::env::var("PROVIDER").unwrap_or_default();
            let t = std::time::Instant::now();
            let out = client.translate(&rest(3), &args[1], &args[2], &provider).await?;
            println!("{out}\n({} ms)", t.elapsed().as_millis());
        }
        Some("say") if args.len() > 3 => {
            let req = SpeechRequest { text: rest(3), voice: args[1].clone(), language: args[2].clone(), speed: 1.0, ..Default::default() };
            let first = bondlang_core::pipeline::say(&backend, &req, &cfg.devices.headset_sink).await?;
            eprintln!("primer audio: {first} ms");
        }
        Some("transcribe-mic") => {
            let secs: f32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(4.0);
            eprintln!("Grabando {secs} s…");
            let pcm = audio::record(&cfg.devices.mic_source, 16_000, secs).await?;
            let t = std::time::Instant::now();
            let tr = client.transcribe(&pcm, None).await?;
            println!("[{}] {} ({} ms)", tr.language, tr.text, t.elapsed().as_millis());
        }
        Some("virtual-up") => {
            audio::ensure_virtual_devices().await?;
            println!("Dispositivos virtuales listos");
        }
        Some("virtual-down") => {
            audio::remove_virtual_devices().await?;
            println!("Dispositivos virtuales quitados");
        }
        Some("run") => {
            let sink = Arc::new(|ev: Event| {
                if !matches!(ev, Event::Level { .. }) {
                    println!("{}", serde_json::to_string(&ev).unwrap_or_default());
                }
            });
            let running = bondlang_core::start(cfg, backend.clone(), sink).await?;
            tokio::signal::ctrl_c().await?;
            running.stop().await;
        }
        _ => bail!("Uso: bondlang-cli health|devices|streams|voices|engines|translate|say|transcribe-mic|run|virtual-up|virtual-down"),
    }
    Ok(())
}
