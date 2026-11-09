//! MIDI controllers, for the Web MIDI stand-in in `src/desktop-midi.ts` (WebKit has no Web MIDI).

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
    inputs: Mutex<HashMap<String, MidiInputConnection<()>>>,
    outputs: Mutex<HashMap<String, MidiOutputConnection>>,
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

#[tauri::command]
pub fn midi_listen(state: State<MidiState>, id: String, on_message: Channel<Vec<u8>>) -> Result<(), String> {
    let (midi, ports) = input_ports()?;
    let (_, _, port) = ports.iter().find(|(port_id, ..)| *port_id == id).ok_or("midi input gone")?;
    let connection = midi
        .connect(port, "cassett-in", move |_, bytes, _| { let _ = on_message.send(bytes.to_vec()); }, ())
        .map_err(|e| e.to_string())?;
    state.inputs.lock().map_err(|e| e.to_string())?.insert(id, connection);
    Ok(())
}

#[tauri::command]
pub fn midi_stop(state: State<MidiState>, id: String) -> Result<(), String> {
    state.inputs.lock().map_err(|e| e.to_string())?.remove(&id);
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
