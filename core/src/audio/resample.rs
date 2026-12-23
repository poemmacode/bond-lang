//! Conversión de frecuencia de muestreo por interpolación lineal, por bloques (sin cortes entre bloques).
//! Suficiente para voz: la captura se baja a 16 kHz y la voz sintetizada se sube a la del dispositivo.

pub struct Resampler {
    /// Muestras de entrada por cada muestra de salida.
    step: f64,
    /// Posición de la próxima muestra de salida, relativa al inicio del bloque actual
    /// (-1 = la última muestra del bloque anterior).
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self { step: from_rate.max(1) as f64 / to_rate.max(1) as f64, pos: 0.0, prev: 0.0 }
    }

    pub fn is_identity(&self) -> bool {
        self.step == 1.0
    }

    /// Convierte un bloque y añade el resultado a `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.is_identity() {
            out.extend_from_slice(input);
            return;
        }
        let n = input.len();
        let last = (n - 1) as f64;
        let at = |i: isize, prev: f32| if i < 0 { prev } else { input[(i as usize).min(n - 1)] };
        while self.pos <= last {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let a = at(i as isize, self.prev);
            let b = at(i as isize + 1, self.prev);
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= n as f64;
        self.prev = input[n - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize).map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin()).collect()
    }

    #[test]
    fn keeps_length_and_shape_across_blocks() {
        for (from, to) in [(48_000, 16_000), (16_000, 48_000), (24_000, 44_100), (44_100, 48_000)] {
            let input = sine(from, 440.0, 1.0);
            let mut rs = Resampler::new(from, to);
            let mut out = vec![];
            // Bloques de tamaño irregular, como llegan del dispositivo.
            for chunk in input.chunks(517) {
                rs.process(chunk, &mut out);
            }
            let expected = to as usize;
            assert!((out.len() as i64 - expected as i64).abs() <= 2, "{from}->{to}: {} muestras", out.len());
            let reference = sine(to, 440.0, 1.0);
            let err = out.iter().zip(&reference).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(err < 0.08, "{from}->{to}: error máximo {err}");
        }
    }

    #[test]
    fn same_rate_is_untouched() {
        let mut rs = Resampler::new(16_000, 16_000);
        let mut out = vec![];
        rs.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }
}
