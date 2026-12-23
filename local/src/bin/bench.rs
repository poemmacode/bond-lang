//! Mide en esta máquina cuánto tarda cada pieza del motor local.
//! Uso: bondlang-bench [stt|mt|tts-es|tts-en|all] [hilos]

use anyhow::{anyhow, Result};
use sherpa_onnx::*;
use std::time::Instant;

fn home() -> String {
    std::env::var("HOME").unwrap()
}
fn models() -> String {
    format!("{}/.local/share/bondlang/models", home())
}
const PARAKEET: &str = ".cache/huggingface/hub/models--csukuangfj--sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/snapshots/2bda32ec70b097a55adaa07d9a7173915b43cc78";

fn stt(threads: i32) -> Result<()> {
    let dir = format!("{}/{}", home(), PARAKEET);
    let mut cfg = OfflineRecognizerConfig::default();
    cfg.model_config.transducer.encoder = Some(format!("{dir}/encoder.int8.onnx"));
    cfg.model_config.transducer.decoder = Some(format!("{dir}/decoder.int8.onnx"));
    cfg.model_config.transducer.joiner = Some(format!("{dir}/joiner.int8.onnx"));
    cfg.model_config.tokens = Some(format!("{dir}/tokens.txt"));
    cfg.model_config.model_type = Some("nemo_transducer".into());
    cfg.model_config.num_threads = threads;
    let t = Instant::now();
    let rec = OfflineRecognizer::create(&cfg).ok_or_else(|| anyhow!("no pude cargar Parakeet"))?;
    println!("[stt] Parakeet cargado en {:.1} s", t.elapsed().as_secs_f32());
    let files: Vec<String> = match std::env::var("WAVS") {
        Ok(v) => v.split(',').map(String::from).collect(),
        Err(_) => ["en", "es"].iter().map(|l| format!("{dir}/test_wavs/{l}.wav")).collect(),
    };
    for lang in files {
        let wav = Wave::read(&lang).ok_or_else(|| anyhow!("wav {lang}"))?;
        let lang = lang.rsplit('/').next().unwrap_or("").to_string();
        let secs = wav.num_samples() as f32 / wav.sample_rate() as f32;
        for run in 0..2 {
            let t = Instant::now();
            let s = rec.create_stream();
            s.accept_waveform(wav.sample_rate(), wav.samples());
            rec.decode(&s);
            let text = s.get_result().map(|r| r.text).unwrap_or_default();
            let el = t.elapsed().as_secs_f32();
            println!("[stt] {lang} run{run}: {secs:.1} s de audio en {el:.2} s (RTF {:.2}) → {text}", el / secs);
        }
    }
    Ok(())
}

fn mt(threads: usize) -> Result<()> {
    use ct2rs::tokenizers::sentencepiece::Tokenizer;
    use ct2rs::{Config, TranslationOptions, Translator};
    let base = format!("{}/.local/share/argos-translate/packages", home());
    let sentences: [(&str, &[&str]); 2] = [
        ("en_es", &[
            "Hi, yes, I can hear you well. Let's start with today's meeting.",
            "Can you send me the report by Friday? We need to review the budget before the board meeting.",
        ]),
        ("es_en", &[
            "Hola, sí, te escucho bien. Empecemos con la reunión de hoy.",
            "¿Me puedes mandar el informe el viernes? Tenemos que revisar el presupuesto antes de la junta.",
        ]),
    ];
    for (pkg, texts) in sentences {
        let dir = format!("{base}/{pkg}");
        let spm = format!("{dir}/sentencepiece.model");
        let cfg = Config { num_threads_per_replica: threads, ..Default::default() };
        let t = Instant::now();
        let tr = Translator::with_tokenizer(format!("{dir}/model"), Tokenizer::from_file(&spm, &spm)?, &cfg)?;
        println!("[mt] {pkg} cargado en {:.2} s", t.elapsed().as_secs_f32());
        let opts = TranslationOptions::<String, String> { beam_size: 2, max_decoding_length: 256, ..Default::default() };
        for text in texts.iter() {
            for run in 0..2 {
                let t = Instant::now();
                let out = tr.translate_batch(&[text], &opts, None)?;
                println!("[mt] {pkg} run{run}: {:.0} ms → {}", t.elapsed().as_secs_f32() * 1000.0, out[0].0);
            }
        }
    }
    Ok(())
}

