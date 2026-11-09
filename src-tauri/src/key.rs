//! The musical key, as Cassett's server finds it: Deezer's S-KEY (MIT) over the whole song at
//! 22.05 kHz, peak-normalised. Exported with the same arithmetic; it agreed with the original on
//! every song it was checked against.

use beat_this::{Model, Runtime, RtenRuntime, Tensor};
use std::path::Path;

pub const RATE: u32 = 22_050;

/// The model's 24 outputs in order: (pitch class with C = 0, major).
const KEYS: [(u8, bool); 24] = [
    (9, true), (10, true), (11, true), (0, true), (1, true), (2, true), (3, true), (4, true), (5, true), (6, true), (7, true), (8, true),
    (11, false), (0, false), (1, false), (2, false), (3, false), (4, false), (5, false), (6, false), (7, false), (8, false), (9, false), (10, false),
];

/// (pitch class, "major" or "minor"), as the catalog's `keyPitchClass` and `keyMode`.
pub fn detect(model_path: &Path, track: &crate::audio::decode::Track) -> Result<Option<(u8, &'static str)>, String> {
    let mut wave = crate::vocals::resample_mono(track, RATE);
    let peak = wave.iter().fold(0f32, |m, v| m.max(v.abs()));
    if peak == 0.0 || wave.len() < RATE as usize * 10 { return Ok(None); }
    wave.iter_mut().for_each(|v| *v /= peak);
    let mut model = RtenRuntime.load_model(model_path).map_err(|e| e.to_string())?;
    let input = Tensor { shape: vec![1, wave.len()], data: wave };
    let outputs = model.run(&[("wave", &input)]).map_err(|e| e.to_string())?;
    let probs = &outputs.get("logits").ok_or("no output from the key model")?.data;
    let best = probs.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i).ok_or("empty key output")?;
    let (pitch, major) = KEYS[best];
    Ok(Some((pitch, if major { "major" } else { "minor" })))
}
