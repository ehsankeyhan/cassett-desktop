//! Stems for the DJ decks: HTDemucs, run on this machine through ONNX Runtime: CoreML on a Mac
//! (GPU and Neural Engine, Apple Silicon; the processor on Intel Macs), DirectML on Windows (any DirectX 12 GPU), and
//! the processor wherever neither is there. The model downloads once, on first use, from
//! Cassett's own storage and is checked against its hash before it is trusted.

use crate::audio::separate::{self, FRAMES, SEGMENT};
use crate::audio::{decode, mixer::Command};
use crate::commands::AudioState;
use ort::session::Session;
use ort::value::Tensor;
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{AppHandle, Emitter, Manager, State};

const RATE: u32 = 44_100;
/// The deck's order: vocals, drums, bass, other. The model's: drums, bass, other, vocals.
const DECK_ORDER: [usize; 4] = [3, 0, 1, 2];
const STEM_FILES: [&str; 4] = ["vocals", "drums", "bass", "other"];

#[derive(Serialize, Clone)]
pub struct Event {
    deck: usize,
    /// The song the work is for, so a deck that has moved on can ignore it.
    track: Option<String>,
    model: &'static str,
    /// downloading, preparing, working, ready, failed
    status: &'static str,
    progress: f32,
    seconds: Option<f32>,
    song_seconds: Option<f32>,
    message: Option<String>,
    /// graphics and Neural Engine, graphics, or processor
    device: Option<&'static str>,
}

/// Where the network runs, for the panel to say.
static DEVICE: OnceLock<&'static str> = OnceLock::new();

/// The first chunk went through: an Intel Mac's GPU trial is over and it worked.
fn confirm_device(app: &AppHandle) {
    if let Ok(models) = folder(app, "models") { let _ = std::fs::remove_file(models.join("intel-gpu-trial")); }
}

/// The newest request per deck; an older one still working gives up.
static RUNS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn folder(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join(name);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Writes the deck's song where separation can read it, named by its content.
pub fn keep_source(app: &AppHandle, _deck: usize, bytes: &[u8]) -> Option<PathBuf> {
    let mut hasher = DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    bytes[..bytes.len().min(1 << 16)].hash(&mut hasher);
    let file = app.path().app_cache_dir().ok()?.join("stems").join(format!("{:016x}.audio", hasher.finish()));
    std::fs::create_dir_all(file.parent()?).ok()?;
    if !file.exists() { std::fs::write(&file, bytes).ok()?; }
    Some(file)
}

fn runtime(app: &AppHandle) -> Result<&'static ort::environment::Environment, String> {
    static ENVIRONMENT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
    ENVIRONMENT.get_or_init(|| {
        let name = if cfg!(target_os = "windows") { "onnxruntime.dll" } else { "libonnxruntime.dylib" };
        let library = app.path().resource_dir().map_err(|e| e.to_string())?.join(name);
        ort::init_from(&library).map_err(|e| e.to_string())?.with_name("cassett-stems").build().map_err(|e| e.to_string())
    }).as_ref().map_err(Clone::clone)
}

/// One model build at a time: the console's warm-up and a Separate pressed meanwhile used to
/// compile the model twice at once, which on an 8 GB Mac ends in swapping and looks like a hang.
static BUILDING: Mutex<()> = Mutex::new(());

/// Marks a graphics processor that gave wrong stems: from then on this computer separates on the
/// processor. Some GPUs and drivers (Intel's integrated ones above all) compute this model wrongly
/// under DirectML, and on Macs CoreML could too.
const GPU_WRONG: &str = "gpu-wrong-results";
/// Written beside stems that passed the check, so saved stems are known good.
const CHECKED: &str = "checked";
/// What `separate_song` returns when the stems do not add back up to the song.
const WRONG_RESULTS: &str = "the graphics processor returned wrong results";

fn gpu_known_wrong(app: &AppHandle) -> bool {
    folder(app, "models").map(|m| m.join(GPU_WRONG).exists()).unwrap_or(false)
}

/// The same model on the processor alone: slower, always right.
fn cpu_session(app: &AppHandle, model: &Path) -> Result<&'static Mutex<Session>, String> {
    static SESSION: OnceLock<Mutex<Session>> = OnceLock::new();
    if let Some(found) = SESSION.get() { return Ok(found); }
    let _only_one = BUILDING.lock().map_err(|e| e.to_string())?;
    if let Some(found) = SESSION.get() { return Ok(found); }
    let mut builder = Session::builder(runtime(app)?).map_err(|e| e.to_string())?
        .with_intra_threads(crate::background::worker_threads()).map_err(|e| e.to_string())?;
    let built = builder.commit_from_file(model).map_err(|e| e.to_string())?;
    Ok(SESSION.get_or_init(|| Mutex::new(built)))
}

