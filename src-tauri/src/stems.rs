//! Stems for the DJ decks: HTDemucs, run on this machine through ONNX Runtime: CoreML on a Mac
//! (GPU and Neural Engine, Apple Silicon; the processor on Intel Macs), DirectML on Windows (any DirectX 12 GPU), and
//! the processor wherever neither is there. The model downloads once, on first use, from
//! Cassett's own storage and is checked against its hash before it is trusted.

use crate::audio::separate::{self, FRAMES, SEGMENT};
use crate::audio::{decode, graph::{DeckOp, DECKS}};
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
    /// Some of it plays already: the rest arrives while the song does.
    live: bool,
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
static RUNS: [AtomicU64; DECKS] = [const { AtomicU64::new(0) }; DECKS];
/// The listener paused this deck's separation: it waits between chunks.
static PAUSED: [std::sync::atomic::AtomicBool; DECKS] = [const { std::sync::atomic::AtomicBool::new(false) }; DECKS];

/// A deck's stems as the engine takes them: their sum, and the four parts.
pub type StemSet = (Arc<decode::Pcm>, Arc<decode::Stems>);

/// Pauses or resumes the separation running on `deck`.
#[tauri::command]
pub fn stems_pause(deck: usize, paused: bool) {
    if let Some(flag) = PAUSED.get(deck) { flag.store(paused, SeqCst); }
}

/// Gives up the separation running on `deck`; nothing of it is kept.
#[tauri::command]
pub fn stems_cancel(deck: usize) {
    if let Some(run) = RUNS.get(deck) { run.fetch_add(1, SeqCst); }
    if let Some(flag) = PAUSED.get(deck) { flag.store(false, SeqCst); }
}

/// Switches a deck between its stems (`on`) and the song as it was loaded, without a jump.
/// `forget`: the stems are gone for good (cleared), so the deck lets go of them too.
#[tauri::command]
pub fn stems_use(state: State<AudioState>, deck: usize, on: bool, forget: Option<bool>) -> Result<(), String> {
    let op = {
        let mut decks = state.decks.lock().map_err(|e| e.to_string())?;
        let song = decks.get_mut(deck).ok_or("no such deck")?;
        if on {
            let (mix, stems) = song.stems.clone().ok_or("this song has no stems loaded")?;
            DeckOp::Exchange((Some(mix), Some(stems)))
        } else {
            let had = song.stems.is_some();
            if forget.unwrap_or(false) { song.stems = None; }
            // Nothing attached: the deck is playing the original already.
            if !had { return Ok(()); }
            DeckOp::Exchange((Some(song.original.clone().ok_or("no song on this deck")?), None))
        }
    };
    state.tell_deck(deck, op)
}

fn folder(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join(name);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Writes the deck's song where separation can read it, named by its content. This is the system's
/// cache folder, which macOS empties when the disk runs low, even while the app runs: the copy is a
/// convenience, and `stems_separate` fetches the song again when it has gone. The stems themselves
/// are kept with the app's data, where nothing but the listener removes them.
pub fn keep_source(app: &AppHandle, bytes: &[u8]) -> Option<PathBuf> {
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
        let name = if cfg!(windows) { "onnxruntime.dll" } else if cfg!(target_os = "linux") { "libonnxruntime.so" } else { "libonnxruntime.dylib" };
        let library = app.path().resource_dir().map_err(|e| e.to_string())?.join(name);
        ort::init_from(&library).map_err(|e| e.to_string())?.with_name("cassett-stems").build().map_err(|e| e.to_string())
    }).as_ref().map_err(Clone::clone)
}

/// One model build at a time: the console's warm-up and a Separate pressed meanwhile used to
/// compile the model twice at once, which on an 8 GB Mac ends in swapping and looks like a hang.
static BUILDING: Mutex<()> = Mutex::new(());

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
    // Linux: no graphics path that every card and driver has, so the processor does it.
    #[cfg(target_os = "linux")]
    DEVICE.set("processor").ok();
    #[cfg(target_os = "windows")]
    let builder = {
        // DirectML wants one stream of work at a time and no memory pattern.
        let directml = ort::ep::DirectML::default().build();
        builder.with_memory_pattern(false).map_err(|e| e.to_string())?
            .with_parallel_execution(false).map_err(|e| e.to_string())?
            .with_execution_providers([directml]).map_err(|e| e.to_string())?
    };
    let mut builder = builder;
    let built = match builder.commit_from_file(model) {
        Ok(built) => {
            #[cfg(target_os = "windows")]
            DEVICE.set("graphics").ok();
            built
        }
        Err(error) => without_fusion_or_on_the_processor(app, model, error.to_string())?,
    };
    Ok(SESSION.get_or_init(|| Mutex::new(built)))
}

