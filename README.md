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

The console, its engine and its controls are the web app's own files, unchanged. What the browser does with sound is Rust here: `src/audio/web-audio.ts` stands in for the browser's Web Audio (the nodes the engine makes, the decks' worklet, loading and decoding, recording, devices) and sends what is asked of it, in order, to the graph in `src-tauri/src/audio/graph.rs`. So a change to the web console comes here by itself; only a new kind of audio node needs work. `src/dj/desktop.tsx` adds what only the desktop has: the four stems, folders on this computer, downloads, analysis on the machine, dragging files in and out.

    npm run tauri dev
    cargo test --lib --release                         # in src-tauri: offline audio tests
    CASSETT_SELFTEST=dj src-tauri/target/debug/cassett-desktop   # debug build: drives the real console
    CASSETT_SELFTEST=library CASSETT_SELFTEST_FOLDER=/a/folder/of/songs CASSETT_SELFTEST_STEMS=1 …   # folders, analysis, stems

The whole app reuses the web code: `src/App.tsx` routes to the pages in `app/(app)`, `src/next/` stands in for Next. Sign-in is required. Pages that run on the web's server get their data from its existing API routes (`src/server/`). `/user/*` has no such route, so it is not available.

Controllers: Rust acts on faders, knobs, the platter, Play, Cue, hot-cue jumps, loops, beat jumps, the headset button and the tempo fader on the MIDI thread, before the page hears of them (`src-tauri/src/desk.rs`); the page handles the same message afterwards for the screen and everything else. Each request from the page says which controller message it had seen (`src/audio/hardware.ts`), so an older picture of a control does not undo a move on the hardware.

Downloads: `src-tauri/src/downloads.rs`, with `src/downloads/` replacing the web's IndexedDB hooks. Notifications come from the web's INBOX route, the one its Android app pulls (`src/downloads/inbox.ts`).

## Linux

One AppImage, built on Ubuntu 22.04 so that it runs on every newer system; the release workflow opens it on Debian 12, Debian 13 and Fedora before it is kept. Stems run on the processor there.

## Licence warning

Key lock uses Rubber Band, which is GPL or commercial. Buy the commercial licence before giving any build to anyone, testers included.

ASIO (Windows) is built from Steinberg's ASIO SDK, which is GPLv3 or Steinberg's own licence: sign Steinberg's ASIO licensing agreement before giving a Windows build to anyone.
