//! Detector de voz por energía con umbral adaptativo al ruido de fondo.
//! Trabaja en tramas de 20 ms y entrega frases completas (con un poco de audio previo).

use crate::config::VadConfig;
use std::collections::VecDeque;

pub const SAMPLE_RATE: u32 = 16_000;
pub const FRAME_MS: u32 = 20;
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE / 1000 * FRAME_MS) as usize; // 320

pub struct Vad {
    cfg: VadConfig,
    noise_db: f32,
    preroll: VecDeque<Vec<i16>>,
    speaking: bool,
    voiced_run: u32,
    silence_run: u32,
    voiced_total: u32,
    buf: Vec<i16>,
}

/// dBFS de una trama de PCM de 16 bits.
pub fn level_db(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return -100.0;
    }
    let sum: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
    let rms = (sum / frame.len() as f64).sqrt() / 32768.0;
    if rms <= 1e-9 {
        -100.0
    } else {
        (20.0 * rms.log10()) as f32
    }
}

impl Vad {
    pub fn new(cfg: VadConfig) -> Self {
        Self {
            cfg,
            noise_db: -60.0,
            preroll: VecDeque::new(),
            speaking: false,
            voiced_run: 0,
            silence_run: 0,
            voiced_total: 0,
            buf: Vec::new(),
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    fn frames(&self, ms: u32) -> u32 {
        (ms / FRAME_MS).max(1)
    }

    /// Mete una trama de 20 ms. Devuelve una frase cuando se cierra.
    pub fn push(&mut self, frame: &[i16]) -> Option<Vec<i16>> {
        let db = level_db(frame);
        let threshold = self.cfg.min_level_db.max(self.noise_db + self.cfg.margin_db);
        let voiced = db > threshold;

        if !self.speaking {
            // El ruido de fondo se aprende solo mientras no hay voz: baja rápido, sube lento.
            let rate = if db < self.noise_db { 0.2 } else { 0.01 };
            self.noise_db += (db - self.noise_db) * rate;
            self.noise_db = self.noise_db.clamp(-90.0, -20.0);

            self.preroll.push_back(frame.to_vec());
            while self.preroll.len() as u32 > self.frames(self.cfg.preroll_ms) + self.frames(self.cfg.start_ms) {
                self.preroll.pop_front();
            }
            self.voiced_run = if voiced { self.voiced_run + 1 } else { 0 };
            if self.voiced_run >= self.frames(self.cfg.start_ms) {
                self.speaking = true;
                self.silence_run = 0;
                self.voiced_total = self.voiced_run;
                self.buf = self.preroll.drain(..).flatten().collect();
            }
            return None;
        }

        self.buf.extend_from_slice(frame);
        if voiced {
            self.silence_run = 0;
            self.voiced_total += 1;
        } else {
            self.silence_run += 1;
        }

        let max_samples = (self.cfg.max_utterance_ms as usize * SAMPLE_RATE as usize) / 1000;
        if self.silence_run >= self.frames(self.cfg.silence_ms) {
            // Fin de frase: dejar ~150 ms de silencio al final, quitar el resto.
            let keep_tail = self.frames(150) as usize * FRAME_SAMPLES;
            let drop = (self.silence_run as usize * FRAME_SAMPLES).saturating_sub(keep_tail);
            let new_len = self.buf.len().saturating_sub(drop);
            self.buf.truncate(new_len);
            self.speaking = false;
            self.voiced_run = 0;
            let enough = self.voiced_total * FRAME_MS >= self.cfg.min_speech_ms;
            let out = std::mem::take(&mut self.buf);
            return enough.then_some(out);
        }
        if self.buf.len() >= max_samples {
            // Frase muy larga: se manda lo que hay y se sigue escuchando.
            self.voiced_total = 0;
            return Some(std::mem::take(&mut self.buf));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, frames: usize) -> Vec<Vec<i16>> {
        (0..frames)
            .map(|f| {
                (0..FRAME_SAMPLES)
                    .map(|i| {
                        let t = (f * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                        (amp * 32767.0 * (t * 440.0 * std::f32::consts::TAU).sin()) as i16
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn detects_one_utterance() {
        let mut vad = Vad::new(VadConfig::default());
        let mut out = vec![];
        for f in tone(0.0005, 50).into_iter().chain(tone(0.3, 50)).chain(tone(0.0005, 60)) {
            if let Some(u) = vad.push(&f) {
                out.push(u);
            }
        }
        assert_eq!(out.len(), 1);
        let secs = out[0].len() as f32 / SAMPLE_RATE as f32;
        assert!(secs > 1.0 && secs < 2.0, "duración {secs}");
    }

    #[test]
    fn ignores_short_click() {
        let mut vad = Vad::new(VadConfig::default());
        let mut n = 0;
        for f in tone(0.0005, 50).into_iter().chain(tone(0.3, 8)).chain(tone(0.0005, 60)) {
            if vad.push(&f).is_some() {
                n += 1;
            }
        }
        assert_eq!(n, 0);
    }
}