fn session(app: &AppHandle, model: &Path) -> Result<&'static Mutex<Session>, String> {
    if gpu_known_wrong(app) {
        DEVICE.set("processor").ok();
        return cpu_session(app, model);
    }
    static SESSION: OnceLock<Mutex<Session>> = OnceLock::new();
    if let Some(found) = SESSION.get() { return Ok(found); }
    let _only_one = BUILDING.lock().map_err(|e| e.to_string())?;
    if let Some(found) = SESSION.get() { return Ok(found); }
    // All cores but two, so playback and the window keep theirs while a song separates.
    let builder = Session::builder(runtime(app)?).map_err(|e| e.to_string())?
        .with_intra_threads(crate::background::worker_threads()).map_err(|e| e.to_string())?;
    // Intel Macs: CoreML's GPU path cannot take this model's tensors, so the processor does it.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let builder = {
        drop_coreml_cache(app);
        DEVICE.set("graphics and Neural Engine").ok();
        let coreml = ort::ep::CoreML::default()
            .with_model_format(ort::ep::coreml::ModelFormat::MLProgram)
            .with_compute_units(ort::ep::coreml::ComputeUnits::All)
            .with_static_input_shapes(true)
            .build();
        builder.with_execution_providers([coreml]).map_err(|e| e.to_string())?
    };
    // Intel Macs: CoreML's GPU path aborted on this model under Rosetta. On a real Intel Mac the
    // older NeuralNetwork format is tried on the GPU once; a crash leaves a marker, and from then
    // on the processor does the work.
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    let builder = {
        let models = folder(app, "models")?;
        let (trial, failed) = (models.join("intel-gpu-trial"), models.join("intel-gpu-failed"));
        if trial.exists() { let _ = std::fs::rename(&trial, &failed); }
        if failed.exists() {
            DEVICE.set("processor").ok();
            builder
        } else {
            let _ = std::fs::write(&trial, b"");
            DEVICE.set("graphics").ok();
            let coreml = ort::ep::CoreML::default()
                .with_model_format(ort::ep::coreml::ModelFormat::NeuralNetwork)
                .with_compute_units(ort::ep::coreml::ComputeUnits::CPUAndGPU)
                .with_static_input_shapes(true)
                .build();
            builder.with_execution_providers([coreml]).map_err(|e| e.to_string())?
        }
    };
    #[cfg(target_os = "windows")]
    let builder = {
        DEVICE.set("graphics").ok();
        // DirectML wants one stream of work at a time and no memory pattern.
        let directml = ort::ep::DirectML::default().build();
        builder.with_memory_pattern(false).map_err(|e| e.to_string())?
            .with_parallel_execution(false).map_err(|e| e.to_string())?
            .with_execution_providers([directml]).map_err(|e| e.to_string())?
    };
    let mut builder = builder;
    let built = builder.commit_from_file(model).map_err(|e| e.to_string())?;
    Ok(SESSION.get_or_init(|| Mutex::new(built)))
}

/// CoreML keeps no lasting copy of the compiled model: it would take over 600 MB for about ten
/// seconds saved, and the console prepares the model in the background anyway. Older copies go.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn drop_coreml_cache(app: &AppHandle) {
    if let Ok(dir) = app.path().app_data_dir() { let _ = std::fs::remove_dir_all(dir.join("coreml")); }
}

/// Stereo at 44.1 kHz, which is all the model takes.
fn to_model_rate(track: &decode::Track) -> [Vec<f32>; 2] {
    let ratio = track.rate as f64 / RATE as f64;
    let frames = (track.frames() as f64 / ratio) as usize;
    [0, 1].map(|c| (0..frames).map(|i| {
        let at = i as f64 * ratio;
        let (whole, t) = (at as usize, (at - at.floor()) as f32);
        let a = track.samples.get(whole * 2 + c).copied().unwrap_or(0.0);
        let b = track.samples.get((whole + 1) * 2 + c).copied().unwrap_or(a);
        a + (b - a) * t
    }).collect())
}

