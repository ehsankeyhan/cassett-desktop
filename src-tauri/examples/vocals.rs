//! vocals <model.onnx> <song> <reference.json>: the app's vocal regions against Cassett's.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let track = cassett_desktop_lib::audio::decode::decode(std::fs::read(&a[2]).unwrap()).unwrap();
    let t = std::time::Instant::now();
    let pcm = cassett_desktop_lib::vocals::to_input(&track);
    let ours = cassett_desktop_lib::vocals::regions(a[1].as_ref(), &pcm).unwrap();
    let reference: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&a[3]).unwrap()).unwrap();
    let theirs: Vec<(i64, i64)> = reference["vocalRegions"].as_array().unwrap().iter().map(|r| (r[0].as_i64().unwrap(), r[1].as_i64().unwrap())).collect();
    let covered = |set: &[(i64, i64)], ms: i64| set.iter().any(|&(x, y)| ms >= x && ms < y);
    let length = (track.seconds() * 1000.0) as i64;
    let agree = (0..length).step_by(10).filter(|&ms| covered(&ours, ms) == covered(&theirs, ms)).count() as f64 / (length / 10) as f64;
    println!("took {:?}; ours {} regions, Cassett {}; same answer for {:.1}% of the song", t.elapsed(), ours.len(), theirs.len(), agree * 100.0);
    println!("ours first {:?}\nCassett   {:?}", &ours[..ours.len().min(4)], &theirs[..theirs.len().min(4)]);
}
