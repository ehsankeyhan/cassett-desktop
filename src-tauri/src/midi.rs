//! MIDI controllers, for the Web MIDI stand-in in `src/desktop-midi.ts` (WebKit has no Web MIDI).

use std::sync::{atomic::{AtomicBool, AtomicU64, Ordering::SeqCst}, Arc, Condvar};
use crate::commands::AudioState;
use crate::desk::{Binding, Now, Pads, Routes};
use std::sync::atomic::Ordering::Relaxed;
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{ipc::Channel, State};

#[derive(Serialize)]
pub struct Port {
    id: String,
    name: String,
}

#[derive(Serialize)]
pub struct Ports {
    inputs: Vec<Port>,
    outputs: Vec<Port>,
}

#[derive(Default)]
pub struct MidiState {
    /// Each open input, and the flag that stops its sender thread.
    inputs: Mutex<HashMap<String, (MidiInputConnection<()>, Arc<AtomicBool>)>>,
    outputs: Mutex<HashMap<String, MidiOutputConnection>>,
    /// What each input does on its own, without the page (`desk.rs`): the page sends its map.
    routes: Mutex<HashMap<String, Arc<Mutex<Routes>>>>,
}

/// Every controller message gets the next number: the page says which it has seen.
static MESSAGES: AtomicU64 = AtomicU64::new(0);

impl MidiState {
    fn routes(&self, id: &str) -> Arc<Mutex<Routes>> {
        self.routes.lock().map(|mut all| all.entry(id.to_owned()).or_default().clone()).unwrap_or_default()
    }

    /// The page has gone: its inputs close, so nothing acts on a controller with no console.
    pub fn release(&self) {
        if let Ok(mut inputs) = self.inputs.lock() {
            for (_, (_, stop)) in inputs.drain() { stop.store(true, SeqCst); }
        }
        if let Ok(mut routes) = self.routes.lock() { routes.clear(); }
    }
}

/// The page's map for an input, cut down to what the input acts on itself: faders, knobs and the
/// platter. Empty while the page is learning a control.
#[tauri::command]
pub fn midi_route(state: State<MidiState>, id: String, bindings: Vec<Binding>, jog_ticks: f64, pads: Option<Pads>) -> Result<(), String> {
    *state.routes(&id).lock().map_err(|e| e.to_string())? = Routes::new(bindings, jog_ticks, pads);
    Ok(())
}

/// Two identical controllers share a name, so the id counts repeats.
fn named<T>(ports: Vec<T>, name_of: impl Fn(&T) -> Option<String>) -> Vec<(String, String, T)> {
    let mut seen = HashMap::<String, u32>::new();
    ports
        .into_iter()
        .filter_map(|port| {
            let name = name_of(&port)?;
            let count = seen.entry(name.clone()).or_default();
            *count += 1;
            Some((format!("{name}#{count}"), name, port))
        })
        .collect()
}

fn input_ports() -> Result<(MidiInput, Vec<(String, String, midir::MidiInputPort)>), String> {
    let midi = MidiInput::new("Cassett").map_err(|e| e.to_string())?;
    let ports = named(midi.ports(), |p| midi.port_name(p).ok());
    Ok((midi, ports))
}

fn output_ports() -> Result<(MidiOutput, Vec<(String, String, midir::MidiOutputPort)>), String> {
    let midi = MidiOutput::new("Cassett").map_err(|e| e.to_string())?;
    let ports = named(midi.ports(), |p| midi.port_name(p).ok());
    Ok((midi, ports))
}

#[tauri::command]
pub fn midi_ports() -> Result<Ports, String> {
    let (_, inputs) = input_ports()?;
    let (_, outputs) = output_ports()?;
    Ok(Ports {
        inputs: inputs.into_iter().map(|(id, name, _)| Port { id, name }).collect(),
        outputs: outputs.into_iter().map(|(id, name, _)| Port { id, name }).collect(),
    })
}

/// Messages reach the page in batches, at most every 2 ms: a jog wheel sends hundreds a second,
/// and one trip to the page each (about a millisecond on Windows) queued up into a lag behind the
/// hand. A batch carries them all, in order.
const BATCH_EVERY: std::time::Duration = std::time::Duration::from_millis(2);

