//! Track analysis on this computer, the same kind Cassett's servers make and in the same shape as
//! `/api/playback/analysis`, so the DJ's grid, Sync, key display and AutoMix use it as they are:
//!
//! - beats, downbeats and tempo: Beat This! (the model Cassett uses), in pure Rust;
//! - loudness and true peak: EBU R128, as Cassett measures it;
//! - where the music starts and ends: 100 ms windows above -60 dBFS, as Cassett finds it;
//! - energy: worked out here from loudness, rhythm density and brightness (Cassett's own energy
//!   model is GPL-licensed and cannot ship in this app);
//! - vocals: FireRed-AED, as Cassett's server runs it (speech and singing, 60 s chunks);
//! - key: S-KEY, once its model is added.

use crate::audio::decode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter};

/// Bumped when results change shape or meaning; older rows are redone on request.
pub const VERSION: i64 = 2;

#[derive(Deserialize, Clone)]
pub struct Item { pub id: String, pub source: String }

#[derive(Serialize, Clone)]
struct Event { id: String, status: &'static str, progress: f32, message: Option<String> }

struct Queue { items: VecDeque<Item>, running: bool }

fn queue() -> &'static Mutex<Queue> {
    static QUEUE: OnceLock<Mutex<Queue>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(Queue { items: VecDeque::new(), running: false }))
}

fn tell(app: &AppHandle, id: &str, status: &'static str, progress: f32, message: Option<String>) {
    let _ = app.emit("analysis", Event { id: id.to_owned(), status, progress, message });
}

/// The listener paused analysis: the worker waits before the next song and between a song's steps.
static PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn hold() {
    while PAUSED.load(std::sync::atomic::Ordering::Relaxed) { std::thread::sleep(std::time::Duration::from_millis(200)); }
}

