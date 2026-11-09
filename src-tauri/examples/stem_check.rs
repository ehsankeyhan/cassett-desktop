//! stem_check <model.onnx> <song> [cpu|gpu]: how far the four parts of the first chunks are from
//! adding back up to the song (residual energy / song energy), the number the app's check reads.
use cassett_desktop_lib::audio::{decode, separate::{self, FRAMES, SEGMENT}};
use ort::{session::Session, value::Tensor};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let env = ort::init_from("resources/libonnxruntime-arm64.dylib").unwrap().with_name("stem-check").build().unwrap();
    let mut builder = Session::builder(&env).unwrap();
    if a.get(3).map(String::as_str) == Some("gpu") {
        let coreml = ort::ep::CoreML::default().with_model_format(ort::ep::coreml::ModelFormat::MLProgram)
            .with_compute_units(ort::ep::coreml::ComputeUnits::All).with_static_input_shapes(true).build();
        builder = builder.with_execution_providers([coreml]).unwrap();
    }
    let mut session = builder.commit_from_file(&a[1]).unwrap();
    let track = decode::decode(std::fs::read(&a[2]).unwrap()).unwrap();
    let ratio = track.rate as f64 / 44_100.0;
    let frames = (track.frames() as f64 / ratio) as usize;
    let mix: [Vec<f32>; 2] = [0, 1].map(|c| (0..frames).map(|i| track.samples[((i as f64 * ratio) as usize) * 2 + c]).collect());
    let length = mix[0].len();
    let mono: Vec<f32> = (0..length).map(|i| (mix[0][i] + mix[1][i]) / 2.0).collect();
    let mean = mono.iter().sum::<f32>() / length as f32;
    let std = (mono.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / (length - 1) as f32).sqrt();
    let song = [0, 1].map(|c| mix[c].iter().map(|v| (v - mean) / std).collect::<Vec<f32>>());
    let (starts, _) = separate::plan(length);
    for &offset in starts.iter().skip(2).take(4) {
        let (left, inner) = separate::chunk(&song[0], offset);
        let (right, _) = separate::chunk(&song[1], offset);
        let spec = separate::spec([&left, &right]);
        let mut input = left; input.extend_from_slice(&right);
        let outputs = session.run(ort::inputs! {
            "mix" => Tensor::from_array(([1usize, 2, SEGMENT], input)).unwrap(),
            "spec" => Tensor::from_array(([1usize, 4, separate::BINS, FRAMES], spec)).unwrap(),
        }).unwrap();
        let (_, freq) = outputs["freq"].try_extract_tensor::<f32>().unwrap();
        let (_, time) = outputs["time"].try_extract_tensor::<f32>().unwrap();
        let wanted = SEGMENT.min(length - offset);
        let per = 4 * separate::BINS * FRAMES;
        let (mut res, mut en) = (0f64, 0f64);
        let mut sums = [vec![0f32; wanted], vec![0f32; wanted]];
        for s in 0..4 {
            let [l, r] = separate::ispec(&freq[s * per..(s + 1) * per], FRAMES, SEGMENT);
            for (c, wave) in [l, r].iter().enumerate() {
                let branch = &time[(s * 2 + c) * SEGMENT..(s * 2 + c + 1) * SEGMENT];
                for i in 0..wanted { sums[c][i] += wave[inner + i] + branch[inner + i]; }
            }
        }
        for c in 0..2 { for i in 0..wanted { let x = song[c][offset + i] as f64; res += (sums[c][i] as f64 - x).powi(2); en += x * x; } }
        println!("chunk at {:>5.1}s  residual/energy {:.4}", offset as f64 / 44_100.0, res / en);
    }
}