/// Windows: some graphics cards and drivers cannot take the model as DirectML first prepares it
/// (it fails while fusing the graph into one operator, with "Unspecified error"). The same model
/// operator by operator often loads there; where that fails too, the processor does the work,
/// slower and always right, so the listener gets stems instead of an error. Elsewhere there is
/// nothing more to try.
fn without_fusion_or_on_the_processor(app: &AppHandle, model: &Path, first: String) -> Result<Session, String> {
    if !cfg!(target_os = "windows") { return Err(first); }
    let builder = || Session::builder(runtime(app)?).map_err(|e| e.to_string())?
        .with_intra_threads(crate::background::worker_threads()).map_err(|e| e.to_string());
    let unfused = (|| {
        builder()?.with_memory_pattern(false).map_err(|e| e.to_string())?
            .with_parallel_execution(false).map_err(|e| e.to_string())?
            .with_config_entry("ep.dml.disable_graph_fusion", "1").map_err(|e| e.to_string())?
            .with_execution_providers([ort::ep::DirectML::default().build()]).map_err(|e| e.to_string())?
            .commit_from_file(model).map_err(|e| e.to_string())
    })();
    if let Ok(session) = unfused {
        DEVICE.set("graphics").ok();
        return Ok(session);
    }
    let session = builder()?.commit_from_file(model).map_err(|e| format!("{first}; on the processor: {e}"))?;
    DEVICE.set("processor").ok();
    Ok(session)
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
/// `next` gives the chunk that is wanted most, of those not done; each is in `live` as soon as it is through.
fn separate_song(app: &AppHandle, session: &Mutex<Session>, mix: &[Vec<f32>; 2], live: &decode::Stems, next: &dyn Fn(&[bool]) -> usize, keep_going: &dyn Fn(usize, f32) -> bool) -> Result<Option<[[Vec<f32>; 2]; 4]>, String> {
    let length = mix[0].len();
    // As the reference does: normalise by the mono mix, put back afterwards.
    let mono: Vec<f32> = (0..length).map(|i| (mix[0][i] + mix[1][i]) / 2.0).collect();
    let mean = mono.iter().sum::<f32>() / length.max(1) as f32;
    let std = (mono.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / (length.max(2) - 1) as f32).sqrt().max(1e-8);
    let song = [0, 1].map(|c| mix[c].iter().map(|v| (v - mean) / std).collect::<Vec<f32>>());

    let (starts, weight) = separate::plan(length);
    let mut out = [0; 4].map(|_| [vec![0f32; length], vec![0f32; length]]);
    let mut total = vec![0f32; length];
    let mut done = vec![false; starts.len()];
    for n in 0..starts.len() {
        if !keep_going(n, n as f32 / starts.len() as f32) { return Ok(None); }
        let which = next(&done);
        let offset = starts[which];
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
        for s in 0..4 {
            for c in 0..2 {
                for i in 0..wanted { out[s][c][offset + i] += parts[s][c][i] * weight[i]; }
            }
        }
        for i in 0..wanted { total[offset + i] += weight[i]; }
        for (slot, &source) in DECK_ORDER.iter().enumerate() {
            for (c, channel) in out[source].iter().enumerate() {
                for i in offset..offset + wanted { live.put(slot, i * 2 + c, channel[i] / total[i].max(1e-8) * std + mean / 4.0); }
            }
        }
        done[which] = true;
        live.arrived(which);
    }
    for source in &mut out {
        for channel in source.iter_mut() {
            for (value, w) in channel.iter_mut().zip(&total) { *value = *value / w.max(1e-8) * std + mean / 4.0; }
        }
    }
    Ok(Some(out))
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
/// `processor`: separate on the processor, even if this song has stems already: for when the
/// graphics processor's stems sound wrong (some GPUs and drivers compute the model badly).
pub fn stems_separate(app: AppHandle, state: State<AudioState>, deck: usize, model: String, track: Option<String>, processor: Option<bool>) -> Result<(), String> {
    let processor = processor.unwrap_or(false);
    let song_id = track;
    let _ = model;
    // Which load of this deck the stems are for: if another song is loaded meanwhile, the work
    // still finishes and is kept for that song, but it is not put on the deck.
    let (source, origin, load) = {
        let decks = state.decks.lock().map_err(|e| e.to_string())?;
        let song = decks.get(deck).ok_or("no such deck")?;
        (song.source.clone().ok_or("no song on this deck")?, song.origin.clone(), song.load)
    };
    // A song separated before, wherever its file came from this time. New stems go with the app's
    // data, under the name of the song's content.
    let fresh = folder(&app, "stems")?.join(source.file_name().unwrap_or_default()).with_extension("htdemucs");
    let out = song_id.as_deref().and_then(|id| crate::library::stems_dir(&app, id)).unwrap_or(fresh);
    let run = RUNS[deck].fetch_add(1, SeqCst) + 1;
    PAUSED[deck].store(false, SeqCst);
    let still_here = { let app = app.clone(); move || app.state::<AudioState>().decks.lock().is_ok_and(|decks| decks[deck].load == load) };
    std::thread::spawn(move || {
        step_aside();
        let began = std::time::Instant::now();
        let tell = |status: &'static str, progress: f32, live: bool, message: Option<String>| {
            let _ = app.emit("stems", Event { deck, track: song_id.clone(), model: "htdemucs", status, progress, seconds: Some(began.elapsed().as_secs_f32()), song_seconds: None, message, live, device: DEVICE.get().copied() });
        };
        let result: Result<Option<f32>, String> = (|| {
            // Saved stems are reused, unless the listener asked to redo them on the processor.
            let saved = STEM_FILES.iter().all(|name| out.join(format!("{name}.wav")).exists());
            if !saved || processor {
                let model = tauri::async_runtime::block_on(crate::models::ensure(&app, &crate::models::HTDEMUCS, &|share, mb| tell("downloading", share, false, Some(format!("{mb} MB")))))?;
                // The panel counts the seconds, so a slow first preparation does not look stuck.
                let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let ticking = ready.clone();
                let ticker_app = app.clone();
                let ticker_song = song_id.clone();
                std::thread::spawn(move || {
                    while !ticking.load(SeqCst) {
                        let _ = ticker_app.emit("stems", Event { deck, track: ticker_song.clone(), model: "htdemucs", status: "preparing", progress: 0.0, seconds: Some(began.elapsed().as_secs_f32()), song_seconds: None, message: None, live: false, device: DEVICE.get().copied() });
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                });
                let prepared = if processor { cpu_session(&app, &model) } else { session(&app, &model) };
                ready.store(true, SeqCst);
                let session = prepared?;
                // The cached copy of the song may have been cleared by the system since it was loaded.
                let bytes = match std::fs::read(&source) {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        let origin = origin.as_deref().ok_or("the song's file is gone: load it again")?;
                        let bytes = tauri::async_runtime::block_on(crate::commands::song_bytes(&app, origin))?;
                        if let Some(dir) = source.parent() { let _ = std::fs::create_dir_all(dir); }
                        let _ = std::fs::write(&source, &bytes);
                        bytes
                    }
                };
                let track = decode::decode(bytes)?;
                let mix = to_model_rate(&track);
                let song_seconds = mix[0].len() as f32 / RATE as f32;
                // The deck reads the parts as they arrive, over the song at their own rate.
                let song = Arc::new(decode::Pcm::from_track(&decode::Track { samples: mix[0].iter().zip(&mix[1]).flat_map(|(l, r)| [*l, *r]).collect(), rate: RATE }));
                let live = Arc::new(decode::Stems::empty(mix[0].len(), RATE, separate::STRIDE));
                if !put_on_deck(&app, deck, load, (song, live.clone()))? { return Ok(None); }
                // From where the needle is, and where it will be when a chunk is through; then on to the end, and round.
                let place = || f64::from_bits(app.state::<AudioState>().positions[deck].load(SeqCst));
                let before = std::cell::Cell::new((place(), std::time::Instant::now()));
                let next = |done: &[bool]| {
                    let (now, (then, since)) = (place(), before.get());
                    let moved = now - then;
                    before.set((now, std::time::Instant::now()));
                    let ahead = if moved > 0.0 && moved < since.elapsed().as_secs_f64() * 2.0 { moved } else { 0.0 };
                    let from = (((now + ahead).max(0.0) * RATE as f64) as usize / separate::STRIDE).min(done.len() - 1);
                    (from..done.len()).chain(0..from).find(|n| !done[*n]).unwrap_or(0)
                };
                let keep_going = |done: usize, progress: f32| {
                    let mut told = false;
                    while PAUSED[deck].load(SeqCst) && RUNS[deck].load(SeqCst) == run {
                        if !told { tell("paused", progress, done > 0, None); told = true; }
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    if RUNS[deck].load(SeqCst) != run { return false; }
                    tell("working", progress, done > 0, None);
                    true
                };
                // Some graphics drivers (Intel on Windows) load the model, then fail partway through
                // a song. The processor then does it again: slower, but stems instead of an error.
                let separated = match separate_song(&app, session, &mix, &live, &next, &keep_going) {
                    Err(gpu) if !processor && cfg!(target_os = "windows") => {
                        let cpu = cpu_session(&app, &model).map_err(|e| format!("{gpu}; on the processor: {e}"))?;
                        separate_song(&app, cpu, &mix, &live, &next, &keep_going).map_err(|e| format!("{gpu}; on the processor: {e}"))?
                    }
                    other => other?,
                };
                let Some(stems) = separated else { return Ok(None) };
                std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                for (deck_slot, name) in STEM_FILES.iter().enumerate() {
                    write_wav(&out.join(format!("{name}.wav")), &stems[DECK_ORDER[deck_slot]]).map_err(|e| e.to_string())?;
                }
                if let Some(id) = &song_id { crate::library::remember_stems(&app, id, &out); }
                // All of it is on the deck already.
                return Ok(still_here().then_some(song_seconds));
            }
            if let Some(id) = &song_id { crate::library::remember_stems(&app, id, &out); }
            if !still_here() { return Ok(None); }
            attach(&app, deck, load, &out)?;
            Ok(Some(0.0))
        })();
        let seconds = Some(began.elapsed().as_secs_f32());
        let event = |status, progress, song_seconds, message| Event { deck, track: song_id.clone(), model: "htdemucs", status, progress, seconds, song_seconds, message, live: false, device: DEVICE.get().copied() };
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
fn attach(app: &AppHandle, deck: usize, load: u64, dir: &Path) -> Result<(), String> {
    let mut tracks = Vec::new();
    for name in STEM_FILES {
        tracks.push(decode::decode(std::fs::read(dir.join(format!("{name}.wav"))).map_err(|e| e.to_string())?)?);
    }
    let tracks: [decode::Track; 4] = tracks.try_into().map_err(|_| "four stems expected")?;
    let mut sum = vec![0f32; tracks.iter().map(|t| t.samples.len()).max().unwrap_or(0)];
    for track in &tracks {
        for (total, value) in sum.iter_mut().zip(&track.samples) { *total += value; }
    }
    let mix = Arc::new(decode::Pcm::from_track(&decode::Track { samples: sum, rate: tracks[0].rate }));
    // Another song came while these were read: they stay on disk for the next time.
    put_on_deck(app, deck, load, (mix, Arc::new(decode::Stems::from_tracks(&tracks)))).map(|_| ())
}

/// The deck plays from these, unless it has another song by now.
fn put_on_deck(app: &AppHandle, deck: usize, load: u64, (mix, stems): StemSet) -> Result<bool, String> {
    let state = app.state::<AudioState>();
    {
        let mut decks = state.decks.lock().map_err(|e| e.to_string())?;
        if decks[deck].load != load { return Ok(false); }
        // Kept for the panel's switch between the stems and the song as it was loaded.
        decks[deck].stems = Some((mix.clone(), stems.clone()));
    }
    state.tell_deck(deck, DeckOp::Exchange((Some(mix), Some(stems))))?;
    Ok(true)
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