/// Pauses or resumes the queue; with no value, only says which it is.
#[tauri::command]
pub fn analysis_pause(app: AppHandle, paused: Option<bool>) -> bool {
    if let Some(paused) = paused {
        PAUSED.store(paused, std::sync::atomic::Ordering::Relaxed);
        let _ = app.emit("analysis-paused", paused);
    }
    PAUSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Queues songs and starts the worker if it is idle. Songs already waiting are not added twice.
#[tauri::command]
pub fn analysis_queue(app: AppHandle, items: Vec<Item>) -> Result<(), String> {
    let start = {
        let mut q = queue().lock().map_err(|e| e.to_string())?;
        for item in items {
            if !q.items.iter().any(|i| i.id == item.id) {
                tell(&app, &item.id, "waiting", 0.0, None);
                q.items.push_back(item);
            }
        }
        let start = !q.running;
        q.running = true;
        start
    };
    if start { std::thread::spawn(move || work(app)); }
    Ok(())
}

/// One song at a time, at low priority, so playing and mixing stay smooth.
fn work(app: AppHandle) {
    crate::background::lower_this_thread();
    loop {
        hold();
        let next = {
            let Ok(mut q) = queue().lock() else { return };
            match q.items.pop_front() { Some(item) => item, None => { q.running = false; return; } }
        };
        tell(&app, &next.id, "working", 0.02, None);
        match analyse(&app, &next) {
            Ok(result) => {
                crate::library::save_analysis(&app, &next.id, &result, VERSION);
                tell(&app, &next.id, "done", 1.0, None);
            }
            Err(error) => tell(&app, &next.id, "failed", 0.0, Some(error)),
        }
    }
}

/// The song's bytes, from wherever this computer has it: a folder, a download, or the catalog.
fn song_bytes(app: &AppHandle, source: &str) -> Result<Vec<u8>, String> {
    if let Some(id) = source.strip_prefix("local-track:") {
        let path = crate::library::local_path(app, id).ok_or("this song is no longer in your folders")?;
        return std::fs::read(path).map_err(|e| e.to_string());
    }
    let path = source.split_once("://").map_or(source, |(_, rest)| rest.find('/').map_or(rest, |at| &rest[at..]));
    if let Some(file) = crate::downloads::local_file(app, path) { return std::fs::read(file).map_err(|e| e.to_string()); }
    if !path.starts_with("/api/") { return Err("no way to reach this song".into()); }
    tauri::async_runtime::block_on(async {
        let mut response = crate::api_proxy::start_download(path).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? { bytes.extend_from_slice(&chunk); }
        Ok(bytes)
    })
}

fn mono(track: &decode::Track) -> Vec<f32> {
    track.samples.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect()
}

fn analyse(app: &AppHandle, item: &Item) -> Result<serde_json::Value, String> {
    let bytes = song_bytes(app, &item.source)?;
    tell(app, &item.id, "working", 0.1, None);
    hold();
    let track = decode::decode(bytes)?;
    let duration_ms = (track.seconds() * 1000.0).round() as i64;
    let (lufs, true_peak) = loudness(&track);
    let (start_ms, end_ms) = audible_span(&track, duration_ms);
    tell(app, &item.id, "working", 0.25, None);
    hold();

    let (beats, downbeats) = beats(app, &track, &item.id)?;
    let bpm = tempo(&beats);
    tell(app, &item.id, "working", 0.85, None);
    hold();
    let energy = energy(&track, lufs, &beats);
    tell(app, &item.id, "working", 0.9, None);
    hold();
    let vocals = vocal_regions(app, &track, &item.id)?;
    tell(app, &item.id, "working", 0.95, None);
    hold();
    let key = musical_key(app, &track, &item.id)?;
    let cues = hot_cues(&track, &downbeats, &vocals, start_ms, end_ms);
    let (key_pitch, key_mode) = match key { Some((p, m)) => (json!(p), json!(m)), None => (json!(null), json!(null)) };

    Ok(json!({
        "features": {
            "bpm": bpm, "keyPitchClass": key_pitch, "keyMode": key_mode, "energy": energy,
            "integratedLufs": lufs, "truePeakDbtp": true_peak,
            "analysisVersion": VERSION, "sourceGeneration": 0, "audioHash": item.id,
        },
        "durationMs": duration_ms, "audioStartMs": start_ms, "audioEndMs": end_ms,
        "beatsMs": beats.iter().map(|s| (s * 1000.0).round() as i64).collect::<Vec<_>>(),
        "downbeatsMs": downbeats.iter().map(|s| (s * 1000.0).round() as i64).collect::<Vec<_>>(),
        "vocalRegions": vocals.iter().map(|(a, b)| json!({ "startMs": a, "endMs": b })).collect::<Vec<_>>(),
        "hotCues": cues.iter().map(|(ms, label)| json!({ "ms": ms, "label": label })).collect::<Vec<_>>(),
        "transitionWindows": null, "tempoRegions": null,
    }))
}

/// Eight hot cues where DJs put them: first beat, mix-in, first vocal, drop, breakdown, second drop,
/// outro and mix-out. Every one sits on a phrase (8-bar) start, except the vocal, which takes the
/// downbeat it comes in on. Drops and breakdowns are the biggest rises and falls in bass energy.
fn hot_cues(track: &decode::Track, downbeats: &[f32], vocals: &[(i64, i64)], start_ms: i64, end_ms: i64) -> Vec<(i64, &'static str)> {
    let bars: Vec<i64> = downbeats.iter().map(|s| (s * 1000.0).round() as i64).filter(|ms| *ms >= start_ms - 200 && *ms < end_ms).collect();
    if bars.len() < 16 { return Vec::new(); }
    // Bass level per bar: a gentle low-pass (about 150 Hz) and its RMS.
    let rate = track.rate as f32;
    let a = 1.0 - (-2.0 * std::f32::consts::PI * 150.0 / rate).exp();
    let mut low = 0f32;
    let bass: Vec<f32> = track.samples.chunks_exact(2).map(|f| { low += a * ((f[0] + f[1]) * 0.5 - low); low }).collect();
    let level = |from: i64, to: i64| {
        let (x, y) = ((from.max(0) as f32 / 1000.0 * rate) as usize, ((to as f32 / 1000.0 * rate) as usize).min(bass.len()));
        if y <= x { return 0.0; }
        (bass[x..y].iter().map(|v| v * v).sum::<f32>() / (y - x) as f32).sqrt()
    };
    let bar_ms = (bars[bars.len() - 1] - bars[0]) / (bars.len() as i64 - 1);
    let loudest = (0..bars.len()).map(|i| level(bars[i], bars[i] + bar_ms)).fold(0f32, f32::max).max(1e-6);
    let phrases: Vec<usize> = (0..bars.len()).step_by(8).collect();
    // Change at a phrase start: the next 8 bars against the previous 8, as a share of the loudest bar.
    let change = |i: usize| {
        let at = bars[i];
        (level(at, at + bar_ms * 8) - level(at - bar_ms * 8, at)) / loudest
    };
    let first = bars[0];
    let last_phrase = *phrases.iter().rev().find(|&&i| bars[i] + bar_ms * 8 <= end_ms).unwrap_or(&phrases[0]);
    let mut cues: Vec<(i64, &'static str)> = vec![(first, "Start")];
    if phrases.len() > 2 { cues.push((bars[phrases[2]], "Mix in")); } // 16 bars in
    if let Some((v, _)) = vocals.iter().find(|(s, e)| e - s > 2_000 && *s > first) {
        if let Some(b) = bars.iter().rev().find(|b| **b <= *v + 150) { cues.push((*b, "Vocal")); }
    }
    let inner: Vec<usize> = phrases.iter().copied().filter(|&i| i >= 8 && bars[i] < bars[last_phrase]).collect();
    let rise = |from: i64| inner.iter().copied().filter(|&i| bars[i] > from).max_by(|&x, &y| change(x).total_cmp(&change(y))).filter(|&i| change(i) > 0.08);
    if let Some(drop) = rise(first) {
        cues.push((bars[drop], "Drop"));
        let fall = inner.iter().copied().filter(|&i| i > drop).min_by(|&x, &y| change(x).total_cmp(&change(y))).filter(|&i| change(i) < -0.08);
        if let Some(down) = fall {
            cues.push((bars[down], "Breakdown"));
            if let Some(again) = rise(bars[down]) { cues.push((bars[again], "Drop 2")); }
        }
    }
    // Outro: the last phrase where the bass falls away, else 32 bars from the end.
    let outro = inner.iter().rev().copied().find(|&i| bars[i] > end_ms - bar_ms * 48 && change(i) < -0.08)
        .map(|i| bars[i]).unwrap_or_else(|| bars[last_phrase.saturating_sub(24)]);
    cues.push((outro, "Outro"));
    cues.push((bars[last_phrase.saturating_sub(8)].max(outro), "Mix out"));
    // One cue per place, in time order, at most eight.
    cues.sort_by_key(|c| c.0);
    cues.dedup_by(|b, a| (b.0 - a.0).abs() < bar_ms * 4);
    cues.truncate(8);
    cues
}

/// EBU R128 integrated loudness and true peak, the figures Cassett levels tracks by.
fn loudness(track: &decode::Track) -> (Option<f64>, Option<f64>) {
    use ebur128::{EbuR128, Mode};
    let Ok(mut meter) = EbuR128::new(2, track.rate, Mode::I | Mode::TRUE_PEAK) else { return (None, None) };
    if meter.add_frames_f32(&track.samples).is_err() { return (None, None); }
    let lufs = meter.loudness_global().ok().filter(|v| v.is_finite());
    let peak = [0, 1].iter().filter_map(|&c| meter.true_peak(c).ok()).fold(0f64, f64::max);
    (lufs, (peak > 0.0).then(|| 20.0 * peak.log10()))
}

/// Where sound begins and ends: the first and last 100 ms window above -60 dBFS.
fn audible_span(track: &decode::Track, duration_ms: i64) -> (i64, i64) {
    let window = (track.rate as usize / 10).max(1);
    let samples = mono(track);
    let loud: Vec<bool> = samples.chunks(window).map(|w| (w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32).sqrt() > 0.001).collect();
    let first = loud.iter().position(|&l| l).unwrap_or(0) as i64 * 100;
    let last = loud.iter().rposition(|&l| l).map_or(duration_ms, |i| ((i as i64 + 1) * 100).min(duration_ms));
    (first, last)
}

/// Beat This! over the whole song: beats and downbeats in seconds.
fn beats(app: &AppHandle, track: &decode::Track, id: &str) -> Result<(Vec<f32>, Vec<f32>), String> {
    use beat_this::{BeatThis, RtenRuntime};
    static MODEL: OnceLock<Mutex<BeatThis<<RtenRuntime as beat_this::Runtime>::Model>>> = OnceLock::new();
    let model = match MODEL.get() {
        Some(model) => model,
        None => {
            let progress = |share: f32, _mb: u64| tell(app, id, "working", 0.25 + share * 0.1, Some("downloading the beat model".into()));
            let mel = tauri::async_runtime::block_on(crate::models::ensure(app, &crate::models::BEAT_MEL, &progress))?;
            let beat = tauri::async_runtime::block_on(crate::models::ensure(app, &crate::models::BEAT_THIS, &progress))?;
            let built = BeatThis::new(&RtenRuntime, &mel, &beat).map_err(|e| e.to_string())?;
            MODEL.get_or_init(|| Mutex::new(built))
        }
    };
    let mut model = model.lock().map_err(|e| e.to_string())?;
    let found = model.analyze_audio(&mono(track), track.rate).map_err(|e| e.to_string())?;
    Ok((found.beats, found.downbeats))
}

/// FireRed-AED over the whole song, as Cassett's server runs it.
fn vocal_regions(app: &AppHandle, track: &decode::Track, id: &str) -> Result<Vec<(i64, i64)>, String> {
    let progress = |share: f32, _mb: u64| tell(app, id, "working", 0.9 + share * 0.05, Some("downloading the vocal model".into()));
    let model = tauri::async_runtime::block_on(crate::models::ensure(app, &crate::models::VOCALS, &progress))?;
    crate::vocals::regions(&model, &crate::vocals::to_input(track))
}

/// S-KEY over the whole song, as Cassett's server runs it.
fn musical_key(app: &AppHandle, track: &decode::Track, id: &str) -> Result<Option<(u8, &'static str)>, String> {
    let progress = |share: f32, _mb: u64| tell(app, id, "working", 0.95 + share * 0.04, Some("downloading the key model".into()));
    let model = tauri::async_runtime::block_on(crate::models::ensure(app, &crate::models::KEY, &progress))?;
    crate::key::detect(&model, track)
}

/// Tempo from the median gap between beats, folded into the range DJs count in.
fn tempo(beats: &[f32]) -> Option<f64> {
    let mut gaps: Vec<f32> = beats.windows(2).map(|w| w[1] - w[0]).filter(|g| (0.2..2.0).contains(g)).collect();
    if gaps.len() < 8 { return None; }
    gaps.sort_by(|a, b| a.total_cmp(b));
    let gap = gaps[gaps.len() / 2] as f64;
    // Beat This marks beats on a 20 ms grid, so one gap is coarse (125 or 130.4, never 128). A
    // line through every beat against its beat number averages that out over the whole song,
    // and numbering by the median gap keeps a missed or doubled beat from bending it.
    // Each beat's number counts on from the one before (a gap of two means a beat was missed), so
    // the small error of the median gap never adds up along the song.
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(beats.len());
    let mut k = 0.0;
    for (i, &t) in beats.iter().enumerate() {
        if i > 0 { k += ((t - beats[i - 1]) as f64 / gap).round().max(1.0); }
        points.push((k, t as f64));
    }
    // Least squares: seconds per beat, and where beat 0 falls.
    let fit = |pts: &[(f64, f64)]| -> Option<(f64, f64)> {
        let n = pts.len() as f64;
        let (mk, mt) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
        let (num, den) = pts.iter().fold((0.0, 0.0), |(a, b), p| (a + (p.0 - mk) * (p.1 - mt), b + (p.0 - mk).powi(2)));
        (den > 0.0).then(|| (num / den, mt - num / den * mk))
    };
    let (slope, origin) = fit(&points)?;
    // Once more without the beats that sit far off that line (a fill, a break).
    let close: Vec<(f64, f64)> = points.iter().copied().filter(|p| (p.1 - (origin + slope * p.0)).abs() < gap * 0.25).collect();
    let period = if close.len() >= 8 { fit(&close).map_or(slope, |f| f.0) } else { slope };
    if !(period > 0.0) { return None; }
    let mut bpm = 60.0 / period;
    while bpm < 70.0 { bpm *= 2.0; }
    while bpm > 180.0 { bpm /= 2.0; }
    Some((bpm * 100.0).round() / 100.0)
}

/// 0 to 1, as the catalog's energy reads: how loud, how busy and how bright the song is.
fn energy(track: &decode::Track, lufs: Option<f64>, beats: &[f32]) -> Option<f64> {
    let samples = mono(track);
    if samples.is_empty() { return None; }
    let loudness = lufs.map_or(0.5, |l| ((l + 20.0) / 14.0).clamp(0.0, 1.0));
    // Busy: how much the level changes from one 46 ms window to the next.
    let window = (track.rate as usize / 22).max(1);
    let levels: Vec<f32> = samples.chunks(window).map(|w| (w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32).sqrt()).collect();
    let mean = levels.iter().sum::<f32>() / levels.len().max(1) as f32;
    let flux = levels.windows(2).map(|w| (w[1] - w[0]).max(0.0)).sum::<f32>() / levels.len().max(1) as f32 / mean.max(1e-6);
    let busy = (flux as f64 / 0.25).clamp(0.0, 1.0);
    // Bright: the share of the signal that changes sample to sample, a cheap stand-in for highs.
    let total = samples.iter().map(|v| v.abs()).sum::<f32>().max(1e-6);
    let high = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f32>() / total;
    let bright = (high as f64 / 0.6).clamp(0.0, 1.0);
    let pace = if beats.len() > 8 { 1.0 } else { 0.6 };
    Some((((0.5 * loudness + 0.3 * busy + 0.2 * bright) * pace) * 1000.0).round() / 1000.0)
}

/// Where analysis results live, for Settings → Storage.
pub fn models_present(app: &AppHandle) -> Vec<PathBuf> {
    [&crate::models::BEAT_MEL, &crate::models::BEAT_THIS, &crate::models::VOCALS, &crate::models::KEY].iter().filter_map(|s| crate::models::present(app, s)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_folds_into_dj_range_and_needs_enough_beats() {
        let beats: Vec<f32> = (0..40).map(|i| i as f32 * 0.25).collect(); // 240 BPM counted in halves
        assert_eq!(tempo(&beats), Some(120.0));
        assert_eq!(tempo(&beats[..5]), None);
        // 128 BPM marked on Beat This's 20 ms grid: one gap says 125 or 130.4, the line says 128.
        let grid: Vec<f32> = (0..200).map(|i| ((i as f64 * 60.0 / 128.0 / 0.02).round() * 0.02) as f32).collect();
        assert_eq!(tempo(&grid), Some(128.0));
    }

    #[test]
    fn span_and_loudness_of_a_tone_with_silence_around_it() {
        let rate = 44_100;
        let mut samples = vec![0f32; rate as usize * 2]; // 1 s of silence
        for i in 0..rate as usize * 2 { let v = (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5; samples.extend([v, v]); }
        samples.extend(vec![0f32; rate as usize * 2]);
        let track = decode::Track { samples, rate };
        let (start, end) = audible_span(&track, 4000);
        assert_eq!((start, end), (1000, 3000));
        let (lufs, peak) = loudness(&track);
        assert!(lufs.is_some_and(|l| (-12.0..-6.0).contains(&l)), "{lufs:?}");
        assert!(peak.is_some_and(|p| (-7.0..-5.0).contains(&p)), "{peak:?}");
    }
}
