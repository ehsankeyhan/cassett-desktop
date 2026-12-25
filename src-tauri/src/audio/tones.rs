//! What a song sounds like, five times a second: its twelve notes and seven loudness bands. The
//! same numbers as `computeTones` in the web's `lib/dj/tones.ts`, which finds the sections from
//! them; here it takes a few hundredths of a second instead of holding up the page.

use super::decode::Track;
use rustfft::{num_complex::Complex32, FftPlanner};

const NOTES: usize = 12;
const BANDS: usize = 7;
const RATE: f64 = 11_025.0;
const SIZE: usize = 4096;
const HOP: usize = SIZE / 2;
const BAND_EDGES: [f64; BANDS + 1] = [40.0, 120.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 5500.0];

pub struct Tones { pub notes: Vec<f32>, pub bands: Vec<f32>, pub frames: usize, pub seconds: f64 }

pub fn compute(track: &Track) -> Tones {
    let skip = ((track.rate as f64 / RATE).round() as usize).max(1);
    let rate = track.rate as f64 / skip as f64;
    let length = track.frames() as f64 / skip as f64;
    let frames = if length < SIZE as f64 { 0 } else { ((length - SIZE as f64) / HOP as f64) as usize + 1 };
    let window: Vec<f32> = (0..SIZE).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / SIZE as f64).cos()) as f32).collect();
    let places: Vec<(Option<usize>, Option<usize>)> = (0..SIZE / 2).map(|i| {
        let hz = i as f64 * rate / SIZE as f64;
        let note = (i > 0 && hz > 110.0 && hz < 2000.0).then(|| (12.0 * (hz / 440.0).log2()).round().rem_euclid(12.0) as usize);
        let band = (i > 0 && hz >= BAND_EDGES[0]).then(|| BAND_EDGES.iter().position(|edge| hz < *edge)).flatten().map(|b| b - 1);
        (note, band)
    }).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(SIZE);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut work = vec![Complex32::default(); SIZE];
    let (mut notes, mut bands) = (vec![0f32; frames * NOTES], vec![0f32; frames * BANDS]);
    for (f, (notes, bands)) in notes.chunks_exact_mut(NOTES).zip(bands.chunks_exact_mut(BANDS)).enumerate() {
        for (i, slot) in work.iter_mut().enumerate() {
            let at = (f * HOP + i) * skip * 2;
            let sum: f32 = track.samples[at..at + skip * 2].iter().sum();
            *slot = Complex32::new(sum / (2 * skip) as f32 * window[i], 0.0);
        }
        fft.process_with_scratch(&mut work, &mut scratch);
        let mut power = [1e-3f64; BANDS];
        for (value, (note, band)) in work.iter().zip(&places) {
            let p = value.norm_sqr();
            if let Some(note) = note { notes[*note] += p.sqrt(); }
            if let Some(band) = band { power[*band] += p as f64; }
        }
        let norm = notes.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 { notes.iter_mut().for_each(|v| *v /= norm); }
        for (band, power) in bands.iter_mut().zip(power) { *band = power.ln() as f32; }
    }
    Tones { notes, bands, frames, seconds: HOP as f64 / rate }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_a_is_an_a() {
        let samples = (0..44_100 * 3).flat_map(|i| { let v = (i as f32 / 44_100.0 * 440.0 * std::f32::consts::TAU).sin() * 0.5; [v, v] }).collect();
        let tones = compute(&Track { samples, rate: 44_100 });
        assert_eq!(tones.frames, 15);
        let frame = &tones.notes[NOTES * 5..NOTES * 6];
        assert!(frame[0] > 0.95, "{frame:?}");
        let bands = &tones.bands[BANDS * 5..BANDS * 6];
        assert!(bands.iter().enumerate().all(|(i, v)| i == 2 || *v < bands[2] - 5.0), "{bands:?}");
    }
}