fn synth(name: &str, tts: &OfflineTts, text: &str, gen: &GenerationConfig, out: &str) -> Result<()> {
    for run in 0..2 {
        let t = Instant::now();
        let first = std::rc::Rc::new(std::cell::Cell::new(0f32));
        let f2 = first.clone();
        let t0 = t;
        let audio = tts
            .generate_with_config(text, gen, Some(move |_s: &[f32], _p: f32| {
                if f2.get() == 0.0 {
                    f2.set(t0.elapsed().as_secs_f32());
                }
                true
            }))
            .ok_or_else(|| anyhow!("falló la síntesis"))?;
        let el = t.elapsed().as_secs_f32();
        let secs = audio.samples().len() as f32 / audio.sample_rate() as f32;
        println!(
            "[{name}] run{run}: {secs:.1} s de audio ({} Hz) en {el:.2} s (RTF {:.2}), primer trozo a {:.2} s",
            audio.sample_rate(),
            el / secs,
            first.get()
        );
        if run == 0 {
            audio.save(out);
        }
    }
    Ok(())
}

fn tts_es(threads: i32) -> Result<()> {
    let dir = format!("{}/sherpa-onnx-supertonic-3-tts-int8-2026-05-11", models());
    let mut cfg = OfflineTtsConfig::default();
    cfg.model.supertonic = OfflineTtsSupertonicModelConfig {
        duration_predictor: Some(format!("{dir}/duration_predictor.int8.onnx")),
        text_encoder: Some(format!("{dir}/text_encoder.int8.onnx")),
        vector_estimator: Some(format!("{dir}/vector_estimator.int8.onnx")),
        vocoder: Some(format!("{dir}/vocoder.int8.onnx")),
        tts_json: Some(format!("{dir}/tts.json")),
        unicode_indexer: Some(format!("{dir}/unicode_indexer.bin")),
        voice_style: Some(format!("{dir}/voice.bin")),
    };
    cfg.model.num_threads = threads;
    let t = Instant::now();
    let tts = OfflineTts::create(&cfg).ok_or_else(|| anyhow!("no pude cargar Supertonic"))?;
    println!("[tts-es] Supertonic cargado en {:.1} s, {} voces", t.elapsed().as_secs_f32(), tts.num_speakers());
    let text = "Hola, sí, te escucho bien. ¿Me puedes mandar el informe el viernes? Tenemos que revisar el presupuesto.";
    for steps in [4, 8] {
        let gen = GenerationConfig {
            sid: 0,
            num_steps: steps,
            speed: 1.1,
            extra: Some([("lang".to_string(), serde_json::json!("es"))].into()),
            ..Default::default()
        };
        println!("[tts-es] num_steps={steps}");
        synth("tts-es", &tts, text, &gen, &format!("/tmp/claude-1000/s/716736006891/scratchpad/supertonic-es-{steps}.wav"))?;
    }
    Ok(())
}

fn tts_en(threads: i32) -> Result<()> {
    let dir = format!("{}/sherpa-onnx-pocket-tts-int8-2026-01-26", models());
    let mut cfg = OfflineTtsConfig::default();
    cfg.model.pocket = OfflineTtsPocketModelConfig {
        lm_flow: Some(format!("{dir}/lm_flow.int8.onnx")),
        lm_main: Some(format!("{dir}/lm_main.int8.onnx")),
        encoder: Some(format!("{dir}/encoder.onnx")),
        decoder: Some(format!("{dir}/decoder.int8.onnx")),
        text_conditioner: Some(format!("{dir}/text_conditioner.onnx")),
        vocab_json: Some(format!("{dir}/vocab.json")),
        token_scores_json: Some(format!("{dir}/token_scores.json")),
        voice_embedding_cache_capacity: 4,
    };
    cfg.model.num_threads = threads;
    let t = Instant::now();
    let tts = OfflineTts::create(&cfg).ok_or_else(|| anyhow!("no pude cargar Pocket TTS"))?;
    println!("[tts-en] Pocket TTS cargado en {:.1} s", t.elapsed().as_secs_f32());
    let refw = std::env::var("REF_WAV").unwrap_or(format!("{dir}/test_wavs/bria.wav"));
    let wav = Wave::read(&refw).ok_or_else(|| anyhow!("no pude leer {refw}"))?;
    println!("[tts-en] voz de referencia: {refw} ({:.1} s)", wav.num_samples() as f32 / wav.sample_rate() as f32);
    let gen = GenerationConfig {
        reference_audio: Some(wav.samples().to_vec()),
        reference_sample_rate: wav.sample_rate(),
        extra: Some([("seed".to_string(), serde_json::json!(42))].into()),
        ..Default::default()
    };
    let text = "Hi, yes, I can hear you well. Can you send me the report by Friday? We need to review the budget.";
    synth("tts-en", &tts, text, &gen, "/tmp/claude-1000/s/716736006891/scratchpad/pocket-en.wav")
}