#[tauri::command]
pub fn midi_listen(state: State<MidiState>, audio: State<AudioState>, id: String, on_message: Channel<Vec<(u64, Vec<u8>)>>) -> Result<(), String> {
    let (midi, ports) = input_ports()?;
    let (_, _, port) = ports.iter().find(|(port_id, ..)| *port_id == id).ok_or("midi input gone")?;
    let pending: Arc<(Mutex<Vec<(u64, Vec<u8>)>>, Condvar)> = Arc::default();
    let (routes, desk, engine) = (state.routes(&id), audio.desk.clone(), audio.engine.clone());
    let meters = engine.lock().map_err(|e| e.to_string())?.meters();
    let incoming = pending.clone();
    let connection = midi
        .connect(port, "cassett-in", move |_, bytes, _| {
            let number = MESSAGES.fetch_add(1, SeqCst) + 1;
            // A fader, knob or platter: to the engine from here, before the page hears of it.
            let moved = routes.lock().ok().and_then(|mut routes| routes.read(bytes).map(|read| (read, routes.jog_ticks())));
            if let Some(((action, amount), jog_ticks)) = moved {
                let now = Now { positions: [0, 1].map(|d| f64::from_bits(meters.decks[d].position.load(Relaxed))), jog_ticks };
                // The desk, then the engine, as the page's own requests take them.
                if let Ok(mut desk) = desk.lock() {
                    let commands = desk.hardware(number, action, amount, &now);
                    if !commands.is_empty() {
                        if let Ok(mut engine) = engine.lock() { for command in commands { let _ = engine.send(command); } }
                    }
                }
            }
            let (queue, ready) = &*incoming;
            if let Ok(mut queue) = queue.lock() { queue.push((number, bytes.to_vec())); }
            ready.notify_one();
        }, ())
        .map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    std::thread::Builder::new().name("cassett-midi-in".into()).spawn(move || {
        let (queue, ready) = &*pending;
        while !stopped.load(SeqCst) {
            let Ok(guard) = queue.lock() else { return };
            // Sleeps until a message comes (or a moment passes, to notice a stop).
            let Ok((mut guard, _)) = ready.wait_timeout_while(guard, std::time::Duration::from_millis(200), |q| q.is_empty()) else { return };
            if guard.is_empty() { continue; }
            drop(guard);
            // A short gather so a burst goes as one batch.
            std::thread::sleep(BATCH_EVERY);
            let Ok(mut guard) = queue.lock() else { return };
            let batch = std::mem::take(&mut *guard);
            drop(guard);
            if on_message.send(batch).is_err() { return; }
        }
    }).map_err(|e| e.to_string())?;
    if let Some((_, old)) = state.inputs.lock().map_err(|e| e.to_string())?.insert(id, (connection, stop)) { old.store(true, SeqCst); }
    Ok(())
}

#[tauri::command]
pub fn midi_stop(state: State<MidiState>, id: String) -> Result<(), String> {
    if let Some((_, stop)) = state.inputs.lock().map_err(|e| e.to_string())?.remove(&id) { stop.store(true, SeqCst); }
    Ok(())
}

/// Lights and displays on the controller.
#[tauri::command]
pub fn midi_send(state: State<MidiState>, id: String, bytes: Vec<u8>) -> Result<(), String> {
    let mut outputs = state.outputs.lock().map_err(|e| e.to_string())?;
    if !outputs.contains_key(&id) {
        let (midi, ports) = output_ports()?;
        let (_, _, port) = ports.iter().find(|(port_id, ..)| *port_id == id).ok_or("midi output gone")?;
        outputs.insert(id.clone(), midi.connect(port, "cassett-out").map_err(|e| e.to_string())?);
    }
    let result = outputs.get_mut(&id).map(|c| c.send(&bytes));
    if !matches!(result, Some(Ok(()))) {
        outputs.remove(&id); // unplugged: reconnect on the next message
    }
    Ok(())
}
