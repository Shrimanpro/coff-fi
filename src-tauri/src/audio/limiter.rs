//! Makeup gain followed by a peak limiter, so the player can be louder without clipping.
//!
//! Used on iOS, where full-scale output through the phone's volume curve is noticeably quieter
//! than other apps. Two stages, both stereo-linked:
//!   1. an envelope follower (fast attack, slow release) that turns the gain down when the
//!      boosted signal goes over `THRESHOLD`, so loud passages are compressed smoothly;
//!   2. a soft knee (tanh) above `KNEE` that rounds off whatever the envelope was too slow
//!      for, so the output never exceeds `CEILING`.
//!
//! Quiet and normal material passes through untouched apart from the gain.

/// Envelope threshold (about −1.4 dBFS).
const THRESHOLD: f32 = 0.85;
/// Where the soft knee starts (about −1.2 dBFS).
const KNEE: f32 = 0.87;
/// Hard ceiling of the output (−0.3 dBFS).
const CEILING: f32 = 0.966;

pub struct Limiter {
    makeup: f32,
    env: f32,
    attack: f32,
    release: f32,
}

impl Limiter {
    /// `makeup_db` of boost at `rate` Hz.
    pub fn new(makeup_db: f32, rate: u32) -> Self {
        let rate = rate.max(1) as f32;
        let coef = |secs: f32| 1.0 - (-1.0 / (secs * rate)).exp();
        Self { makeup: 10f32.powf(makeup_db / 20.0), env: 0.0, attack: coef(0.001), release: coef(0.120) }
    }

    /// Processes interleaved stereo in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for f in buf.chunks_exact_mut(2) {
            let (l, r) = (f[0] * self.makeup, f[1] * self.makeup);
            let peak = l.abs().max(r.abs());
            let k = if peak > self.env { self.attack } else { self.release };
            self.env += (peak - self.env) * k;
            let g = if self.env > THRESHOLD { THRESHOLD / self.env } else { 1.0 };
            f[0] = soft_clip(l * g);
            f[1] = soft_clip(r * g);
        }
    }
}

/// Unity below `KNEE`, then a tanh curve that approaches `CEILING` but never reaches it.
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let room = CEILING - KNEE;
    let y = KNEE + room * ((a - KNEE) / room).tanh();
    y.copysign(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .flat_map(|i| {
                let s = amp * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48000.0).sin();
                [s, s]
            })
            .collect()
    }

    fn peak(b: &[f32]) -> f32 {
        b.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    #[test]
    fn quiet_audio_gets_the_full_boost() {
        let mut l = Limiter::new(6.0, 48000);
        let mut b = sine(0.2, 48000);
        l.process(&mut b);
        let p = peak(&b[48000..]);
        assert!((p - 0.2 * 10f32.powf(0.3)).abs() < 0.01, "peak {p}");
    }

    #[test]
    fn loud_audio_never_exceeds_the_ceiling() {
        let mut l = Limiter::new(6.0, 48000);
        let mut b = sine(1.0, 48000);
        // A full-scale click right at the start, before the envelope has risen.
        b[0] = 1.0;
        b[1] = -1.0;
        l.process(&mut b);
        assert!(peak(&b) <= CEILING, "peak {}", peak(&b));
        // Once settled, loud material sits near the threshold rather than squashed flat.
        let p = peak(&b[24000..]);
        assert!(p > 0.8 && p <= CEILING, "settled peak {p}");
    }

    #[test]
    fn soft_clip_is_monotonic_and_bounded() {
        let mut last = 0.0;
        for i in 0..400 {
            let y = soft_clip(i as f32 / 100.0);
            assert!(y >= last && y < CEILING + 1e-6);
            last = y;
        }
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.5), -0.5);
    }
}