/// Prueba de punta a punta con LocalEngine (lo mismo que hace la app).
async fn engine(threads: i32) -> Result<()> {
    use bondlang_core::backend::SpeechBackend;
    use bondlang_core::voicestudio::SpeechRequest;
    let cfg = bondlang_core::config::LocalConfig { threads, ..Default::default() };
    let eng = bondlang_local::LocalEngine::new(&cfg);
    println!("[engine] {}", eng.health().await?);
    let wav = Wave::read(&format!("{}/{}/test_wavs/es.wav", home(), PARAKEET)).ok_or_else(|| anyhow!("wav"))?;
    // A 16 kHz como en la app.
    let (src, sr) = (wav.samples(), wav.sample_rate() as f64);
    let n = (src.len() as f64 * 16000.0 / sr) as usize;
    let pcm: Vec<i16> = (0..n)
        .map(|i| {
            let x = i as f64 * sr / 16000.0;
            let (j, f) = (x as usize, (x - x.floor()) as f32);
            let v = src[j] * (1.0 - f) + src.get(j + 1).copied().unwrap_or(0.0) * f;
            (v * 32767.0) as i16
        })
        .collect();
    for (voice, to) in [("default", "en"), ("supertonic:3", "en")] {
        let t = Instant::now();
        let tr = eng.transcribe(pcm.clone()).await?;
        let lang = bondlang_core::text::guess_lang(&tr.text);
        let stt = t.elapsed().as_millis();
        let text = eng.translate(&tr.text, &lang, to, "").await?;
        let mt = t.elapsed().as_millis() - stt;
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let req = SpeechRequest { text: text.clone(), voice: voice.into(), language: to.into(), speed: 1.0, ..Default::default() };
        let e2 = eng.clone();
        let h = tokio::spawn(async move { e2.synthesize(&req, tx).await });
        let mut first = 0;
        let mut secs = 0.0;
        while let Some(c) = rx.recv().await {
            if first == 0 {
                first = t.elapsed().as_millis();
            }
            secs += c.samples.len() as f32 / c.rate as f32;
        }
        h.await??;
        println!("[engine] voz={voice} «{}» ({lang}) → «{text}»", tr.text);
        println!("[engine]   STT {stt} ms · traducción {mt} ms · primer audio a {first} ms · total {} ms · {secs:.1} s de audio", t.elapsed().as_millis());
    }
    println!("[engine] voces: {:?}", eng.list_voices().await?.iter().map(|v| v.id.clone()).collect::<Vec<_>>());
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let what = args.get(1).map(String::as_str).unwrap_or("all");
    let threads: i32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2);
    let all = what == "all";
    if all || what == "stt" {
        stt(threads)?;
    }
    if all || what == "mt" {
        mt(threads as usize)?;
    }
    if all || what == "tts-es" {
        tts_es(threads)?;
    }
    if all || what == "tts-en" {
        tts_en(threads)?;
    }
    if what == "download" {
        // bondlang-bench download <id> <carpeta>
        let id = args.get(2).cloned().unwrap_or_default();
        let dir = std::path::PathBuf::from(args.get(3).cloned().unwrap_or_default());
        let rt = tokio::runtime::Runtime::new()?;
        let mut last = 0u64;
        let p = rt.block_on(bondlang_local::models::download(&dir, &id, |d, t| {
            if d - last > 20_000_000 || d == t {
                last = d;
                println!("[download] {} / {} MB", d / 1_048_576, t / 1_048_576);
            }
        }))?;
        println!("[download] instalado en {}", p.display());
        for m in bondlang_local::models::status(&dir) {
            println!("[download] {} instalado={} {}", m.id, m.installed, m.path);
        }
        return Ok(());
    }
    if what == "vs-import" {
        // bondlang-bench vs-import <url VoiceStudio> <id del perfil> <carpeta de modelos de prueba> [api key]
        let server = bondlang_core::config::ServerConfig {
            url: args.get(2).cloned().unwrap_or_default(),
            api_key: args.get(5).cloned().unwrap_or_default(),
            ..Default::default()
        };
        let cfg = bondlang_core::config::LocalConfig { models_dir: args.get(4).cloned().unwrap_or_default(), ..Default::default() };
        let engine = bondlang_local::LocalEngine::new(&cfg);
        let client = bondlang_core::voicestudio::Client::new(&server)?;
        let rt = tokio::runtime::Runtime::new()?;
        let t = Instant::now();
        let v = rt.block_on(bondlang_local::import::import_from_voicestudio(&engine, &client, &args[3], "", |m| {
            println!("[vs-import] {m}")
        }))?;
        println!("[vs-import] {} ({}) en {:?} → {}", v.name, v.id, t.elapsed(), engine.voices_dir().display());
        return Ok(());
    }
    if what == "engine" {
        tokio::runtime::Runtime::new()?.block_on(engine(threads))?;
    }
    Ok(())
}
