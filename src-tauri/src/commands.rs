//! What `src/rust-audio.ts` calls: the page's audio graph, the songs and sounds it plays, and the
//! devices.

use crate::audio::{self, decode, dsp::{Convolver, Impulse, Kind}, graph::{Batch, DeckOp, Event, Id, Mic, Node, Op, Sound, Wave, Wiring, DECKS, DESTINATION, RATE}, tones, voice::Told, Device, Engine, Status};
use crate::desk::{Console, Desk, Strip};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tauri::{ipc::{Channel, InvokeBody, Request, Response}, State};

/// The song on a deck, for its stems.
#[derive(Default)]
pub struct DeckSong {
    /// Counts the songs this deck has had: work begun for an earlier one is not put on it.
    pub load: u64,
    /// Its file, for stem separation. That copy is in the system's cache folder, which the system
    /// may empty at any time, so where it came from (as the page named it) is kept too.
    pub source: Option<std::path::PathBuf>,
    pub origin: Option<String>,
    /// The song as it was loaded and, once attached, its stems with their sum: what the stem panel
    /// switches between.
    pub original: Option<Arc<decode::Pcm>>,
    pub stems: Option<crate::stems::StemSet>,
}

/// A song the page has asked for: its file, and what was decoded from it until a deck takes that.
struct Song {
    bytes: Arc<Vec<u8>>,
    file: Option<std::path::PathBuf>,
    origin: String,
    pcm: Option<Arc<decode::Pcm>>,
    /// What a deck took: another deck that wants the same song shares it.
    taken: Weak<decode::Pcm>,
}

/// The page's graph on this side: what is wired to what, and what its nodes play.
#[derive(Default)]
pub struct Board {
    wiring: Wiring,
    sounds: HashMap<u32, Arc<Sound>>,
    rooms: HashMap<u32, Arc<Impulse>>,
    meters: Vec<(Id, Arc<AtomicU32>)>,
    /// The deck nodes in the order they were made: A, B, then C and D.
    decks: Vec<Id>,
    microphones: HashMap<u32, Mic>,
}

pub struct AudioState {
    pub engine: Arc<Mutex<Engine>>,
    board: Arc<Mutex<Board>>,
    pub decks: Mutex<[DeckSong; DECKS]>,
    songs: Mutex<HashMap<u32, Song>>,
    /// Song loads the page no longer wants.
    cancelled: Mutex<HashSet<u32>>,
    /// The newest page listening for reports: an older one's sender stops.
    reports: Arc<AtomicU64>,
    /// Where what the page asks for meets what the controller has already done (`desk.rs`).
    pub desk: Arc<Mutex<Desk>>,
    /// Where each deck is, for the controller's thread: seconds, as bits.
    pub positions: Arc<[AtomicU64; DECKS]>,
}

impl AudioState {
    pub fn new(engine: Engine) -> Self {
        let mut board = Board::default();
        if let Some(out) = Node::new("out", 0.0) { board.wiring.put(DESTINATION, &out); }
        Self {
            engine: Arc::new(Mutex::new(engine)), board: Arc::new(Mutex::new(board)), decks: Mutex::default(), songs: Mutex::default(),
            cancelled: Mutex::default(), reports: Arc::default(), desk: Arc::default(), positions: Arc::default(),
        }
    }

    /// Something for a deck from outside the page's own stream: its stems.
    pub fn tell_deck(&self, deck: usize, op: DeckOp) -> Result<(), String> {
        let id = *self.board.lock().map_err(|e| e.to_string())?.decks.get(deck).ok_or("no such deck")?;
        self.engine.lock().map_err(|e| e.to_string())?.send(Batch { ops: vec![Op::Deck(id, op)], plan: None })
    }
}

