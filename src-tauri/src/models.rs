//! Model files the app downloads once, on first use, from Cassett's own storage. Each is checked
//! against its hash before it is trusted, and a download cut short carries on where it stopped.

use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

pub struct Spec { pub file: &'static str, pub url: &'static str, pub sha256: &'static str }

pub const HTDEMUCS: Spec = Spec {
    file: "htdemucs-v2-fp16.onnx",
    url: "https://host.cassett.app/desktop/models/htdemucs-v2-fp16.onnx",
    sha256: "ea3c1911abdb75f2212f3f6c1acf26402490153f60b20f4ce7ab0eb89d8b3566",
};
pub const BEAT_MEL: Spec = Spec {
    file: "beat-this-mel-v1.onnx",
    url: "https://host.cassett.app/desktop/models/beat-this-mel-v1.onnx",
    sha256: "fdd59e65c515331308e4c8841edf99972deca646bdf6197744c2a5b7755e3de9",
};
pub const BEAT_THIS: Spec = Spec {
    file: "beat-this-v1.onnx",
    url: "https://host.cassett.app/desktop/models/beat-this-v1.onnx",
    sha256: "5f810debe53459b559127fb55bbad40035bb47cc567b20e501670f968c770f02",
};

/// FireRed-AED, the vocal detector Cassett's server uses, with its CMVN built in (Apache-2.0).
pub const VOCALS: Spec = Spec {
    file: "firered-aed-v1.onnx",
    url: "https://host.cassett.app/desktop/models/firered-aed-v1.onnx",
    sha256: "50c1d7ae360da754fc79569a69f0757753bb766d9e4312f4522c208ad0e43043",
};

/// S-KEY, the key detector Cassett's server uses (MIT).
pub const KEY: Spec = Spec {
    file: "skey-v1.onnx",
    url: "https://host.cassett.app/desktop/models/skey-v1.onnx",
    sha256: "83d7bebc43b265f2aa68d1eb8d85a56b1d022e62dcaa23db4229b2cbf3613322",
};

/// Every file this version uses; anything else in the folder is from an older version.
const CURRENT: [&Spec; 5] = [&HTDEMUCS, &BEAT_MEL, &BEAT_THIS, &VOCALS, &KEY];
const TRIES: usize = 8;

pub fn folder(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join("models");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn drop_old(app: &AppHandle) {
    let Ok(dir) = folder(app) else { return };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let kept = CURRENT.iter().any(|spec| name == spec.file || name.to_string_lossy() == format!("{}.part", spec.file.trim_end_matches(".onnx")));
        if !kept && !name.to_string_lossy().starts_with("intel-gpu-") { let _ = std::fs::remove_file(entry.path()); }
    }
}

/// The path, when the file is already here.
pub fn present(app: &AppHandle, spec: &Spec) -> Option<PathBuf> {
    folder(app).ok().map(|d| d.join(spec.file)).filter(|p| p.exists())
}

/// The model on disk, downloaded and checked first if need be. `progress` gets (share, megabytes).
pub async fn ensure(app: &AppHandle, spec: &Spec, progress: &(impl Fn(f32, u64) + Sync)) -> Result<PathBuf, String> {
    drop_old(app);
    let file = folder(app)?.join(spec.file);
    if file.exists() { return Ok(file); }
    let partial = file.with_extension("part");
    let mut last_error = String::new();
    for _ in 0..TRIES {
        let have = std::fs::metadata(&partial).map_or(0, |m| m.len());
        let mut request = reqwest::Client::new().get(spec.url);
        if have > 0 { request = request.header(reqwest::header::RANGE, format!("bytes={have}-")); }
        let mut response = match request.send().await {
            Ok(response) if response.status().is_success() => response,
            Ok(response) => { last_error = format!("model download {}", response.status()); continue; }
            Err(error) => { last_error = error.to_string(); tokio::time::sleep(std::time::Duration::from_secs(2)).await; continue; }
        };
        let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let total = response.content_length().unwrap_or(0) + if resumed { have } else { 0 };
        let mut out = std::fs::OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(&partial).map_err(|e| e.to_string())?;
        let (mut done, mut shown) = (if resumed { have } else { 0 }, 0f32);
        let finished = loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    out.write_all(&chunk).map_err(|e| e.to_string())?;
                    done += chunk.len() as u64;
                    let share = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                    if share - shown > 0.01 { shown = share; progress(share, total / 1_000_000); }
                }
                Ok(None) => break total == 0 || done >= total,
                Err(error) => { last_error = error.to_string(); break false; }
            }
        };
        if finished { break; }
    }
    let bytes = std::fs::read(&partial).map_err(|_| format!("model download failed: {last_error}"))?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if digest != spec.sha256 {
        let _ = std::fs::remove_file(&partial);
        return Err(if last_error.is_empty() { "the downloaded model failed its check".into() } else { format!("model download failed: {last_error}") });
    }
    std::fs::rename(&partial, &file).map_err(|e| e.to_string())?;
    Ok(file)
}
