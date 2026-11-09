//! Rubber Band (R2 engine) for key lock. GPL or commercial licence: see the README before
//! giving a build to anyone.

use rubberband_sys::*;
use std::os::raw::c_int;

/// The R2 ("faster") engine: about a third of R3's work per block and far smaller bursts, which is
/// what keeps two key-locked decks clean on ordinary laptops. R3 measured up to 11 ms in a single
/// 5.3 ms callback on an M1; R2 stays inside it.
const OPTIONS: c_int = 0x0000_0001 // realtime
    | 0x0400_0000; // pitch: high consistency, so a moving tempo stays smooth
const CHUNK: usize = 1024;

pub struct Stretcher {
    state: RubberBandState,
    input: [Vec<f32>; 2],
    output: [Vec<f32>; 2],
    /// Output frames still to drop after a restart: the engine's own start-up delay.
    skip: usize,
}

// The state is only ever used by whichever thread owns this value.
unsafe impl Send for Stretcher {}

impl Stretcher {
    pub fn new(device_rate: u32, max_frames: usize) -> Self {
        let state = unsafe { rubberband_new(device_rate, 2, OPTIONS, 1.0, 1.0) };
        unsafe { rubberband_set_max_process_size(state, CHUNK as u32) };
        Self { state, input: [vec![0.0; CHUNK], vec![0.0; CHUNK]], output: [vec![0.0; max_frames], vec![0.0; max_frames]], skip: 0 }
    }

    /// Start clean. Pads the start so the first output lines up with the first input.
    pub fn restart(&mut self) {
        unsafe {
            rubberband_reset(self.state);
            let mut pad = rubberband_get_preferred_start_pad(self.state) as usize;
            self.skip = rubberband_get_start_delay(self.state) as usize;
            self.input.iter_mut().for_each(|c| c.fill(0.0));
            while pad > 0 {
                let count = pad.min(CHUNK);
                let channels = [self.input[0].as_ptr(), self.input[1].as_ptr()];
                rubberband_process(self.state, channels.as_ptr(), count as u32, 0);
                pad -= count;
            }
        }
    }

    pub fn set_ratios(&mut self, source_per_output: f64, tempo: f64, semitones: f64) {
        unsafe {
            rubberband_set_time_ratio(self.state, 1.0 / (tempo * source_per_output));
            // The engine thinks in cycles per sample, so another sample rate must be corrected.
            rubberband_set_pitch_scale(self.state, source_per_output * 2f64.powf(semitones / 12.0));
        }
    }

    pub fn latency_frames(&self) -> usize {
        unsafe { rubberband_get_start_delay(self.state) as usize }
    }

    /// Fills `out` (interleaved stereo), asking `source` for the next source frame as needed.
    pub fn render(&mut self, mut source: impl FnMut() -> [f32; 2], out: &mut [f32]) {
        let frames = out.len() / 2;
        let mut done = 0;
        while done < frames {
            let available = unsafe { rubberband_available(self.state) }.max(0) as usize;
            if available == 0 {
                let required = (unsafe { rubberband_get_samples_required(self.state) } as usize).clamp(1, CHUNK);
                for i in 0..required {
                    let [left, right] = source();
                    self.input[0][i] = left;
                    self.input[1][i] = right;
                }
                let channels = [self.input[0].as_ptr(), self.input[1].as_ptr()];
                unsafe { rubberband_process(self.state, channels.as_ptr(), required as u32, 0) };
                continue;
            }
            // While dropping the start-up delay anything fits; afterwards only what the caller asked for.
            let count = available.min(self.output[0].len()).min(self.skip.max(frames - done));
            let channels = [self.output[0].as_mut_ptr(), self.output[1].as_mut_ptr()];
            let got = unsafe { rubberband_retrieve(self.state, channels.as_ptr(), count as u32) } as usize;
            let dropped = got.min(self.skip);
            self.skip -= dropped;
            let usable = got - dropped;
            for i in 0..usable {
                out[(done + i) * 2] = self.output[0][dropped + i];
                out[(done + i) * 2 + 1] = self.output[1][dropped + i];
            }
            done += usable;
            if got == 0 { break; }
        }
    }
}

impl Drop for Stretcher {
    fn drop(&mut self) {
        unsafe { rubberband_delete(self.state) };
    }
}
