//! HTDemucs around its network: the spectrogram, its inverse and the chunking, exactly as the
//! reference implementation does them, so the ONNX network sees what it was trained on.

use rustfft::{num_complex::Complex32, FftPlanner};

pub const NFFT: usize = 4096;
pub const HOP: usize = 1024;
pub const BINS: usize = NFFT / 2;
/// The training segment: 7.8 s at 44.1 kHz.
pub const SEGMENT: usize = 343_980;
pub const FRAMES: usize = SEGMENT.div_ceil(HOP);
pub const SOURCES: [&str; 4] = ["drums", "bass", "other", "vocals"];
const OVERLAP: f64 = 0.25;
/// From one chunk to the next.
pub const STRIDE: usize = ((1.0 - OVERLAP) * SEGMENT as f64) as usize;

fn hann() -> Vec<f32> {
    (0..NFFT).map(|n| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * n as f32 / NFFT as f32).cos()).collect()
}

/// `torch` reflect padding: the edge sample is not repeated.
fn reflect(x: &[f32], left: usize, right: usize) -> Vec<f32> {
    let n = x.len() as isize;
    (-(left as isize)..n + right as isize)
        .map(|i| {
            let mut j = i;
            while j < 0 || j >= n {
                if j < 0 { j = -j; }
                if j >= n { j = 2 * (n - 1) - j; }
            }
            x[j as usize]
        })
        .collect()
}

/// `HTDemucs._spec` then `_magnitude` for one stereo chunk of `SEGMENT` samples:
/// `[left re, left im, right re, right im]`, each `BINS × FRAMES`, row-major by bin.
pub fn spec(channels: [&[f32]; 2]) -> Vec<f32> {
    let window = hann();
    let fft = FftPlanner::new().plan_fft_forward(NFFT);
    let scale = 1.0 / (NFFT as f32).sqrt();
    let length = channels[0].len();
    let le = length.div_ceil(HOP);
    let pad = HOP / 2 * 3;
    let mut out = vec![0f32; 4 * BINS * le];
    let mut buffer = vec![Complex32::default(); NFFT];
    for (c, x) in channels.iter().enumerate() {
        let outer = reflect(x, pad, pad + le * HOP - length);
        let centred = reflect(&outer, NFFT / 2, NFFT / 2);
        for t in 0..le {
            // Frames 2.. of the centred transform: `_spec` drops the first two.
            let start = (t + 2) * HOP;
            for (i, slot) in buffer.iter_mut().enumerate() {
                *slot = Complex32::new(centred[start + i] * window[i], 0.0);
            }
            fft.process(&mut buffer);
            for f in 0..BINS {
                out[((2 * c) * BINS + f) * le + t] = buffer[f].re * scale;
                out[((2 * c + 1) * BINS + f) * le + t] = buffer[f].im * scale;
            }
        }
    }
    out
}

/// `HTDemucs._ispec` for one source: `spectrum` as `spec` lays it out, back to stereo audio.
pub fn ispec(spectrum: &[f32], frames: usize, length: usize) -> [Vec<f32>; 2] {
    let window = hann();
    let fft = FftPlanner::new().plan_fft_inverse(NFFT);
    // `istft` with `normalized`: the forward scale undone, and its own 1/N.
    let scale = (NFFT as f32).sqrt() / NFFT as f32;
    let pad = HOP / 2 * 3;
    let target = HOP * length.div_ceil(HOP) + 2 * pad;
    let total_frames = frames + 4;
    let full = NFFT + HOP * (total_frames - 1);
    let mut buffer = vec![Complex32::default(); NFFT];
    let mut envelope = vec![0f32; full];
    for (k, _) in (0..total_frames).enumerate() {
        for i in 0..NFFT { envelope[k * HOP + i] += window[i] * window[i]; }
    }
    [0, 1].map(|c| {
        let mut sum = vec![0f32; full];
        for k in 0..total_frames {
            buffer.fill(Complex32::default());
            if (2..frames + 2).contains(&k) {
                let t = k - 2;
                for f in 0..BINS {
                    let value = Complex32::new(spectrum[((2 * c) * BINS + f) * frames + t], spectrum[((2 * c + 1) * BINS + f) * frames + t]);
                    buffer[f] = value;
                    if f > 0 { buffer[NFFT - f] = value.conj(); }
                }
            }
            fft.process(&mut buffer);
            for i in 0..NFFT { sum[k * HOP + i] += buffer[i].re * scale * window[i]; }
        }
        // Drop the centring, divide by the windows' overlap, then `_ispec`'s own crop.
        (0..length).map(|i| {
            let at = NFFT / 2 + pad + i;
            let weight = envelope[at];
            if at < target + NFFT / 2 && weight > 1e-11 { sum[at] / weight } else { 0.0 }
        }).collect()
    })
}

/// Where each chunk starts, and the triangle that blends neighbouring chunks.
pub fn plan(length: usize) -> (Vec<usize>, Vec<f32>) {
    let starts = (0..length.max(1)).step_by(STRIDE).collect();
    let half = SEGMENT / 2;
    let weight: Vec<f32> = (1..=half).chain((1..=SEGMENT - half).rev()).map(|w| w as f32).collect();
    let top = weight.iter().cloned().fold(0f32, f32::max);
    (starts, weight.into_iter().map(|w| w / top).collect())
}

/// A chunk of exactly `SEGMENT`, centred on `[offset, offset + SEGMENT)` and padded with the song
/// itself where there is song, as the reference does, else silence. Returns where the wanted
/// part starts inside it.
pub fn chunk(song: &[f32], offset: usize) -> (Vec<f32>, usize) {
    let wanted = SEGMENT.min(song.len() - offset);
    let delta = SEGMENT - wanted;
    let start = offset as isize - (delta / 2) as isize;
    let piece = (0..SEGMENT as isize).map(|i| {
        let at = start + i;
        if at >= 0 && (at as usize) < song.len() { song[at as usize] } else { 0.0 }
    }).collect();
    (piece, delta / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Option<Vec<f32>> {
        let dir = std::env::var("CASSETT_STEM_FIXTURES").ok()?;
        let bytes = std::fs::read(std::path::Path::new(&dir).join(name)).ok()?;
        Some(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
    }

    /// Against the model's own `_spec` and `_ispec`, when the reference files are there.
    #[test]
    fn spectrogram_matches_the_reference() {
        let (Some(mix), Some(expected), Some(back)) = (fixture("fixture-mix.f32"), fixture("fixture-spec.f32"), fixture("fixture-back.f32")) else {
            eprintln!("no fixtures: skipped");
            return;
        };
        let (left, right) = mix.split_at(SEGMENT);
        let ours = spec([left, right]);
        assert_eq!(ours.len(), expected.len());
        let worst = ours.iter().zip(&expected).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(worst < 1e-3, "spec differs by {worst}");
        let [l, r] = ispec(&expected, FRAMES, SEGMENT);
        let (want_l, want_r) = back.split_at(SEGMENT);
        let worst = l.iter().zip(want_l).chain(r.iter().zip(want_r)).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(worst < 1e-3, "ispec differs by {worst}");
    }

    #[test]
    fn chunks_cover_the_song_and_blend_to_one() {
        let (starts, weight) = plan(1_000_000);
        assert_eq!(starts[1], 257_985);
        assert!(starts.last().unwrap() + SEGMENT >= 1_000_000);
        assert!((weight[SEGMENT / 2 - 1] - 1.0).abs() < 1e-6);
    }
}