/// One call the page made on its graph. `id` is a node, `p` one of its parameters in the order the
/// graph has them, `at` a moment on the audio clock.
#[derive(Deserialize, Debug)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Message {
    Node { id: Id, kind: String, #[serde(default)] size: f32 },
    Free { id: Id },
    Connect { id: Id, #[serde(default)] side: u8, to: Id, #[serde(default)] input: u8 },
    Drive { id: Id, #[serde(default)] side: u8, to: Id, p: u8 },
    Disconnect { id: Id, #[serde(default)] to: Option<Id>, #[serde(default)] p: Option<u8> },
    Set { id: Id, p: u8, v: f32 },
    SetAt { id: Id, p: u8, v: f32, at: f64 },
    Linear { id: Id, p: u8, v: f32, at: f64 },
    Exponential { id: Id, p: u8, v: f32, at: f64 },
    Toward { id: Id, p: u8, v: f32, at: f64, tau: f32 },
    Cancel { id: Id, p: u8, at: f64 },
    Type { id: Id, kind: String },
    Mono { id: Id, on: bool },
    Looped { id: Id, on: bool },
    Sound { id: Id, sound: Option<u32> },
    Room { id: Id, sound: Option<u32> },
    Curve { id: Id, curve: Option<Vec<f32>> },
    Start { id: Id, at: f64, #[serde(default)] offset: f64, #[serde(default)] length: Option<f64> },
    Stop { id: Id, at: f64 },
    Microphone { id: Id, stream: u32 },
    Headset { id: Option<Id> },

    Song { id: Id, song: u32, seq: u64 },
    Unload { id: Id },
    /// `since`: when the page asked, on the audio clock, for a deck that has to stay in step.
    Play { id: Id, seq: u64, #[serde(default)] when: f64, #[serde(default)] since: Option<f64> },
    Pause { id: Id, seq: u64 },
    Seek { id: Id, seconds: f64, seq: u64, #[serde(default)] since: Option<f64> },
    /// The parts the rate was made of come along, for a tempo fader moved on the controller.
    Rate { id: Id, rate: f64, key_lock: bool,
        #[serde(default)] base: Option<f64>, #[serde(default)] nudge: Option<f64>, #[serde(default)] correction: Option<f64>,
        #[serde(default)] scale: Option<f64>, #[serde(default)] lock: Option<bool> },
    StopTime { id: Id, seconds: f64, #[serde(default)] start: f64 },
    Reverse { id: Id, on: bool },
    Pitch { id: Id, semitones: f64, #[serde(default)] glide: Option<f64> },
    Loop { id: Id, start: Option<f64>, end: Option<f64> },
    Ahead { id: Id, at: Option<f64>, #[serde(default)] to: f64, #[serde(default)] stop: bool, #[serde(default)] start: Option<f64>, #[serde(default)] end: Option<f64> },
    ScrubStart { id: Id, seconds: f64 },
    ScrubMove { id: Id, seconds: f64 },
    ScrubEnd { id: Id, seq: u64 },
    /// `echo`: how many seconds of song a beat is, for the stems this takes out to ring on.
    StemGains { deck: usize, gains: [f32; 4], #[serde(default)] echo: Option<f64> },

    /// What the controller's own path needs to know (`desk.rs`).
    Strip(Strip),
    Console(Console),
    Grid { deck: usize, beats: Vec<f64> },
}

/// Every call the page made in one turn, in order: they take effect together, between one block of
/// sound and the next.
///
/// `seen`, one per message: the number of the last controller message the page had handled when
/// it asked. Without it the page is taken to be up to date. `during`, one per message: the
/// controller message the page was in the middle of handling, or 0.
#[tauri::command]
pub async fn audio_send(state: State<'_, AudioState>, messages: Vec<Message>, seen: Option<Vec<u64>>, during: Option<Vec<u64>>) -> Result<(), String> {
    // The desk first, then the rest: the controller's thread takes them in the same order.
    let mut desk = state.desk.lock().map_err(|e| e.to_string())?;
    let mut board = state.board.lock().map_err(|e| e.to_string())?;
    let (mut ops, mut first_error) = (Vec::with_capacity(messages.len()), None);
    for (index, message) in messages.into_iter().enumerate() {
        let of = |list: &Option<Vec<u64>>, or| list.as_ref().and_then(|list| list.get(index)).copied().unwrap_or(or);
        for message in desk.page(message, of(&seen, u64::MAX), of(&during, 0)) {
            if let Err(error) = board.take(&state, message, &mut ops) { first_error.get_or_insert(error); }
        }
    }
    let plan = board.wiring.plan();
    if !ops.is_empty() || plan.is_some() { state.engine.lock().map_err(|e| e.to_string())?.send(Batch { ops, plan })?; }
    first_error.map_or(Ok(()), Err)
}

impl Board {
    fn make(&mut self, id: Id, node: Node, ops: &mut Vec<Op>) {
        self.meters.retain(|(meter, _)| *meter != id);
        if let Some(peak) = node.meter() { self.meters.push((id, peak)); }
        self.wiring.put(id, &node);
        ops.push(Op::Put(id, Some(Box::new(node))));
    }

    fn take(&mut self, state: &AudioState, message: Message, ops: &mut Vec<Op>) -> Result<(), String> {
        let range = |start: Option<f64>, end: Option<f64>| start.zip(end);
        if let Message::Play { id, since: Some(since), .. } | Message::Seek { id, since: Some(since), .. } = message { ops.push(Op::Deck(id, DeckOp::Asked(since))); }
        ops.push(match message {
            Message::Node { id, kind, size } => {
                if kind == "deck" { self.decks.push(id); }
                self.make(id, Node::new(&kind, size).ok_or_else(|| format!("no node called {kind}"))?, ops);
                return Ok(());
            }
            Message::Microphone { id, stream } => {
                let mic = self.microphones.remove(&stream).ok_or("no such microphone")?;
                self.make(id, Node::mic(mic), ops);
                return Ok(());
            }
            Message::Free { id } => {
                self.wiring.cut(id);
                self.meters.retain(|(meter, _)| *meter != id);
                Op::Put(id, None)
            }
            Message::Connect { id, side, to, input } => { self.wiring.connect(id, side, to, input); return Ok(()); }
            Message::Drive { id, side, to, p } => { self.wiring.connect_param(id, side, to, p); return Ok(()); }
            Message::Disconnect { id, to, p } => { self.wiring.disconnect(id, to, p); return Ok(()); }
            Message::Set { id, p, v } => Op::Set(id, p, v),
            Message::SetAt { id, p, v, at } => Op::SetAt(id, p, v, at),
            Message::Linear { id, p, v, at } => Op::Linear(id, p, v, at),
            Message::Exponential { id, p, v, at } => Op::Exponential(id, p, v, at),
            Message::Toward { id, p, v, at, tau } => Op::Toward(id, p, v, at, tau),
            Message::Cancel { id, p, at } => Op::Cancel(id, p, at),
            Message::Type { id, kind } => match kind.as_str() {
                "sine" => Op::Wave(id, Wave::Sine), "square" => Op::Wave(id, Wave::Square), "sawtooth" => Op::Wave(id, Wave::Sawtooth),
                kind => Op::Filter(id, Kind::parse(kind).ok_or_else(|| format!("no filter called {kind}"))?),
            },
            Message::Mono { id, on } => Op::Mono(id, on),
            Message::Looped { id, on } => Op::Looped(id, on),
            Message::Sound { id, sound } => Op::Sound(id, sound.and_then(|sound| self.sounds.get(&sound).cloned())),
            // Its spectrum is worked out once for each sound: made here, not on the audio thread.
            Message::Room { id, sound } => Op::Room(id, sound.and_then(|sound| {
                let from = self.sounds.get(&sound)?;
                let room = self.rooms.entry(sound).or_insert_with(|| Arc::new(Impulse::new(&from.channels, from.rate)));
                Some(Box::new(Convolver::new(room.clone())))
            })),
            Message::Curve { id, curve } => Op::Curve(id, curve),
            Message::Start { id, at, offset, length } => Op::Start(id, at, offset, length.unwrap_or(f64::INFINITY)),
            Message::Stop { id, at } => Op::Stop(id, at),
            Message::Headset { id } => Op::Headset(id),

            Message::Song { id, song, seq } => {
                let mut songs = state.songs.lock().map_err(|e| e.to_string())?;
                let song = songs.get_mut(&song).ok_or("no such song")?;
                let pcm = song.pcm.take().or_else(|| song.taken.upgrade()).ok_or("this song is not decoded")?;
                song.taken = Arc::downgrade(&pcm);
                self.on_deck(state, id, |deck| {
                    deck.load += 1;
                    (deck.source, deck.origin, deck.original, deck.stems) = (song.file.clone(), Some(song.origin.clone()), Some(pcm.clone()), None);
                });
                Op::Deck(id, DeckOp::Attach((Some(pcm), None), seq))
            }
            Message::Unload { id } => {
                self.on_deck(state, id, |deck| *deck = DeckSong { load: deck.load + 1, ..Default::default() });
                Op::Deck(id, DeckOp::Unload((None, None)))
            }
            Message::Play { id, seq, when, .. } => Op::Deck(id, DeckOp::Play(seq, when)),
            Message::Pause { id, seq } => Op::Deck(id, DeckOp::Pause(seq)),
            Message::Seek { id, seconds, seq, .. } => Op::Deck(id, DeckOp::Seek(seconds, seq)),
            Message::Rate { id, rate, key_lock, .. } => Op::Deck(id, DeckOp::Rate(rate, key_lock)),
            Message::StopTime { id, seconds, start } => Op::Deck(id, DeckOp::Motor(seconds, start)),
            Message::Reverse { id, on } => Op::Deck(id, DeckOp::Reverse(on)),
            Message::Pitch { id, semitones, glide } => Op::Deck(id, DeckOp::Pitch(semitones, glide.unwrap_or(0.0))),
            Message::Loop { id, start, end } => Op::Deck(id, DeckOp::Loop(range(start, end))),
            Message::Ahead { id, at, to, stop, start, end } => Op::Deck(id, DeckOp::Ahead(at.map(|at| (at, to, stop, range(start, end))))),
            Message::ScrubStart { id, seconds } => Op::Deck(id, DeckOp::ScrubStart(seconds)),
            Message::ScrubMove { id, seconds } => Op::Deck(id, DeckOp::ScrubMove(seconds)),
            Message::ScrubEnd { id, seq } => Op::Deck(id, DeckOp::ScrubEnd(seq)),
            Message::StemGains { deck, gains, echo } => Op::Deck(*self.decks.get(deck).ok_or("no such deck")?, DeckOp::Stems(gains, echo)),
            Message::Strip(_) | Message::Console(_) | Message::Grid { .. } => return Ok(()),
        });
        Ok(())
    }

    fn on_deck(&self, state: &AudioState, id: Id, change: impl FnOnce(&mut DeckSong)) {
        let Some(deck) = self.decks.iter().position(|deck| *deck == id) else { return };
        if let Ok(mut decks) = state.decks.lock() { if let Some(slot) = decks.get_mut(deck) { change(slot); } }
    }
}

// ---- Sounds

/// Numbers and blobs in one answer: the length of the JSON, the JSON, then the bytes it describes.
fn pack(head: serde_json::Value, parts: &[&[u8]]) -> Response {
    let mut head = head.to_string().into_bytes();
    // What follows starts on a multiple of four, so the page can look at it as floats.
    while head.len() % 4 != 0 { head.push(b' '); }
    let mut out = Vec::with_capacity(4 + head.len() + parts.iter().map(|p| p.len()).sum::<usize>());
    out.extend((head.len() as u32).to_le_bytes());
    out.extend(head);
    for part in parts { out.extend_from_slice(part); }
    Response::new(out)
}
fn floats(values: &[f32]) -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() }

fn body(request: &Request) -> Result<Vec<u8>, String> {
    match request.body() { InvokeBody::Raw(bytes) => Ok(bytes.clone()), InvokeBody::Json(_) => Err("bytes expected".into()) }
}
fn header(request: &Request, name: &str) -> Result<u32, String> {
    request.headers().get(name).and_then(|v| v.to_str().ok()?.parse().ok()).ok_or_else(|| format!("no {name}"))
}

/// A sound file, decoded to the graph's own rate and kept as `sound`; the page gets a copy to draw
/// and to cut from.
#[tauri::command]
pub async fn sound_decode(state: State<'_, AudioState>, request: Request<'_>) -> Result<Response, String> {
    let (id, bytes) = (header(&request, "sound")?, body(&request)?);
    let channels = tauri::async_runtime::spawn_blocking(move || {
        let track = decode::decode(bytes)?;
        let one = track.samples.chunks_exact(2).all(|frame| frame[0] == frame[1]);
        let channels = (0..if one { 1 } else { 2 }).map(|c| track.samples.iter().skip(c).step_by(2).copied().collect()).collect();
        Ok::<Vec<Vec<f32>>, String>(audio::dsp::resample(channels, track.rate, RATE))
    }).await.map_err(|e| e.to_string())??;
    let head = serde_json::json!({ "channels": channels.len(), "frames": channels[0].len(), "rate": RATE });
    let blobs: Vec<Vec<u8>> = channels.iter().map(|c| floats(c)).collect();
    state.board.lock().map_err(|e| e.to_string())?.sounds.insert(id, Arc::new(Sound { channels, rate: RATE }));
    Ok(pack(head, &blobs.iter().map(Vec::as_slice).collect::<Vec<_>>()))
}

/// A sound the page made itself: its channels one after the other, as floats.
#[tauri::command]
pub async fn sound_make(state: State<'_, AudioState>, request: Request<'_>) -> Result<(), String> {
    let (id, rate, count, bytes) = (header(&request, "sound")?, header(&request, "rate")?, header(&request, "channels")?.max(1) as usize, body(&request)?);
    let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    let channels = samples.chunks_exact((samples.len() / count).max(1)).map(<[f32]>::to_vec).collect::<Vec<_>>();
    if channels.is_empty() { return Err("an empty sound".into()); }
    state.board.lock().map_err(|e| e.to_string())?.sounds.insert(id, Arc::new(Sound { channels, rate }));
    Ok(())
}

/// Sounds and songs the page has let go of. What is playing keeps its own hold.
#[tauri::command]
pub async fn sound_forget(state: State<'_, AudioState>, sounds: Vec<u32>, songs: Vec<u32>) -> Result<(), String> {
    let mut board = state.board.lock().map_err(|e| e.to_string())?;
    for id in sounds { board.sounds.remove(&id); board.rooms.remove(&id); }
    let mut kept = state.songs.lock().map_err(|e| e.to_string())?;
    for id in songs { kept.remove(&id); }
    Ok(())
}

// ---- Songs

/// Fetches the file of a song: an `/api/...` path on the live catalog, a download, or a file here.
/// Its size, or `None` when it is not there (yet) or no longer wanted.
#[tauri::command]
pub async fn song_fetch(app: tauri::AppHandle, state: State<'_, AudioState>, song: u32, source: String, on_progress: Channel<f32>) -> Result<Option<usize>, String> {
    let gone = || state.cancelled.lock().is_ok_and(|mut list| list.remove(&song));
    let bytes = if crate::downloads::local_file(&app, &source).is_none() && source.starts_with("/api/") {
        let mut response = match crate::api_proxy::start_download(&source).await {
            Err(error) if error.contains("404") => return Ok(None),
            answer => answer?,
        };
        let total = response.content_length().unwrap_or(0) as usize;
        let (mut bytes, mut shown) = (Vec::with_capacity(total), 0.0);
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            if gone() { return Ok(None); }
            bytes.extend_from_slice(&chunk);
            let progress = bytes.len() as f32 / total.max(1) as f32;
            if total > 0 && progress - shown > 0.04 {
                shown = progress;
                let _ = on_progress.send(progress);
            }
        }
        bytes
    } else { song_bytes(&app, &source).await? };
    if gone() || bytes.is_empty() { return Ok(None); }
    // Kept for the stem worker, which reads a file.
    let file = crate::stems::keep_source(&app, &bytes);
    let size = bytes.len();
    state.songs.lock().map_err(|e| e.to_string())?.insert(song, Song { bytes: Arc::new(bytes), file, origin: source, pcm: None, taken: Weak::new() });
    Ok(Some(size))
}

#[tauri::command]
pub async fn song_cancel(state: State<'_, AudioState>, song: u32) -> Result<(), String> {
    state.cancelled.lock().map_err(|e| e.to_string())?.insert(song);
    Ok(())
}

/// Decodes a fetched song and holds it until a deck takes it. Its length, its waveform and its
/// tones come back together, all worked out here, side by side. `again`: the page has those, and
/// only the song itself is wanted for a deck once more.
#[tauri::command]
pub async fn song_decode(state: State<'_, AudioState>, song: u32, again: bool) -> Result<Response, String> {
    let bytes = {
        let mut songs = state.songs.lock().map_err(|e| e.to_string())?;
        let song = songs.get_mut(&song).ok_or("no such song")?;
        if again {
            song.pcm = song.pcm.take().or_else(|| song.taken.upgrade());
            if song.pcm.is_some() { return Ok(Response::new(Vec::new())); }
        }
        song.bytes.clone()
    };
    if again {
        let pcm = tauri::async_runtime::spawn_blocking(move || decode::decode(bytes.to_vec()).map(|track| Arc::new(decode::Pcm::from_track(&track)))).await.map_err(|e| e.to_string())??;
        if let Some(song) = state.songs.lock().map_err(|e| e.to_string())?.get_mut(&song) { song.pcm = Some(pcm); }
        return Ok(Response::new(Vec::new()));
    }
    let (track, (pcm, peaks), heard) = tauri::async_runtime::spawn_blocking(move || {
        let track = decode::decode(bytes.to_vec())?;
        let ((pcm, peaks), heard) = rayon::join(|| rayon::join(|| decode::Pcm::from_track(&track), || decode::compute_peaks(&track)), || tones::compute(&track));
        Ok::<_, String>(((track.seconds(), track.rate, track.frames()), (pcm, peaks), heard))
    }).await.map_err(|e| e.to_string())??;
    if let Some(song) = state.songs.lock().map_err(|e| e.to_string())?.get_mut(&song) { song.pcm = Some(Arc::new(pcm)); }
    let (seconds, rate, frames) = track;
    // The peaks are bytes: filled up to a multiple of four for the floats behind them.
    let columns = peaks.low.len();
    let padding = vec![0u8; (4 - columns * 3 % 4) % 4];
    Ok(pack(serde_json::json!({ "seconds": seconds, "rate": rate, "frames": frames, "columns": columns, "tones": heard.frames, "toneSeconds": heard.seconds }),
        &[&peaks.low, &peaks.mid, &peaks.high, &padding, &floats(&heard.notes), &floats(&heard.bands)]))
}

/// A song's file, from wherever it is.
pub async fn song_bytes(app: &tauri::AppHandle, source: &str) -> Result<Vec<u8>, String> {
    if let Some(file) = crate::downloads::local_file(app, source) { return std::fs::read(file).map_err(|e| e.to_string()); }
    if source.starts_with("/api/") {
        let response = crate::api_proxy::start_download(source).await?;
        return response.bytes().await.map(|bytes| bytes.to_vec()).map_err(|e| e.to_string());
    }
    let path: std::path::PathBuf = match source.strip_prefix("local-track:") {
        Some(id) => crate::library::local_path(app, id).ok_or("this song is no longer in your folders")?.into(),
        None => source.strip_prefix("file://").unwrap_or(source).into(),
    };
    tauri::async_runtime::spawn_blocking(move || std::fs::read(path)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

// ---- Recording

/// Listens at a node and hands what it hears on, until told to stop.
fn listen(state: &AudioState, node: Id, mut hear: impl FnMut(&[[f32; 2]]) + Send + 'static, done: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let (tx, mut ring) = rtrb::RingBuffer::<[f32; 2]>::new(RATE as usize * 4);
    state.engine.lock().map_err(|e| e.to_string())?.send(Batch { ops: vec![Op::Tap(node, Some(tx))], plan: None })?;
    std::thread::Builder::new().name("cassett-recorder".into()).spawn(move || {
        loop {
            // The graph lets go of its end when the recording stops.
            let last = ring.is_abandoned();
            if let Ok(chunk) = ring.read_chunk(ring.slots()) {
                let (a, b) = chunk.as_slices();
                for part in [a, b] { if !part.is_empty() { hear(part); } }
                chunk.commit_all();
            }
            if last { break; }
            std::thread::sleep(Duration::from_millis(100));
        }
        done();
    }).map_err(|e| e.to_string())?;
    Ok(())
}

/// Ends it: what the node hears until now is in the recording.
#[tauri::command]
pub async fn record_stop(state: State<'_, AudioState>, node: Id) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.send(Batch { ops: vec![Op::Tap(node, None)], plan: None })?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    // What the graph gave back is freed with the next thing sent, and that ends the recorder.
    state.engine.lock().map_err(|e| e.to_string())?.send(Batch { ops: Vec::new(), plan: None })
}

fn to_int(frames: &[[f32; 2]]) -> Vec<u8> { frames.iter().flatten().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect() }

/// The mix as 16-bit stereo, about every half second; an empty block is the end of it.
#[tauri::command]
pub async fn record_blocks(state: State<'_, AudioState>, node: Id, on_block: Channel<Response>) -> Result<(), String> {
    let (held, end) = (Arc::new(Mutex::new(Vec::new())), on_block.clone());
    let rest = held.clone();
    listen(&state, node, move |frames| {
        let Ok(mut held) = held.lock() else { return };
        held.extend(to_int(frames));
        if held.len() >= RATE as usize * 2 { let _ = on_block.send(Response::new(std::mem::take(&mut *held))); }
    }, move || {
        let held = rest.lock().map(|mut held| std::mem::take(&mut *held)).unwrap_or_default();
        if !held.is_empty() { let _ = end.send(Response::new(held)); }
        let _ = end.send(Response::new(Vec::new()));
    })
}

/// A recording into one file, handed over when it ends: AAC where the system can write it
/// (`small`), or WAV.
#[tauri::command]
pub async fn record_file(state: State<'_, AudioState>, node: Id, small: bool, on_file: Channel<Response>) -> Result<(), String> {
    use std::io::{Seek, SeekFrom, Write};
    let path = std::env::temp_dir().join(format!("cassett-recording-{}-{node}.wav", std::process::id()));
    let header = |bytes: u32| {
        let mut head = Vec::with_capacity(44);
        head.extend(b"RIFF"); head.extend((36 + bytes).to_le_bytes()); head.extend(b"WAVEfmt "); head.extend(16u32.to_le_bytes());
        head.extend([1, 0, 2, 0]); head.extend(RATE.to_le_bytes()); head.extend((RATE * 4).to_le_bytes()); head.extend([4, 0, 16, 0]);
        head.extend(b"data"); head.extend(bytes.to_le_bytes());
        head
    };
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).map_err(|e| e.to_string())?);
    file.write_all(&header(0)).map_err(|e| e.to_string())?;
    let file = Arc::new(Mutex::new((file, 0u32)));
    let end = file.clone();
    listen(&state, node, move |frames| {
        let Ok(mut file) = file.lock() else { return };
        let bytes = to_int(frames);
        if file.0.write_all(&bytes).is_ok() { file.1 = file.1.saturating_add(bytes.len() as u32); }
    }, move || {
        let made = end.lock().ok().and_then(|mut file| {
            let bytes = file.1;
            file.0.seek(SeekFrom::Start(0)).ok()?;
            file.0.write_all(&header(bytes)).ok()?;
            file.0.flush().ok()
        }).and_then(|()| if small { aac(&path) } else { std::fs::read(&path).ok() });
        let _ = std::fs::remove_file(&path);
        let _ = on_file.send(Response::new(made.unwrap_or_default()));
    })
}

/// macOS's own converter; there is none to count on elsewhere (`audio_can_shrink`).
fn aac(wav: &std::path::Path) -> Option<Vec<u8>> {
    let out = wav.with_extension("m4a");
    let done = std::process::Command::new("/usr/bin/afconvert").args(["-f", "m4af", "-d", "aac", "-b", "256000"]).arg(wav).arg(&out).status().ok()?;
    let bytes = done.success().then(|| std::fs::read(&out).ok()).flatten();
    let _ = std::fs::remove_file(out);
    bytes
}

// ---- Devices

#[tauri::command]
pub async fn audio_devices(inputs: bool) -> Result<Vec<Device>, String> {
    if inputs { audio::list_inputs() } else { audio::list_outputs() }
}

/// An empty name is the system's own output; no headset at all is `None`.
#[tauri::command]
pub async fn audio_set_devices(state: State<'_, AudioState>, master: String, headset: Option<String>) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.set_devices(Some(master.as_str()).filter(|id| !id.is_empty()), headset.as_deref())
}

/// Opens a microphone as `stream`, for a node to play and a recording to hear.
#[tauri::command]
pub async fn microphone_open(state: State<'_, AudioState>, stream: u32, device: Option<String>) -> Result<(), String> {
    let mic = state.engine.lock().map_err(|e| e.to_string())?.open_microphone(stream, device.as_deref())?;
    state.board.lock().map_err(|e| e.to_string())?.microphones.insert(stream, mic);
    Ok(())
}
#[tauri::command]
pub async fn microphone_close(state: State<'_, AudioState>, stream: u32) -> Result<(), String> {
    state.engine.lock().map_err(|e| e.to_string())?.close_microphone(stream);
    state.board.lock().map_err(|e| e.to_string())?.microphones.remove(&stream);
    Ok(())
}

// ---- What the page hears back

/// About 30 a second: the page goes on by itself between reports and peaks are held until read, so
/// more only costs IPC (about a millisecond a trip on Windows' WebView2).
const REPORT_EVERY: Duration = Duration::from_millis(33);
/// News that something waits for (a song's end, a jump that came) goes sooner.
const LOOK_EVERY: Duration = Duration::from_millis(6);

#[derive(Serialize, Clone)]
pub struct DeckNews { id: Id, seq: u64, at: f64, seconds: f64, what: &'static str }

#[derive(Serialize, Clone)]
pub struct Report {
    /// Seconds of sound worked out so far, which is the audio clock.
    clock: f64,
    ended: Vec<Id>,
    decks: Vec<DeckNews>,
    /// The loudest sample since the last report, for each analyser that heard something new.
    peaks: Vec<(Id, f32)>,
}

/// The clock, positions and meters, sent until the console goes (`release`) or another one
/// listens. Sending never fails once a page has been replaced, so the sender cannot wait for that.
#[tauri::command]
pub async fn audio_subscribe(state: State<'_, AudioState>, on_report: Channel<Report>) -> Result<(), String> {
    let (clock, events) = { let engine = state.engine.lock().map_err(|e| e.to_string())?; (engine.clock(), engine.events()) };
    let (board, positions, newest) = (state.board.clone(), state.positions.clone(), state.reports.clone());
    let mine = newest.fetch_add(1, SeqCst) + 1;
    std::thread::Builder::new().name("cassett-reports".into()).spawn(move || {
        let (mut last, mut quiet) = (Instant::now(), HashMap::<Id, bool>::new());
        let (mut ended, mut decks, mut urgent, mut frame) = (Vec::new(), Vec::<DeckNews>::new(), false, 0);
        loop {
            std::thread::sleep(LOOK_EVERY);
            if newest.load(SeqCst) != mine { break; }
            let Ok(mut events) = events.lock() else { break };
            let Ok(board) = board.lock() else { break };
            while let Ok((at, event)) = events.pop() {
                match event {
                    Event::Ended(id) => { ended.push(id); urgent = true; }
                    Event::Deck(id, seq, told) => {
                        let (what, seconds) = match told { Told::Position(s) => ("pos", s), Told::Ahead(s) => ("ahead", s), Told::Ended => ("ended", 0.0) };
                        if let Some(deck) = board.decks.iter().position(|deck| *deck == id).filter(|deck| *deck < DECKS && what != "ended") { positions[deck].store(seconds.to_bits(), Relaxed); }
                        // Only the newest place of a deck is news.
                        if what == "pos" { decks.retain(|news| news.id != id || news.what != "pos"); } else { urgent = true; }
                        decks.push(DeckNews { id, seq, at, seconds, what });
                    }
                }
            }
            if !urgent && last.elapsed() < REPORT_EVERY { continue; }
            let now = clock.frame.load(Relaxed);
            // The outputs are shut: there is no time to tell.
            if now == frame && ended.is_empty() && decks.is_empty() { continue; }
            frame = now;
            let peaks = board.meters.iter().filter_map(|(id, peak)| {
                let peak = f32::from_bits(peak.swap(0, Relaxed));
                // Silence is said once.
                (!quiet.insert(*id, peak == 0.0).unwrap_or(true) || peak > 0.0).then_some((*id, peak))
            }).collect();
            drop(board);
            (last, urgent) = (Instant::now(), false);
            let report = Report { clock: now as f64 / RATE as f64, ended: std::mem::take(&mut ended), decks: std::mem::take(&mut decks), peaks };
            if on_report.send(report).is_err() { break; }
        }
    }).map_err(|e| e.to_string())?;
    Ok(())
}

/// The console has gone (it was closed, or the window loaded another page): reports stop, loads
/// in progress give up, the outputs close and everything it made is freed.
pub fn release(state: &AudioState) {
    state.reports.fetch_add(1, SeqCst);
    // The next console counts controller messages from nothing: so does the desk.
    if let Ok(mut desk) = state.desk.lock() { *desk = Default::default(); }
    if let Ok(mut engine) = state.engine.lock() { engine.release(); }
    if let Ok(mut board) = state.board.lock() {
        *board = Board::default();
        if let Some(out) = Node::new("out", 0.0) { board.wiring.put(DESTINATION, &out); }
    }
    if let Ok(mut decks) = state.decks.lock() { for deck in decks.iter_mut() { *deck = DeckSong { load: deck.load + 1, ..Default::default() }; } }
    if let Ok(mut songs) = state.songs.lock() { songs.clear(); }
}

#[tauri::command]
pub async fn audio_release(state: State<'_, AudioState>) -> Result<(), String> {
    release(&state);
    Ok(())
}

#[tauri::command]
pub async fn audio_status(state: State<'_, AudioState>) -> Result<Status, String> {
    Ok(state.engine.lock().map_err(|e| e.to_string())?.status())
}
