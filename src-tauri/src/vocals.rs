//! Where the vocals are, as Cassett's server finds them: FireRed-AED over 16 kHz audio, in
//! 60-second chunks with a second of context either side, speech and singing both counted as
//! vocals, with the same smoothing and thresholds. The model is 2.4 MB and runs on the processor.

use beat_this::{Model, Runtime, RtenRuntime, Tensor};
use rustfft::{num_complex::Complex32, FftPlanner};
use std::path::Path;

pub const RATE: u32 = 16_000;
const FRAME: usize = 400; // 25 ms
const SHIFT: usize = 160; // 10 ms
const PADDED: usize = 512;
const BINS: usize = 80;
const SPEECH: usize = 0;
const SINGING: usize = 1;

/// Kaldi's 80-bin log mel filterbank with its default options (`kaldi-native-fbank`):
/// DC removed, pre-emphasis 0.97, Povey window, power spectrum, 20 Hz to Nyquist, no dither.
/// `pcm` holds 16 kHz samples on the int16 scale.
pub fn fbank(pcm: &[f32]) -> Vec<f32> {
    if pcm.len() < FRAME { return Vec::new(); }
    let frames = 1 + (pcm.len() - FRAME) / SHIFT;
    let window: Vec<f32> = (0..FRAME).map(|n| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / (FRAME - 1) as f64).cos()).powf(0.85) as f32).collect();
    let mel = |f: f64| 1127.0 * (1.0 + f / 700.0).ln();
    let (low, high) = (mel(20.0), mel(RATE as f64 / 2.0));
    let delta = (high - low) / (BINS + 1) as f64;
    let fft_bins = PADDED / 2;
    let width = RATE as f64 / PADDED as f64;
    let banks: Vec<Vec<(usize, f32)>> = (0..BINS).map(|b| {
        let (left, centre, right) = (low + b as f64 * delta, low + (b + 1) as f64 * delta, low + (b + 2) as f64 * delta);
        (0..fft_bins).filter_map(|i| {
            let m = mel(i as f64 * width);
            if m > left && m < right {
                let weight = if m <= centre { (m - left) / (centre - left) } else { (right - m) / (right - centre) };
                Some((i, weight as f32))
            } else { None }
        }).collect()
    }).collect();
    let fft = FftPlanner::new().plan_fft_forward(PADDED);
    let mut buffer = vec![Complex32::default(); PADDED];
    let mut out = Vec::with_capacity(frames * BINS);
    let mut frame = [0f32; FRAME];
    for f in 0..frames {
        frame.copy_from_slice(&pcm[f * SHIFT..f * SHIFT + FRAME]);
        let mean = frame.iter().sum::<f32>() / FRAME as f32;
        frame.iter_mut().for_each(|v| *v -= mean);
        for i in (1..FRAME).rev() { frame[i] -= 0.97 * frame[i - 1]; }
        frame[0] -= 0.97 * frame[0];
        for (i, slot) in buffer.iter_mut().enumerate() {
            *slot = Complex32::new(if i < FRAME { frame[i] * window[i] } else { 0.0 }, 0.0);
        }
        fft.process(&mut buffer);
        for bank in &banks {
            let energy: f32 = bank.iter().map(|&(i, w)| w * buffer[i].norm_sqr()).sum();
            out.push(energy.max(f32::EPSILON).ln());
        }
    }
    out
}

/// The model's probabilities per 10 ms frame: speech, singing, music.
fn probabilities(model: &mut impl Model, pcm: &[f32]) -> Result<Vec<[f32; 3]>, String> {
    let features = fbank(pcm);
    let frames = features.len() / BINS;
    if frames == 0 { return Ok(Vec::new()); }
    let input = Tensor { shape: vec![1, frames, BINS], data: features };
    let outputs = model.run(&[("fbank", &input)]).map_err(|e| e.to_string())?;
    let probs = outputs.get("probs").ok_or("no probabilities from the vocal model")?;
    Ok(probs.data.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect())
}

