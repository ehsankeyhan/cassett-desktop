//! Whole-file decode with symphonia: DJ decks need instant seeking, so tracks live in memory.

use std::sync::atomic::{AtomicBool, AtomicI16, Ordering::{Acquire, Relaxed, Release}};
use std::io::Cursor;
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    errors::Error,
    formats::{probe::Hint, FormatOptions, TrackType},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

/// A song as the decks hold it: 16-bit, half the memory of the decoded floats. Two decks with
/// stems stay well under a gigabyte, so the system has no reason to page them out mid-set.
pub struct Pcm {
    /// Interleaved stereo.
    pub samples: Vec<i16>,
    pub rate: u32,
    /// What one step of `samples` is worth: 1/32768, or more for audio that goes past full scale
    /// (separated stems and their sum often do), so nothing is clipped on the way in.
    pub scale: f32,
}

impl Pcm {
    pub const SCALE: f32 = 1.0 / 32768.0;

    pub fn from_track(track: &Track) -> Self {
        let peak = track.samples.iter().fold(0f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { m });
        let headroom = peak.max(1.0);
        // TPDF dither: the rounding error becomes a constant, inaudible hiss instead of distortion.
        let mut seed = 0x9E37_79B9u32;
        let mut noise = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed as f32 / u32::MAX as f32) - 0.5 };
        let samples = track.samples.iter().map(|v| {
            let v = if v.is_finite() { *v / headroom } else { 0.0 };
            (v * 32767.0 + noise() + noise()).round().clamp(-32768.0, 32767.0) as i16
        }).collect();
        Self { samples, rate: track.rate, scale: Self::SCALE * headroom }
    }
}

/// A song's four parts, as they are separated: what is there already plays while the rest is on its
/// way. One thread writes, the audio thread reads.
pub struct Stems {
    parts: [Vec<AtomicI16>; 4],
    pub rate: u32,
    /// Frames in one piece of the song, and which pieces are there.
    piece: usize,
    there: Vec<AtomicBool>,
}

impl Stems {
    /// Twice full scale: a part can be louder than the song it was in.
    const SCALE: f32 = 2.0 / 32768.0;

    pub fn empty(frames: usize, rate: u32, piece: usize) -> Self {
        let part = || std::iter::repeat_with(|| AtomicI16::new(0)).take(frames * 2).collect();
        Self { parts: [part(), part(), part(), part()], rate, piece, there: (0..frames.div_ceil(piece).max(1)).map(|_| AtomicBool::new(false)).collect() }
    }

    pub fn from_tracks(tracks: &[Track; 4]) -> Self {
        let stems = Self::empty(tracks.iter().map(Track::frames).max().unwrap_or(0), tracks[0].rate, usize::MAX);
        for (part, track) in tracks.iter().enumerate() { for (i, v) in track.samples.iter().enumerate() { stems.put(part, i, *v); } }
        stems.arrived(0);
        stems
    }

    /// `index` counts interleaved samples.
    #[inline]
    pub fn put(&self, part: usize, index: usize, value: f32) {
        if let Some(slot) = self.parts[part].get(index) { slot.store((value / Self::SCALE).round() as i16, Relaxed); }
    }
    pub fn arrived(&self, piece: usize) { if let Some(there) = self.there.get(piece) { there.store(true, Release); } }

    #[inline]
    pub fn at(&self, part: usize, index: usize) -> f32 { self.parts[part].get(index).map_or(0.0, |v| v.load(Relaxed) as f32 * Self::SCALE) }
    #[inline]
    pub fn has(&self, frame: usize) -> bool { self.there.get(frame / self.piece).is_some_and(|there| there.load(Acquire)) }
}

pub struct Track {
    /// Interleaved stereo.
    pub samples: Vec<f32>,
    pub rate: u32,
}

impl Track {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }
}

pub fn decode(bytes: Vec<u8>) -> Result<Track, String> {
    let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&Hint::new(), source, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| format!("unsupported file: {e}"))?;
    let track = format.default_track(TrackType::Audio).ok_or("no audio track")?;
    let track_id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("no audio parameters")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| format!("unsupported codec: {e}"))?;

    let (mut samples, mut rate, mut block) = (Vec::new(), 0, Vec::<f32>::new());
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => return Err(error.to_string()),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue, // a damaged frame costs that frame only
            Err(error) => return Err(error.to_string()),
        };
        rate = decoded.spec().rate();
        let channels = decoded.spec().channels().count().max(1);
        block.resize(decoded.samples_interleaved(), 0.0);
        decoded.copy_to_slice_interleaved(&mut block);
        for frame in block.chunks_exact(channels) {
            samples.push(frame[0]);
            samples.push(if channels > 1 { frame[1] } else { frame[0] });
        }
    }
    if samples.is_empty() {
        return Err("no audio decoded".into());
    }
    Ok(Track { samples, rate })
}

pub const PEAKS_PER_SECOND: usize = 100;

#[derive(serde::Serialize)]
pub struct Peaks {
    pub low: Vec<u8>,
    pub mid: Vec<u8>,
    pub high: Vec<u8>,
}

/// Waveform columns, the same one-pole split as `computePeaks` in `lib/dj/waveform.ts`.
pub fn compute_peaks(track: &Track) -> Peaks {
    let rate = track.rate as f32;
    let window = (track.rate as usize / PEAKS_PER_SECOND).max(1);
    let low_coef = 1.0 - (-std::f32::consts::TAU * 200.0 / rate).exp();
    let high_coef = 1.0 - (-std::f32::consts::TAU * 2500.0 / rate).exp();
    let (mut lp, mut mp) = (0f32, 0f32);
    let count = track.frames() / window;
    let mut peaks = Peaks { low: Vec::with_capacity(count), mid: Vec::with_capacity(count), high: Vec::with_capacity(count) };
    for column in track.samples.chunks_exact(window * 2) {
        let (mut l, mut m, mut h) = (0f32, 0f32, 0f32);
        for frame in column.chunks_exact(2) {
            let s = (frame[0] + frame[1]) / 2.0;
            lp += low_coef * (s - lp);
            mp += high_coef * (s - mp);
            h = h.max((s - mp).abs());
            m = m.max((mp - lp).abs());
            l = l.max(lp.abs());
        }
        peaks.low.push((l * 300.0).min(255.0) as u8);
        peaks.mid.push((m * 300.0).min(255.0) as u8);
        peaks.high.push((h * 320.0).min(255.0) as u8);
    }
    peaks
}

/// The cover picture inside a file's tags, if it has one: (media type, bytes).
pub fn embedded_art(bytes: Vec<u8>) -> Option<(String, Vec<u8>)> {
    use symphonia::core::meta::StandardVisualKey;
    let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&Hint::new(), source, FormatOptions::default(), MetadataOptions::default())
        .ok()?;
    let mut metadata = format.metadata();
    let mut best: Option<(String, Vec<u8>, bool)> = None;
    loop {
        if let Some(revision) = metadata.current() {
            for visual in &revision.media.visuals {
                let front = visual.usage == Some(StandardVisualKey::FrontCover);
                if best.as_ref().is_none_or(|(_, _, had_front)| front && !had_front) {
                    let kind = visual.media_type.clone().unwrap_or_else(|| "image/jpeg".into());
                    best = Some((kind, visual.data.to_vec(), front));
                }
            }
        }
        if metadata.pop().is_none() { break; }
    }
    best.map(|(kind, data, _)| (kind, data))
}
