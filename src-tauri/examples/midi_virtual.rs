//! A fake controller named "Cassett Test": sends a note every 100 ms for the given seconds.
use midir::{os::unix::VirtualOutput, MidiOutput};

fn main() {
    let seconds: u64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let mut port = MidiOutput::new("test").unwrap().create_virtual("Cassett Test").unwrap();
    for _ in 0..seconds * 10 {
        port.send(&[0x90, 60, 100]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
