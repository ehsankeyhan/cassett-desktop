//! Work that must never take time from playback (stem separation, analysis) runs at low priority
//! and leaves cores free: the audio render thread, the device callback and the window come first.

/// Lowers the calling thread: utility QoS on macOS, below-normal priority on Windows and Linux. Threads it
/// starts afterwards inherit this on macOS.
pub fn lower_this_thread() {
    #[cfg(target_os = "macos")]
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    // On Linux this is the thread alone, not the whole app.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 10);
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
    }
}

/// Threads for heavy background work: all cores but two, so audio and the window always have one.
pub fn worker_threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(2).max(1)
}

/// The shared pool the analysis models (Beat This, vocals, key) compute on, sized and lowered.
pub fn init_pool() {
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(worker_threads())
        .thread_name(|i| format!("cassett-analysis-{i}"))
        .start_handler(|_| lower_this_thread())
        .build_global();
}
