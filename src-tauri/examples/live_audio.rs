//! live_audio <song>: plays the song on both decks, key-locked at ±3%, through the real output for
//! a few seconds with the master muted, and prints what the engine reports.
use cassett_desktop_lib::audio::{decode, mixer::Command, Engine};
use std::sync::Arc;

fn main() {
    let path = std::env::args().nth(1).expect("song");
    let track = decode::decode(std::fs::read(path).unwrap()).unwrap();
    let pcm = Arc::new(decode::Pcm::from_track(&track));
    let mut engine = Engine::new(256);
    engine.set_devices(None, &None).unwrap();
    engine.send(Command::Volume(0.0)).unwrap();
    for (d, rate) in [(0, 1.03), (1, 0.97)] {
        engine.send(Command::Attach(d, pcm.clone(), 1)).unwrap();
        engine.send(Command::Rate(d, rate, true)).unwrap();
        engine.send(Command::Play(d, 2)).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let before = engine.status();
    std::thread::sleep(std::time::Duration::from_secs(5));
    let after = engine.status();
    println!("deck A moved {:.3} s in 5 s (expect ~5.15), deck B {:.3} s (expect ~4.85)", after.positions[0] - before.positions[0], after.positions[1] - before.positions[1]);
    println!("callbacks {} of {} frames, rendered blocks {}, master underruns {}, stream errors {}",
        after.master_callbacks, after.master_callback_frames, after.rendered_blocks, after.master_underruns, after.stream_errors);
}