/// FireRed's post-processing for one event, with Cassett's settings: a 5-frame moving average,
/// the threshold, then at least 20 frames to start and 20 frames of quiet to end, the start
/// pulled back by the smoothing delay. Returns (start, end) in seconds.
pub fn segments(probs: &[f32], threshold: f32, duration_s: f64) -> Vec<(f64, f64)> {
    const SMOOTH: usize = 5;
    const MIN_EVENT: usize = 20;
    const MIN_SILENCE: usize = 20;
    if probs.is_empty() { return Vec::new(); }
    let smoothed: Vec<f32> = (0..probs.len()).map(|i| {
        let from = i.saturating_sub(SMOOTH - 1);
        let window = &probs[from..=i];
        // `np.convolve(..., 'full')` divides by the full window even before it has filled, but
        // the reference then replaces those first frames by the mean of what there is.
        window.iter().sum::<f32>() / if i < SMOOTH - 1 { window.len() as f32 } else { SMOOTH as f32 }
    }).collect();
    let on: Vec<bool> = smoothed.iter().map(|&p| p >= threshold).collect();
    let mut decisions = vec![false; on.len()];
    #[derive(PartialEq)]
    enum State { Silence, MaybeVoice, Voice, MaybeSilence }
    let (mut state, mut voice_start, mut silence_start) = (State::Silence, 0usize, 0usize);
    for (t, &is_on) in on.iter().enumerate() {
        match state {
            State::Silence => if is_on { state = State::MaybeVoice; voice_start = t; },
            State::MaybeVoice => if is_on {
                if t - voice_start >= MIN_EVENT { state = State::Voice; decisions[voice_start..t].fill(true); }
            } else { state = State::Silence; },
            State::Voice => if !is_on { state = State::MaybeSilence; silence_start = t; },
            State::MaybeSilence => if !is_on {
                if t - silence_start >= MIN_SILENCE { state = State::Silence; }
            } else { state = State::Voice; },
        }
        decisions[t] = matches!(state, State::Voice | State::MaybeSilence);
    }
    let mut fixed = decisions.clone();
    for t in 1..decisions.len() {
        if !decisions[t - 1] && decisions[t] { fixed[t.saturating_sub(SMOOTH)..t].fill(true); }
    }
    let shift = SHIFT as f64 / RATE as f64;
    let mut found = Vec::new();
    let mut start = None;
    for (t, &d) in fixed.iter().enumerate() {
        match (d, start) {
            (true, None) => start = Some(t),
            (false, Some(s)) => { found.push((s as f64 * shift, t as f64 * shift)); start = None; }
            _ => {}
        }
    }
    if let Some(s) = start {
        let end = (fixed.len() as f64 * shift + FRAME as f64 / RATE as f64).min(duration_s);
        found.push((s as f64 * shift, end));
    }
    found.into_iter().map(|(a, b)| ((a * 1000.0).round() / 1000.0, (b * 1000.0).round() / 1000.0)).collect()
}

