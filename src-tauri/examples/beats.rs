//! beats <mel.onnx> <beat.onnx> <song>: Beat This! on one song, with its time.
use beat_this::{BeatThis, RtenRuntime};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let track = cassett_desktop_lib::audio::decode::decode(std::fs::read(&a[3]).unwrap()).unwrap();
    let mono: Vec<f32> = track.samples.chunks_exact(2).map(|f| (f[0] + f[1]) * 0.5).collect();
    let t = std::time::Instant::now();
    let mut model = BeatThis::new(&RtenRuntime, a[1].as_ref(), a[2].as_ref()).unwrap();
    let loaded = t.elapsed();
    let found = model.analyze_audio(&mono, track.rate).unwrap();
    let mut gaps: Vec<f32> = found.beats.windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort_by(|x, y| x.total_cmp(y));
    println!("song {:.0}s, load {:?}, analyse {:?}, beats {}, downbeats {}, median bpm {:.2}, first beats {:?}",
        track.seconds(), loaded, t.elapsed() - loaded, found.beats.len(), found.downbeats.len(), 60.0 / gaps[gaps.len() / 2], &found.beats[..4]);
}
