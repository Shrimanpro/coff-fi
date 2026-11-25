use std::fs::File;
use std::path::Path;

use anyhow::{anyhow, Result};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// Decodes a file to interleaved stereo f32 at its native sample rate.
pub struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    pub sample_rate: u32,
    buf: Option<SampleBuffer<f32>>,
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Self> {
        let p = path.to_string_lossy();
        // Spotify tracks are played by the web player, never decoded here (the engine's external
        // mode handles them); reaching this is a bug, so fail loudly instead of opening a file.
        if p.starts_with(crate::spotify::PREFIX) {
            anyhow::bail!("Spotify tracks can't be decoded locally");
        }
        // A downloaded copy first, then the queue cache, then the network.
        let cached = crate::navidrome::song_id(&p).and_then(|id| crate::offline::file(id).or_else(|| crate::cache::cached(id)));
        let src: Box<dyn MediaSource> = if let Some(file) = cached {
            Box::new(File::open(file)?)
        } else if p.starts_with(crate::navidrome::PREFIX) {
            Box::new(crate::navidrome::Stream::open(&p)?)
        } else {
            Box::new(File::open(path)?)
        };
        let mss = MediaSourceStream::new(src, Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let fmt_opts = FormatOptions { enable_gapless: true, ..Default::default() };
        let probed = symphonia::default::get_probe().format(&hint, mss, &fmt_opts, &MetadataOptions::default())?;
        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| anyhow!("no audio track"))?;
        let decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
        Ok(Self {
            track_id: track.id,
            sample_rate: track.codec_params.sample_rate.unwrap_or(44100),
            format,
            decoder,
            buf: None,
        })
    }

    /// Appends the next decoded packet (as stereo) to `out`. Returns false at end of stream.
    pub fn next_chunk(&mut self, out: &mut Vec<f32>) -> Result<bool> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(Error::ResetRequired) => return Ok(false),
                Err(e) => return Err(e.into()),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                // Corrupt frames are skipped rather than ending playback.
                Err(Error::DecodeError(_)) => continue,
                Err(e) => return Err(e.into()),
            };
            let spec = *decoded.spec();
            let frames = decoded.capacity() as u64;
            if self.buf.as_ref().is_none_or(|b| b.capacity() < decoded.capacity() * spec.channels.count()) {
                self.buf = Some(SampleBuffer::new(frames, spec));
            }
            let buf = self.buf.as_mut().expect("buffer allocated above");
            buf.copy_interleaved_ref(decoded);
            let ch = spec.channels.count().max(1);
            let s = buf.samples();
            out.reserve(s.len() / ch * 2);
            match ch {
                1 => {
                    for &x in s {
                        out.extend_from_slice(&[x, x]);
                    }
                }
                2 => out.extend_from_slice(s),
                _ => {
                    let mix = downmix_matrix(spec.channels);
                    for f in s.chunks_exact(ch) {
                        let (mut l, mut r) = (0.0, 0.0);
                        for (x, (gl, gr)) in f.iter().zip(&mix) {
                            l += x * gl;
                            r += x * gr;
                        }
                        out.extend_from_slice(&[l, r]);
                    }
                }
            }
            return Ok(true);
        }
    }

    /// Seeks to `secs`, returning the actual position reached.
    pub fn seek(&mut self, secs: f64) -> Result<f64> {
        let to = self.format.seek(SeekMode::Accurate, SeekTo::Time { time: Time::from(secs.max(0.0)), track_id: Some(self.track_id) })?;
        self.decoder.reset();
        let tb = self.format.tracks().iter().find(|t| t.id == self.track_id).and_then(|t| t.codec_params.time_base);
        Ok(tb.map(|tb| {
            let t = tb.calc_time(to.actual_ts);
            t.seconds as f64 + t.frac
        })
        .unwrap_or(secs))
    }
}

/// Left/right gains for each channel (in symphonia's interleaved order) when folding surround
/// down to stereo: ITU-style −3 dB for centre and surrounds, LFE dropped, normalised so a
/// full-scale signal in every channel can't exceed full scale.
fn downmix_matrix(chs: symphonia::core::audio::Channels) -> Vec<(f32, f32)> {
    use symphonia::core::audio::Channels as C;
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let mut m: Vec<(f32, f32)> = chs
        .iter()
        .map(|c| match c {
            C::FRONT_LEFT | C::FRONT_LEFT_WIDE | C::FRONT_LEFT_HIGH => (1.0, 0.0),
            C::FRONT_RIGHT | C::FRONT_RIGHT_WIDE | C::FRONT_RIGHT_HIGH => (0.0, 1.0),
            C::FRONT_CENTRE | C::FRONT_CENTRE_HIGH | C::REAR_CENTRE | C::TOP_CENTRE => (H, H),
            C::LFE1 | C::LFE2 => (0.0, 0.0),
            C::FRONT_LEFT_CENTRE | C::REAR_LEFT | C::SIDE_LEFT | C::REAR_LEFT_CENTRE | C::TOP_FRONT_LEFT | C::TOP_REAR_LEFT => (H, 0.0),
            C::FRONT_RIGHT_CENTRE | C::REAR_RIGHT | C::SIDE_RIGHT | C::REAR_RIGHT_CENTRE | C::TOP_FRONT_RIGHT | C::TOP_REAR_RIGHT => (0.0, H),
            _ => (H, H),
        })
        .collect();
    if m.is_empty() {
        return m;
    }
    let (sl, sr) = m.iter().fold((0.0, 0.0), |(a, b), (l, r)| (a + l, b + r));
    let norm = 1.0 / sl.max(sr).max(1.0);
    m.iter_mut().for_each(|(l, r)| {
        *l *= norm;
        *r *= norm;
    });
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphonia::core::audio::Channels as C;

    #[test]
    fn surround_folds_into_both_sides() {
        let five_one = C::FRONT_LEFT | C::FRONT_RIGHT | C::FRONT_CENTRE | C::LFE1 | C::REAR_LEFT | C::REAR_RIGHT;
        let m = downmix_matrix(five_one);
        assert_eq!(m.len(), 6);
        // The centre (vocals) reaches both speakers equally.
        assert!(m[2].0 > 0.0 && (m[2].0 - m[2].1).abs() < 1e-6);
        // LFE is dropped, surrounds stay on their side.
        assert_eq!(m[3], (0.0, 0.0));
        assert!(m[4].0 > 0.0 && m[4].1 == 0.0);
        // Full scale everywhere can't clip.
        let (l, r) = m.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
        assert!(l <= 1.0 + 1e-6 && r <= 1.0 + 1e-6);
    }
}