/// The whole song through the network, chunk by chunk. `None` if a newer request took over.
fn separate_song(app: &AppHandle, session: &Mutex<Session>, mix: &[Vec<f32>; 2], keep_going: &dyn Fn(f32) -> bool) -> Result<Option<[[Vec<f32>; 2]; 4]>, String> {
    let length = mix[0].len();
    // As the reference does: normalise by the mono mix, put back afterwards.
    let mono: Vec<f32> = (0..length).map(|i| (mix[0][i] + mix[1][i]) / 2.0).collect();
    let mean = mono.iter().sum::<f32>() / length.max(1) as f32;
    let std = (mono.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / (length.max(2) - 1) as f32).sqrt().max(1e-8);
    let song = [0, 1].map(|c| mix[c].iter().map(|v| (v - mean) / std).collect::<Vec<f32>>());

    let (starts, weight) = separate::plan(length);
    let mut out = [0; 4].map(|_| [vec![0f32; length], vec![0f32; length]]);
    let mut total = vec![0f32; length];
    for (n, &offset) in starts.iter().enumerate() {
        if !keep_going(n as f32 / starts.len() as f32) { return Ok(None); }
        let (left, inner) = separate::chunk(&song[0], offset);
        let (right, _) = separate::chunk(&song[1], offset);
        let spec = separate::spec([&left, &right]);
        let mut input = left;
        input.extend_from_slice(&right);
        let mut session = session.lock().map_err(|e| e.to_string())?;
        let outputs = session.run(ort::inputs! {
            "mix" => Tensor::from_array(([1usize, 2, SEGMENT], input)).map_err(|e| e.to_string())?,
            "spec" => Tensor::from_array(([1usize, 4, separate::BINS, FRAMES], spec)).map_err(|e| e.to_string())?,
        }).map_err(|e| e.to_string())?;
        if n == 0 { confirm_device(app); }
        let (_, freq) = outputs["freq"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let (_, time) = outputs["time"].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let wanted = SEGMENT.min(length - offset);
        let per_source = 4 * separate::BINS * FRAMES;
        let mut parts = [0; 4].map(|_| [vec![0f32; wanted], vec![0f32; wanted]]);
        for s in 0..4 {
            let [l, r] = separate::ispec(&freq[s * per_source..(s + 1) * per_source], FRAMES, SEGMENT);
            for (c, wave) in [l, r].iter().enumerate() {
                let branch = &time[(s * 2 + c) * SEGMENT..(s * 2 + c + 1) * SEGMENT];
                for i in 0..wanted { parts[s][c][i] = wave[inner + i] + branch[inner + i]; }
            }
        }
        // The four parts of a right separation add back up to the song, within a few percent.
        // Wrong results from a GPU (garbled, noisy, NaN) do not: stop and let the caller redo the
        // song on the processor.
        if !adds_up(&parts, [&song[0][offset..offset + wanted], &song[1][offset..offset + wanted]]) {
            return Err(WRONG_RESULTS.into());
        }
        for s in 0..4 {
            for c in 0..2 {
                for i in 0..wanted { out[s][c][offset + i] += parts[s][c][i] * weight[i]; }
            }
        }
        for i in 0..wanted { total[offset + i] += weight[i]; }
    }
    for source in &mut out {
        for channel in source.iter_mut() {
            for (value, w) in channel.iter_mut().zip(&total) { *value = *value / w.max(1e-8) * std + mean / 4.0; }
        }
    }
    Ok(Some(out))
}

/// Whether four separated parts sum back to the input: residual under 5% of its energy, and every
/// value a number. A right separation leaves about 0.01% (measured, CoreML and CPU); a broken one
/// is nowhere near.
fn adds_up(parts: &[[Vec<f32>; 2]; 4], input: [&[f32]; 2]) -> bool {
    let (mut residual, mut energy) = (0f64, 0f64);
    for c in 0..2 {
        for i in 0..input[c].len() {
            let sum: f32 = parts.iter().map(|p| p[c][i]).sum();
            if !sum.is_finite() { return false; }
            let x = input[c][i] as f64;
            residual += (sum as f64 - x).powi(2);
            energy += x * x;
        }
    }
    energy < 1e-6 || residual / energy < 0.05
}

/// 32-bit float WAV, which the deck's decoder reads back.
fn write_wav(path: &Path, channels: &[Vec<f32>; 2]) -> std::io::Result<()> {
    let frames = channels[0].len();
    let data = (frames * 8) as u32;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 8).to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for i in 0..frames {
        bytes.extend_from_slice(&channels[0][i].to_le_bytes());
        bytes.extend_from_slice(&channels[1][i].to_le_bytes());
    }
    let partial = path.with_extension("part");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)
}

