/**
 * Rust numbers every controller message and acts on faders, knobs and the platter itself, before
 * the page hears of them (src-tauri/src/desk.rs). `seen` is the number of the last message the
 * page has handled: everything the console asks of the audio engine carries it, so Rust can tell
 * a request made before the page knew of a move on the hardware from one made after.
 */
export const hardware = {
  seen: 0,
  /**
   * The message being handled right now, or 0. Rust has already carried out Play, Cue and a jump
   * to a hot cue for it; the same request made here while handling it is its echo.
   */
  during: 0,
};
