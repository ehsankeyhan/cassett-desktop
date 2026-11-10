# Cassett Desktop

Tauri app for Cassett DJ and, later, the player. Requires the `cassett-iran` checkout beside this folder.

    npm install
    npm run tauri dev    # the app window (needs Rust)

## Stages

1. Audio prototype: same console in a native window, Rust engine for two decks, key lock and devices.
2. Offline DJ: system files, SQLite library, controllers.
3. Account and Cassett library: sign-in, browse, download.
4. Player: first on today's engine, then on the Rust one.
5. Packaging: auto-update, Apple and Windows signing.

## Status

Stage 1. The console's screens are the web app's own. Its sound is Rust: `src/rust-engine.ts` replaces `lib/dj/engine.ts` through a Vite alias and keeps the same API and control logic. It is generated: after the web engine changes, run `python3 tools/make-rust-engine.py`. In the app, `/api` calls and MIDI go through Rust too.

    npm run tauri dev
    cargo test --lib --release                         # in src-tauri: offline audio tests
    CASSETT_SELFTEST=1 src-tauri/target/debug/cassett-desktop   # debug build: drives the real console

The whole app reuses the web code: `src/App.tsx` routes to the pages in `app/(app)`, `src/next/` stands in for Next. Sign-in is required. Pages that run on the web's server get their data from its existing API routes (`src/server/`). `/user/*` has no such route, so it is not available.

Controllers: Rust acts on faders, knobs, the platter, Play, Cue, hot-cue jumps, loops, beat jumps, the headset button and the tempo fader on the MIDI thread, before the page hears of them (`src-tauri/src/desk.rs`); the page handles the same message afterwards for the screen and everything else. Each request from the page says which controller message it had seen (`src/hardware.ts`), so an older picture of a control does not undo a move on the hardware.

Downloads: `src-tauri/src/downloads.rs`, with `src/downloads/` replacing the web's IndexedDB hooks. Notifications come from the web's INBOX route, the one its Android app pulls (`src/downloads/inbox.ts`).

## Licence warning

Key lock uses Rubber Band, which is GPL or commercial. Buy the commercial licence before giving any build to anyone, testers included.

ASIO (Windows) is built from Steinberg's ASIO SDK, which is GPLv3 or Steinberg's own licence: sign Steinberg's ASIO licensing agreement before giving a Windows build to anyone.