/// Lower priority than playback and the window: separation fills the gaps they leave.
fn step_aside() { crate::background::lower_this_thread(); }

/// Builds the session while the DJ looks at the console, so the first Separate does not wait
/// the minute or so CoreML takes to load the model. Only when the model is already here.
#[tauri::command]
pub fn stems_warm(app: AppHandle) {
    let Some(file) = crate::models::present(&app, &crate::models::HTDEMUCS) else { return };
    std::thread::spawn(move || {
        step_aside();
        let _ = session(&app, &file);
    });
}

#[tauri::command]
pub fn stems_models() -> Vec<&'static str> {
    vec!["htdemucs"]
}

/// Separates the song on `deck`, then switches the deck to its stems. Done before: at once.
#[tauri::command]
pub fn stems_separate(app: AppHandle, state: State<AudioState>, deck: usize, model: String, track: Option<String>) -> Result<(), String> {
    let song_id = track;
    let _ = model;
    if deck > 1 { return Err("no such deck".into()); }
    let source = state.sources.lock().map_err(|e| e.to_string())?.get(deck).cloned().flatten().ok_or("no song on this deck")?;
    // A song separated before, wherever its file came from this time.
    let out = song_id.as_deref().and_then(|id| crate::library::stems_dir(&app, id)).unwrap_or_else(|| source.with_extension("htdemucs"));
    let engine = state.engine.clone();
    let run = RUNS[deck].fetch_add(1, SeqCst) + 1;
    // Which load of this deck the stems are for: if another song is loaded meanwhile, the work
    // still finishes and is kept for that song, but it is not put on the deck.
    let load = state.loads[deck].load(SeqCst);
    let still_here = { let app = app.clone(); move || app.state::<AudioState>().loads[deck].load(SeqCst) == load };
    std::thread::spawn(move || {
        step_aside();
        let began = std::time::Instant::now();
        let tell = |status: &'static str, progress: f32, message: Option<String>| {
            let _ = app.emit("stems", Event { deck, track: song_id.clone(), model: "htdemucs", status, progress, seconds: Some(began.elapsed().as_secs_f32()), song_seconds: None, message, device: DEVICE.get().copied() });
        };
        let result: Result<Option<f32>, String> = (|| {
            // Stems saved before the check existed may be a GPU's wrong ones: only checked ones are reused.
            let saved = STEM_FILES.iter().all(|name| out.join(format!("{name}.wav")).exists()) && out.join(CHECKED).exists();
            if !saved {
                let model = tauri::async_runtime::block_on(crate::models::ensure(&app, &crate::models::HTDEMUCS, &|share, mb| tell("downloading", share, Some(format!("{mb} MB")))))?;
                // The panel counts the seconds, so a slow first preparation does not look stuck.
                let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let ticking = ready.clone();
                let ticker_app = app.clone();
                let ticker_song = song_id.clone();
                std::thread::spawn(move || {
                    while !ticking.load(SeqCst) {
                        let _ = ticker_app.emit("stems", Event { deck, track: ticker_song.clone(), model: "htdemucs", status: "preparing", progress: 0.0, seconds: Some(began.elapsed().as_secs_f32()), song_seconds: None, message: None, device: DEVICE.get().copied() });
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                });
                let prepared = session(&app, &model);
                ready.store(true, SeqCst);
                let session = prepared?;
                let track = decode::decode(std::fs::read(&source).map_err(|e| e.to_string())?)?;
                let mix = to_model_rate(&track);
                let song_seconds = mix[0].len() as f32 / RATE as f32;
                let keep_going = |progress: f32| {
                    tell("working", progress, None);
                    RUNS[deck].load(SeqCst) == run
                };
                let separated = match separate_song(&app, session, &mix, &keep_going) {
                    // The GPU got it wrong: remember that, and do the song again on the processor.
                    Err(error) if error == WRONG_RESULTS => {
                        if let Ok(models) = folder(&app, "models") { let _ = std::fs::write(models.join(GPU_WRONG), b""); }
                        separate_song(&app, cpu_session(&app, &model)?, &mix, &keep_going)?
                    }
                    other => other?,
                };
                let Some(stems) = separated else { return Ok(None) };
                std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                for (deck_slot, name) in STEM_FILES.iter().enumerate() {
                    write_wav(&out.join(format!("{name}.wav")), &stems[DECK_ORDER[deck_slot]]).map_err(|e| e.to_string())?;
                }
                let _ = std::fs::write(out.join(CHECKED), b"");
                if let Some(id) = &song_id { crate::library::remember_stems(&app, id, &out); }
                if !still_here() { return Ok(None); }
                attach(&engine, deck, &out)?;
                return Ok(Some(song_seconds));
            }
            if let Some(id) = &song_id { crate::library::remember_stems(&app, id, &out); }
            if !still_here() { return Ok(None); }
            attach(&engine, deck, &out)?;
            Ok(Some(0.0))
        })();
        let seconds = Some(began.elapsed().as_secs_f32());
        let event = |status, progress, song_seconds, message| Event { deck, track: song_id.clone(), model: "htdemucs", status, progress, seconds, song_seconds, message, device: DEVICE.get().copied() };
        let _ = match result {
            Ok(None) => Ok(()),
            Ok(Some(song)) if song == 0.0 => app.emit("stems", event("ready", 1.0, None, Some("cached".into()))),
            Ok(Some(song)) => app.emit("stems", event("ready", 1.0, Some(song), None)),
            Err(error) => app.emit("stems", event("failed", 0.0, None, Some(error))),
        };
    });
    Ok(())
}

