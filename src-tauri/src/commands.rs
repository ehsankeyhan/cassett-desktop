//! The command API `src/rust-engine.ts` calls.

use crate::audio::{self, decode, fx::Fx, mixer::{Command, MixValues}, Engine, OutputDevice, Status};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{ipc::Channel, State};

pub struct AudioState {
    pub engine: Arc<Mutex<Engine>>,
    /// The newest load per deck: an older one still downloading gives up.
    pub loads: [AtomicU64; 2],
    /// The file each deck's song came from, for stem separation.
    pub sources: Mutex<[Option<std::path::PathBuf>; 2]>,
    /// Where each deck's song came from (as the page named it): the copy in `sources` is in the
    /// system's cache folder, which the system may empty at any time, and can be fetched again.
    pub origins: Mutex<[Option<String>; 2]>,
    /// Each deck's song as it was loaded and, once attached, its stems (with their sum): what the
    /// stem panel switches between.
    pub originals: Mutex<[Option<Arc<decode::Pcm>>; 2]>,
    pub stem_sets: Mutex<[Option<crate::stems::StemSet>; 2]>,
    /// The newest page listening for reports: an older one's sender stops.
    pub reports: Arc<AtomicU64>,
    /// Where what the page asks for meets what the controller has already done (`desk.rs`).
    pub desk: Arc<Mutex<crate::desk::Desk>>,
}

impl AudioState {
    pub fn new(engine: Engine) -> Self {
        Self { engine: Arc::new(Mutex::new(engine)), loads: Default::default(), sources: Mutex::default(), origins: Mutex::default(), originals: Mutex::default(), stem_sets: Mutex::default(), reports: Arc::default(), desk: Arc::default() }
    }
}