/// The whole song, 16 kHz mono on the int16 scale, to Cassett's `vocalRegions` in milliseconds.
pub fn regions(model_path: &Path, pcm: &[f32]) -> Result<Vec<(i64, i64)>, String> {
    let mut model = RtenRuntime.load_model(model_path).map_err(|e| e.to_string())?;
    let total = pcm.len();
    let chunk = 60 * RATE as usize;
    let context = RATE as usize;
    let mut events: Vec<(i64, i64)> = Vec::new();
    for central in (0..total).step_by(chunk) {
        let begin = central.saturating_sub(context);
        let end = (central + chunk + context).min(total);
        let piece = &pcm[begin..end];
        let probs = probabilities(&mut model, piece)?;
        let duration = piece.len() as f64 / RATE as f64;
        let lower = central as f64 / 16.0;
        let upper = (total as f64 / 16.0).min((central + chunk) as f64 / 16.0);
        for (index, threshold) in [(SPEECH, 0.4), (SINGING, 0.5)] {
            let column: Vec<f32> = probs.iter().map(|p| p[index]).collect();
            for (a, b) in segments(&column, threshold, duration) {
                let a = lower.max((a * 1000.0 + begin as f64 / 16.0).round());
                let b = upper.min((b * 1000.0 + begin as f64 / 16.0).round());
                if b > a { events.push((a as i64, b as i64)); }
            }
        }
    }
    events.sort();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (a, b) in events {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    Ok(merged)
}

/// Down to 16 kHz mono on the int16 scale, as the reference reads it (ffmpeg's resampler).
pub fn to_input(track: &crate::audio::decode::Track) -> Vec<f32> {
    resample_mono(track, RATE).into_iter().map(|v| (v * 32768.0).round().clamp(-32768.0, 32767.0)).collect()
}

/// Mono at `rate`: a windowed-sinc low-pass just under the new Nyquist, read at each output instant.
pub fn resample_mono(track: &crate::audio::decode::Track, rate: u32) -> Vec<f32> {
    const TAPS: isize = 32; // each side
    let ratio = track.rate as f64 / rate as f64;
    let cutoff = 0.97 * (rate.min(track.rate)) as f64 / 2.0 / track.rate as f64; // of the input rate
    let mono: Vec<f32> = track.samples.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect();
    let frames = (mono.len() as f64 / ratio) as usize;
    (0..frames).map(|i| {
        let centre = i as f64 * ratio;
        let base = centre.floor() as isize;
        let mut sum = 0f64;
        for k in (base - TAPS + 1)..=(base + TAPS) {
            if k < 0 || k as usize >= mono.len() { continue; }
            let x = k as f64 - centre;
            let sinc = if x.abs() < 1e-9 { 2.0 * cutoff } else { (2.0 * std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * x) };
            let window = 0.5 + 0.5 * (std::f64::consts::PI * x / TAPS as f64).cos();
            sum += mono[k as usize] as f64 * sinc * window;
        }
        sum as f32
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture<T: Copy>(name: &str, read: fn([u8; 4]) -> T, width: usize) -> Option<Vec<T>> {
        let dir = std::env::var("CASSETT_VOCAL_FIXTURES").ok()?;
        let bytes = std::fs::read(Path::new(&dir).join(name)).ok()?;
        Some(bytes.chunks_exact(width).map(|b| { let mut a = [0u8; 4]; a[..width].copy_from_slice(b); read(a) }).collect())
    }

    /// Against `kaldi-native-fbank` and the PyTorch model on 20 s of a real song.
    #[test]
    fn fbank_and_model_match_the_reference() {
        let (Some(pcm), Some(want), Some(probs)) = (
            fixture("fixture-pcm.i16", |b| i16::from_le_bytes([b[0], b[1]]) as f32, 2),
            fixture("fixture-fbank.f32", f32::from_le_bytes, 4),
            fixture("fixture-probs.f32", f32::from_le_bytes, 4),
        ) else { eprintln!("no fixtures: skipped"); return };
        let ours = fbank(&pcm);
        assert_eq!(ours.len(), want.len());
        let worst = ours.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(worst < 2e-2, "fbank differs by {worst}");
        let dir = std::env::var("CASSETT_VOCAL_FIXTURES").unwrap();
        let mut model = RtenRuntime.load_model(&Path::new(&dir).join("firered-aed.onnx")).unwrap();
        let got = probabilities(&mut model, &pcm).unwrap();
        let worst = got.iter().flatten().zip(&probs).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(worst < 1e-2, "probabilities differ by {worst}");
    }

    #[test]
    fn smoothing_needs_twenty_frames_in_and_twenty_out() {
        let mut probs = vec![0.0; 30];
        probs.extend(vec![0.9; 50]);
        probs.extend(vec![0.0; 10]); // a short gap is bridged
        probs.extend(vec![0.9; 50]);
        probs.extend(vec![0.0; 60]);
        let found = segments(&probs, 0.5, 2.0);
        assert_eq!(found.len(), 1, "{found:?}");
        let (a, b) = found[0];
        // The twenty quiet frames that end a region still count as part of it, as in the reference.
        assert!((0.25..0.33).contains(&a) && (1.55..1.70).contains(&b), "{found:?}");
        assert!(segments(&[0.9; 10], 0.5, 1.0).is_empty(), "too short to count");
    }
}