/// Reads the four stems and hands them to the deck, with the song rebuilt at their rate.
fn attach(engine: &Arc<Mutex<crate::audio::Engine>>, deck: usize, dir: &Path) -> Result<(), String> {
    let mut stems = Vec::new();
    for name in STEM_FILES {
        let bytes = std::fs::read(dir.join(format!("{name}.wav"))).map_err(|e| e.to_string())?;
        stems.push(Arc::new(decode::decode(bytes)?));
    }
    let rate = stems[0].rate;
    let length = stems.iter().map(|s| s.samples.len()).max().unwrap_or(0);
    let mut sum = vec![0f32; length];
    for stem in &stems {
        for (total, value) in sum.iter_mut().zip(&stem.samples) { *total += value; }
    }
    let mix = Arc::new(decode::Pcm::from_track(&decode::Track { samples: sum, rate }));
    let stems: Vec<Arc<decode::Pcm>> = stems.iter().map(|s| Arc::new(decode::Pcm::from_track(s))).collect();
    let stems: [Arc<decode::Pcm>; 4] = stems.try_into().map_err(|_| "four stems expected")?;
    engine.lock().map_err(|e| e.to_string())?.send(Command::Stems(deck, mix, Box::new(stems)))
}

/// Copies the chosen parts of a separated song into `dest`, named after the song, as WAV.
#[tauri::command]
pub async fn stems_export(app: AppHandle, track: String, parts: Vec<String>, dest: String, title: String) -> Result<Vec<String>, String> {
    let dir = crate::library::stems_dir(&app, &track).ok_or("these stems are no longer saved")?;
    let clean: String = title.chars().map(|c| if "/\\:*?\"<>|".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.trim();
    let label = |p: &str| match p { "vocals" => "Vocal", "drums" => "Drums", "bass" => "Bass", _ => "Melody" };
    let mut written = Vec::new();
    for part in parts.iter().filter(|p| STEM_FILES.contains(&p.as_str())) {
        let mut target = std::path::Path::new(&dest).join(format!("{clean} ({}).wav", label(part)));
        let mut n = 2;
        while target.exists() { target = std::path::Path::new(&dest).join(format!("{clean} ({}) {n}.wav", label(part))); n += 1; }
        std::fs::copy(dir.join(format!("{part}.wav")), &target).map_err(|e| e.to_string())?;
        written.push(target.to_string_lossy().into_owned());
    }
    Ok(written)
}

#[cfg(test)]
mod check {
    #[test]
    fn parts_that_add_up_pass_and_garbage_does_not() {
        let input: Vec<f32> = (0..4000).map(|i| (i as f32 * 0.01).sin()).collect();
        let quarter: Vec<f32> = input.iter().map(|v| v / 4.0).collect();
        let good = [0; 4].map(|_| [quarter.clone(), quarter.clone()]);
        assert!(super::adds_up(&good, [&input, &input]));
        let noise: Vec<f32> = (0..4000).map(|i| ((i * 7919) % 200) as f32 / 100.0 - 1.0).collect();
        let bad = [0; 4].map(|_| [noise.clone(), noise.clone()]);
        assert!(!super::adds_up(&bad, [&input, &input]));
        let mut nan = good.clone();
        nan[2][1][10] = f32::NAN;
        assert!(!super::adds_up(&nan, [&input, &input]));
    }
}