/// About 30 a second: the page interpolates positions between reports and peaks are held until
/// read, so more only costs IPC (about a millisecond a trip on Windows' WebView2).
const REPORT_EVERY: Duration = Duration::from_millis(33);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Message {
    Attach { deck: usize, seq: u64 },
    Unload { deck: usize },
    Play { deck: usize, seq: u64 },
    Pause { deck: usize, seq: u64 },
    Seek { deck: usize, seconds: f64, seq: u64 },
    /// The parts the rate was made of come along, for a tempo fader moved on the controller.
    Rate { deck: usize, rate: f64, key_lock: bool,
        #[serde(default)] tempo_range: Option<f64>, #[serde(default)] base: Option<f64>, #[serde(default)] nudge: Option<f64>,
        #[serde(default)] correction: Option<f64>, #[serde(default)] scale: Option<f64>, #[serde(default)] lock: Option<bool> },
    /// What a press on the controller needs to know of a deck: a song is ready, the Hot Cue tab
    /// is the one on screen, and where the cue and the hot cues are.
    DeckInfo { deck: usize, ready: bool, pad_mode: String, cue: f64, hot_cues: Vec<Option<f64>>, vinyl: bool, quant: bool,
        #[serde(default)] bpm: Option<f64>, loop_size: f64, #[serde(default)] loop_in: Option<f64> },
    /// The beat grid, in milliseconds, for loops that start on the beat.
    Grid { deck: usize, beats: Vec<f64> },
    StopTime { deck: usize, seconds: f64 },
    Reverse { deck: usize, on: bool },
    Pitch { deck: usize, semitones: f64 },
    Loop { deck: usize, start: Option<f64>, end: Option<f64>, #[serde(default)] beats: Option<f64> },
    ScrubStart { deck: usize, seconds: f64 },
    ScrubMove { deck: usize, seconds: f64 },
    ScrubEnd { deck: usize, seq: u64 },
    StemGains { deck: usize, gains: [f32; 4] },
    Mix { deck: usize, trim: f32, high_db: f32, mid_db: f32, low_db: f32, lowpass: f32, highpass: f32, channel: f32,
        /// AutoMix is holding the bass: the knob does not reach the sound.
        #[serde(default)] bass_held: bool },
    /// The crossfader's curve (smooth, linear, cut), for a fader moved on the controller.
    FaderCurve { curve: String },
    CueSend { deck: usize, gain: f32 },
    Output { deck: usize, gain: f32 },
    SetFx { deck: usize, name: Option<String> },
    FxParams { deck: usize, power: f32, x: f32, beat: f32 },
    FxHit { deck: usize, seconds: f32 },
    Volume { value: f32 },
    Limiter { on: bool },
    HeadsetVolume { value: f32 },
    HeadsetMix { cue: f32, master: f32 },
}

#[tauri::command]
pub fn audio_send(state: State<AudioState>, message: Message) -> Result<(), String> {
    audio_send_many(state, vec![message], None, None)
}

/// Every message the page produced in one turn (a fader sweep, a controller burst), in order:
/// one trip instead of one each.
///
/// `seen`, one per message: the number of the last controller message the page had handled when
/// it asked. Without it the page is taken to be up to date. `during`, one per message: the
/// controller message the page was in the middle of handling, or 0.
#[tauri::command]
pub fn audio_send_many(state: State<AudioState>, messages: Vec<Message>, seen: Option<Vec<u64>>, during: Option<Vec<u64>>) -> Result<(), String> {
    for message in &messages {
        if let Message::Unload { deck } = message { forget_song(&state, *deck); }
    }
    // The desk first, then the engine: the MIDI thread takes them in the same order.
    let mut desk = state.desk.lock().map_err(|e| e.to_string())?;
    let mut engine = state.engine.lock().map_err(|e| e.to_string())?;
    let mut first_error = None;
    for (index, message) in messages.into_iter().enumerate() {
        let seen = seen.as_ref().and_then(|seen| seen.get(index)).copied().unwrap_or(u64::MAX);
        let during = during.as_ref().and_then(|during| during.get(index)).copied().unwrap_or(0);
        for message in desk.page(message, seen, during) {
            if let Err(error) = send_one(&mut engine, message) { first_error.get_or_insert(error); }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Lets go of what a deck's stem switch was holding.
fn forget_song(state: &AudioState, deck: usize) {
    if let Ok(mut originals) = state.originals.lock() { if let Some(slot) = originals.get_mut(deck) { *slot = None; } }
    if let Ok(mut sets) = state.stem_sets.lock() { if let Some(slot) = sets.get_mut(deck) { *slot = None; } }
}

fn send_one(engine: &mut Engine, message: Message) -> Result<(), String> {
    let command = match message {
        Message::Attach { deck, seq } => {
            let track = engine.pending.get_mut(deck).and_then(Option::take).ok_or("nothing loaded")?;
            Command::Attach(deck, track, seq)
        }
        Message::Unload { deck } => Command::Unload(deck),
        Message::Play { deck, seq } => Command::Play(deck, seq),
        Message::Pause { deck, seq } => Command::Pause(deck, seq),
        Message::Seek { deck, seconds, seq } => Command::Seek(deck, seconds, seq),
        Message::Rate { deck, rate, key_lock, .. } => Command::Rate(deck, rate, key_lock),
        Message::StopTime { deck, seconds } => Command::StopTime(deck, seconds),
        Message::Reverse { deck, on } => Command::Reverse(deck, on),
        Message::Pitch { deck, semitones } => Command::Pitch(deck, semitones),
        Message::Loop { deck, start, end, .. } => Command::Loop(deck, start.zip(end)),
        Message::ScrubStart { deck, seconds } => Command::ScrubStart(deck, seconds),
        Message::ScrubMove { deck, seconds } => Command::ScrubMove(deck, seconds),
        Message::ScrubEnd { deck, seq } => Command::ScrubEnd(deck, seq),
        Message::FaderCurve { .. } | Message::DeckInfo { .. } | Message::Grid { .. } => return Ok(()),
        Message::Mix { deck, trim, high_db, mid_db, low_db, lowpass, highpass, channel, .. } =>
            Command::Mix(deck, MixValues { trim, high_db, mid_db, low_db, lowpass, highpass, channel }),
        Message::StemGains { deck, gains } => Command::StemGains(deck, gains),
        Message::CueSend { deck, gain } => Command::CueSend(deck, gain),
        Message::Output { deck, gain } => Command::Output(deck, gain),
        // Built here: an effect allocates, which the audio thread must not.
        Message::SetFx { deck, name } => Command::SetFx(deck, name.and_then(|n| Fx::new(&n, engine.rate())).map(Box::new)),
        Message::FxParams { deck, power, x, beat } => Command::FxParams(deck, power, x, beat),
        Message::FxHit { deck, seconds } => Command::FxHit(deck, seconds),
        Message::Volume { value } => Command::Volume(value),
        Message::Limiter { on } => Command::Limiter(on),
        Message::HeadsetVolume { value } => Command::HeadsetVolume(value),
        Message::HeadsetMix { cue, master } => Command::HeadsetMix(cue, master),
    };
    let deck_ok = !matches!(&command, Command::Attach(d, ..) | Command::Unload(d) | Command::Play(d, _) | Command::Pause(d, _)
        | Command::Seek(d, ..) | Command::SeekBy(d, ..) | Command::Rate(d, ..) | Command::StopTime(d, _) | Command::Reverse(d, _) | Command::Pitch(d, _)
        | Command::Loop(d, _) | Command::ScrubStart(d, _) | Command::ScrubMove(d, _) | Command::ScrubEnd(d, _) | Command::Mix(d, _) | Command::StemGains(d, _)
        | Command::CueSend(d, _) | Command::Output(d, _) | Command::SetFx(d, _) | Command::FxParams(d, ..) | Command::FxHit(d, _) if *d > 1);
    if !deck_ok { return Err("no such deck".into()); }
    engine.send(command)
}

#[tauri::command]
pub async fn sampler_load(state: State<'_, AudioState>, id: u32, rate: u32, samples: Vec<f32>) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.send(Command::SampleLoad(id, Arc::new(decode::Track { samples, rate })))
}
/// The beat a sampler hit is meant for: when this deck reaches this place in its song.
#[derive(Deserialize)]
pub struct SampleCue { deck: usize, seconds: f64 }

#[tauri::command]
pub fn sampler_play(state: State<AudioState>, id: u32, delay: f32, period: Option<f32>, deck: Option<usize>, cue: Option<SampleCue>) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.send(Command::SamplePlay(id, delay, period, deck.filter(|d| *d < 2), cue.filter(|c| c.deck < 2).map(|c| (c.deck, c.seconds))))
}
#[tauri::command]
pub fn sampler_gain(state: State<AudioState>, id: u32, value: f32) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.send(Command::SampleGain(id, value.clamp(0.0, 1.0)))
}
#[tauri::command]
pub fn sampler_stop(state: State<AudioState>, id: u32) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.send(Command::SampleStop(id))
}
#[tauri::command]
pub fn sampler_volume(state: State<AudioState>, value: f32) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.send(Command::SampleVolume(value))
}

#[tauri::command]
pub async fn audio_list_outputs() -> Result<Vec<OutputDevice>, String> {
    audio::list_outputs()
}

/// Empty means the system default, for each of the two.
#[tauri::command]
pub async fn audio_set_devices(state: State<'_, AudioState>, master: String, headset: String) -> Result<(), String> {
    let as_option = |id: &str| (!id.is_empty()).then(|| id.to_owned());
    state.engine.lock().map_err(|e| e.to_string())?.set_devices(as_option(&master).as_deref(), &as_option(&headset))
}

#[derive(Serialize, Clone, PartialEq)]
pub struct DeckReport {
    position: f64,
    seq: u64,
    ended_seq: u64,
    peak: f32,
    pre_peak: f32,
}

#[derive(Serialize, Clone, PartialEq)]
pub struct Report {
    decks: [DeckReport; 2],
    master_peak: f32,
}

/// Positions and meters, sent until the console goes (`release`) or another one listens. Sending
/// never fails once a page has been replaced, so the sender cannot wait for that to stop: each
/// visit to the console used to leave one more of these running for good.
#[tauri::command]
pub fn audio_subscribe(state: State<AudioState>, on_report: Channel<Report>) -> Result<(), String> {
    let meters = state.engine.lock().map_err(|e| e.to_string())?.meters();
    let newest = state.reports.clone();
    let mine = newest.fetch_add(1, SeqCst) + 1;
    std::thread::spawn(move || {
        let take = |slot: &std::sync::atomic::AtomicU32| f32::from_bits(slot.swap(0, Relaxed));
        let mut last: Option<Report> = None;
        loop {
            std::thread::sleep(REPORT_EVERY);
            if newest.load(SeqCst) != mine { break; }
            let deck = |d: usize| {
                let m = &meters.decks[d];
                DeckReport { position: f64::from_bits(m.position.load(Relaxed)), seq: m.seq.load(Relaxed), ended_seq: m.ended_seq.load(Relaxed), peak: take(&m.peak), pre_peak: take(&m.pre_peak) }
            };
            let report = Report { decks: [deck(0), deck(1)], master_peak: take(&meters.master_peak) };
            // A still console (nothing playing, meters at rest) says so once, then stays quiet.
            if last.as_ref() == Some(&report) { continue; }
            if on_report.send(report.clone()).is_err() { break; }
            last = Some(report);
        }
    });
    Ok(())
}

/// The console has gone (it was closed, or the window loaded another page): reports stop, loads
/// in progress give up, the outputs close and the decks free their songs.
pub fn release(state: &AudioState) {
    state.reports.fetch_add(1, SeqCst);
    // The next console counts controller messages from nothing: so does the desk.
    if let Ok(mut desk) = state.desk.lock() { *desk = Default::default(); }
    for load in &state.loads { load.fetch_add(1, SeqCst); }
    for deck in 0..2 { forget_song(state, deck); }
    if let Ok(mut engine) = state.engine.lock() { engine.release(); }
}

#[tauri::command]
pub async fn audio_release(state: State<'_, AudioState>) -> Result<(), String> {
    release(&state);
    Ok(())
}

#[derive(Serialize)]
pub struct Loaded {
    duration: f64,
    peaks: decode::Peaks,
}

/// `source` is an `/api/...` path on the live catalog or a local file. Decodes and holds the track
/// until the deck takes it with `attach`. `None` means a newer load replaced this one.
#[tauri::command]
pub async fn deck_load(app: tauri::AppHandle, state: State<'_, AudioState>, deck: usize, source: String, on_progress: Channel<f32>) -> Result<Option<Loaded>, String> {
    if deck > 1 { return Err("no such deck".into()); }
    let token = state.loads[deck].fetch_add(1, SeqCst) + 1;
    let current = |state: &AudioState| state.loads[deck].load(SeqCst) == token;
    let origin = source.clone();
    let local = crate::downloads::local_file(&app, &source);
    let bytes = if let Some(file) = local {
        std::fs::read(file).map_err(|e| e.to_string())?
    } else if source.starts_with("/api/") {
        let mut response = crate::api_proxy::start_download(&source).await?;
        let total = response.content_length().unwrap_or(0) as usize;
        let mut bytes = Vec::with_capacity(total);
        let mut shown = 0.0;
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            if !current(&state) { return Ok(None); }
            bytes.extend_from_slice(&chunk);
            let progress = bytes.len() as f32 / total.max(1) as f32;
            if total > 0 && progress - shown > 0.04 {
                shown = progress;
                let _ = on_progress.send(progress);
            }
        }
        bytes
    } else if let Some(id) = source.strip_prefix("local-track:") {
        let path = crate::library::local_path(&app, id).ok_or("this song is no longer in your folders")?;
        tauri::async_runtime::spawn_blocking(move || std::fs::read(path)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?
    } else {
        let source = source.strip_prefix("file://").map(str::to_owned).unwrap_or(source);
        tauri::async_runtime::spawn_blocking(move || std::fs::read(source)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?
    };
    // Kept for the stem worker, which reads a file.
    let kept = crate::stems::keep_source(&app, deck, &bytes);
    if let Ok(mut sources) = state.sources.lock() { sources[deck] = kept; }
    if let Ok(mut origins) = state.origins.lock() { origins[deck] = Some(origin); }
    let (track, peaks) = tauri::async_runtime::spawn_blocking(move || {
        decode::decode(bytes).map(|track| {
            let peaks = decode::compute_peaks(&track);
            ((track.seconds(), decode::Pcm::from_track(&track)), peaks)
        })
    }).await.map_err(|e| e.to_string())??;
    let (duration, track) = track;
    if !current(&state) { return Ok(None); }
    let track = Arc::new(track);
    forget_song(&state, deck);
    if let Ok(mut originals) = state.originals.lock() { originals[deck] = Some(track.clone()); }
    state.engine.lock().map_err(|e| e.to_string())?.pending[deck] = Some(track);
    Ok(Some(Loaded { duration, peaks }))
}

/// A song's file again, from where a deck load got it: a download, the catalog, or a file here.
pub async fn song_bytes(app: &tauri::AppHandle, source: &str) -> Result<Vec<u8>, String> {
    if let Some(file) = crate::downloads::local_file(app, source) { return std::fs::read(file).map_err(|e| e.to_string()); }
    if source.starts_with("/api/") {
        let response = crate::api_proxy::start_download(source).await?;
        return response.bytes().await.map(|bytes| bytes.to_vec()).map_err(|e| e.to_string());
    }
    let path = match source.strip_prefix("local-track:") {
        Some(id) => crate::library::local_path(app, id).ok_or("this song is no longer in your folders")?,
        None => source.strip_prefix("file://").unwrap_or(source).into(),
    };
    std::fs::read(path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn deck_cancel_load(state: State<AudioState>, deck: usize) {
    if let Some(load) = state.loads.get(deck) { load.fetch_add(1, SeqCst); }
}

#[tauri::command]
pub fn audio_status(state: State<AudioState>) -> Result<Status, String> {
    Ok(state.engine.lock().map_err(|e| e.to_string())?.status())
}
