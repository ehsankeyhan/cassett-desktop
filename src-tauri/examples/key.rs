//! key <skey.onnx> <song>...: the key of each song, and how long it took.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    for song in &a[2..] {
        let track = cassett_desktop_lib::audio::decode::decode(std::fs::read(song).unwrap()).unwrap();
        let t = std::time::Instant::now();
        let key = cassett_desktop_lib::key::detect(a[1].as_ref(), &track);
        println!("{}  {:?}  {:?}", &song[song.len() - 26..song.len() - 16], key, t.elapsed());
    }
}
