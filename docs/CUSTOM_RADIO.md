# Custom radio stations

[Back to README](../README.md) · [Settings](SETTINGS.md)

Replace in-game radio stations with your own music playlists without modifying
`audio.rpf` or committing any copyrighted game files, decryption keys, or audio.

## How it works

At runtime (when `VICTORY_CUSTOM_RADIO=1` is set), VIctory-xmem:

1. Watches uncompressed `ADAT` container reads from `audio.rpf` via DirectStorage
   and records each stereo stream's 32-bit hex `adat_id` (`+0x1c`) and `512 KiB`
   block count (`blocks`).
2. When `xapu.dll` activates a stereo 48 kHz Opus stream, matches its initial
   Opus packet bytes against recent `ADAT` reads to identify which `adat_id` is
   playing.
3. If that `adat_id` is mapped in `local/custom_radio/stations.toml`, substitutes
   decoded 48 kHz stereo `f32` PCM from your local `.opus` (via `opus-pure`) or
   `.wav` tracks instead of the original broadcast.

All user audio, `stations.toml`, `station-presets.toml`, and `run.conf` stay
under git-ignored paths (`local/` and `run.conf`) so your fork remains safe to
publish on GitHub.

## Prerequisites

For batch import and automatic conversion from `.mp3`, `.flac`, `.ogg`, `.m4a`,
`.aac`, `.wav`, or `.m3u`/`.m3u8` playlists:

- `ffmpeg` (with `libopus` support; required for `tools/custom-radio.sh`)
- `python3`

## Quick start (mass import)

1. Import a single track, a whole music directory (recursive), or a `.m3u`
   playlist into compact 48 kHz stereo `.opus` files:

```sh
./tools/custom-radio.sh import ~/Music/MyRadioFolder --shuffle --normalize
```

Multiple paths can be combined in one command:

```sh
./tools/custom-radio.sh import ~/Music/track1.mp3 ~/Music/AlbumFolder ~/Playlists/drive.m3u \
  --station custom_1 --shuffle --normalize
```

 Useful `import` options:

| Option | Purpose |
|---|---|
| `--station <name>` | Target station in `local/custom_radio/stations.toml` (default: `custom_1`) |
| `--preset "<Name>"` | Use ADAT IDs from a named entry in `local/custom_radio/station-presets.toml` |
| `--format opus\|wav` | Output format (`opus` @ 192 kbps default; `wav` for uncompressed 48 kHz stereo `f32`) |
| `--bitrate 192k` | Target Opus bitrate |
| `--normalize` | Apply EBU R128 loudness normalization (`loudnorm=I=-14:TP=-1.5:LRA=11`) |
| `--shuffle` / `--no-shuffle` | Randomize or keep numbered playlist order |
| `--clear` | Replace existing tracks in the target station folder before importing |
| `--adat 0x...` / `--all` | Bind specific ADAT ID(s), or `*` to override all stereo ADAT streams |

2. Rebuild if you have not built with custom radio support yet:

```sh
./build.sh
```

3. Play via `./run.sh play`. `tools/custom-radio.sh import` automatically sets
   `VICTORY_CUSTOM_RADIO=1` in `run.conf`.

## Mapping specific stations (replace only stations you dislike)

`ADAT` headers inside `audio.rpf` store a 32-bit hex identifier (`0x........`)
rather than human-readable station titles—the plaintext station tables live
inside encrypted archives (`RPF9`). Because VIctory-xmem does not bundle RPF9
keys or extracted game tables, you map stations cleanly using either live log
scanning or shareable preset files.

### Option A: Scan your session log and bind an ID

1. Launch the game with `VICTORY_CUSTOM_RADIO=1`, get into a vehicle, switch to
   **one** station you want to replace, stay on it for 3–5 seconds, then close
   or check the log.
2. Inspect detected stereo ADAT streams:

```sh
./tools/custom-radio.sh scan
```

Longer multi-block streams (`blocks >= 3`, shown by default) are radio broadcasts;
shorter 1–2 block stereo streams (`--all`) are usually ambient loops or UI
stingers.

3. Bind the most recent radio ADAT stream (or explicit hex IDs) to your custom
   playlist station:

```sh
./tools/custom-radio.sh bind custom_1 --last --shuffle
# or explicit ID(s):
./tools/custom-radio.sh bind custom_1 0xc8402a6b
```

To keep non-target stations vanilla, remove unwanted IDs with `unbind`:

```sh
./tools/custom-radio.sh unbind custom_1 0xa2077124
```

### Option B: Interactive station naming & presets (`station-presets.toml`)

1. Initialize an unmapped catalog of named radio slots in
   `local/custom_radio/station-presets.toml`:

```sh
./tools/custom-radio.sh presets init
```

2. Run interactive calibration while switching stations in-game (or press Enter
   after waiting 3–5 seconds on each station):

```sh
./tools/custom-radio.sh calibrate
```

3. Or save a known custom station binding under its real station name:

```sh
./tools/custom-radio.sh presets save custom_1 --as "The Wipe"
```

Once named in `station-presets.toml`, anyone can mass-import directly onto a
named station or export/share ID-only maps:

```sh
./tools/custom-radio.sh import ~/Music/Rock --preset "V-Rock" --shuffle
./tools/custom-radio.sh presets export my-station-map.toml
./tools/custom-radio.sh presets import community-station-map.toml
```

## Multiple custom stations

Create separate playlists under different `--station` names, each mapped to its
own ADAT ID(s) in `local/custom_radio/stations.toml`:

```toml
[[station]]
name = "rock_override"
folder = "rock_override"
shuffle = true
adat_ids = ["0xc8402a6b"]

[[station]]
name = "synthwave"
folder = "synthwave"
shuffle = false
adat_ids = ["0xb1529cbf"]
```

Any folder containing valid `.opus` or `.wav` tracks loads automatically. WAV
files at other sample rates (such as 44.1 kHz) or PCM bit depths (16-bit, 24-bit,
32-bit float) are converted/resampled cleanly on the fly.

## Navidrome / OpenSubsonic streaming & `F7` Music Player HUD

If you host your own music library with **Navidrome** (or any OpenSubsonic /
Subsonic-compatible server, e.g. behind Symfonium), you can browse your
playlists, starred tracks, and recent albums inside the game and stream tracks
directly through GTA's radio audio pipeline:

1. Link your Navidrome server (saved as a salted MD5 token with `chmod 600` in
   git-ignored `local/custom_radio/navidrome.toml`—never plaintext passwords):

```sh
./tools/custom-radio.sh navidrome setup
./tools/custom-radio.sh navidrome list
```

2. Optionally bind a Navidrome playlist straight onto a station (`navidrome_playlist`
   in `stations.toml`) so it plays automatically when tuned:

```sh
./tools/custom-radio.sh navidrome bind "Synthwave Mix" --station custom_1 --last --shuffle
```

3. Play via `./run.sh play`. `run.sh` automatically runs
   `tools/custom-radio.sh bridge` in the background on Linux so tracks stream
   and pre-cache smoothly even when Wine runs inside `unshare -rnm`.

### In-game player controls (`F7` / `F8`)

- **`F7`**: Open/close the **Music Player** overlay—browse `[Local]` stations,
  `[Navidrome]` playlists, `[Starred]` favorites, and `[Album]`s, trigger
  Play/Pause, toggle Shuffle, refresh your Navidrome library, or jump directly to
  any song (`Up`/`Down` move, `Enter`/`Right` play or open, `Left`/`Backspace`
  go back, `F7`/`Esc` close).
- **`F8`** / **`Shift+F8`**: Skip immediately to the **next** / **previous** track
  without opening the player UI.

## On-screen "Now Playing" HUD

The game's built-in radio wheel continues to show the original slot's title/artist
from its internal metadata tables. To display the actual custom song being
played, `victory-gpu` renders a **Now Playing** overlay box while a mapped custom
radio station is actively streaming (hiding automatically when you leave the
vehicle, pause, or switch back to a vanilla station):

- Press **`F4`** in-game (without `Alt`) to toggle the Now Playing box on or off immediately.
- Configure `VICTORY_CUSTOM_RADIO_HUD` in `run.conf` or the `F1` menu (`Misc -> Custom radio now playing`):
  - `1` (default): stays visible while custom radio audio is actively playing.
  - `toast`: pops up for 6 seconds whenever you tune onto the station or a new track starts.
  - `0`: disabled.
- Reads `TITLE` and `ARTIST` metadata from Ogg `.opus` `OpusTags` when present, or falls back to a cleaned filename.
- Shows a **16-band live spectrum visualizer** (toggleable via `F7` -> `Spectrum Visualizer` or `VICTORY_CUSTOM_RADIO_VIS=0`).
- Automatically RMS-levels tracks down to game-radio headroom (`~-26 dBFS`), adjustable live from `0%` to `200%` (default `75%`) inside `F7` (`Radio Volume`) or `VICTORY_CUSTOM_RADIO_VOLUME`.

## Changing radio station icons / artwork

Replacing radio wheel artwork is **not implemented yet**. UI textures and radio
icons are loaded through `data/ttdb/ui/ttdb_ui.ttpf` and `textures.rpf` using
Xbox tiled layouts and BCPack compression (`crates/victory-formats` currently
supports decoding BCPack/tiled textures, not re-encoding them). Adding a texture
override later would require mapping the specific UI texture hash and encoding a
matching GPU/tiled surface.

## Environment variables

| Variable | Effect |
|---|---|
| `VICTORY_CUSTOM_RADIO=1` | Enables custom radio stream matching and replacement |
| `VICTORY_CUSTOM_RADIO_HUD=1\|toast\|0` | Controls the live Now Playing overlay (`F4` toggles in-game) |
| `VICTORY_CUSTOM_RADIO_VOLUME=75` | Radio volume % over `-26 dBFS` auto-leveled headroom (`0`–`200`, live in `F7`) |
| `VICTORY_CUSTOM_RADIO_VIS=1\|0` | Toggles the 16-band live spectrum visualizer in `F4` / `F7` |
| `VICTORY_CUSTOM_RADIO_DIR=<path>` | Uses `<path>` instead of `local/custom_radio/` |
| `VICTORY_CUSTOM_RADIO_ALL=1` | Overrides every stereo `ADAT` stream using the first station |
| `VICTORY_RADIO_PROBE=1` | Diagnostic logging for DirectStorage `audio.rpf` reads, XMA, and XAPU streams |

## GitHub publishing checklist (no DMCA assets)

- Keep music, `stations.toml`, `station-presets.toml`, and `run.conf` out of
  git (`local/` and `run.conf` are already in `.gitignore`).
- Never commit `.mp3`, `.opus`, `.wav`, `.rpf`, `.ttpf`, or encryption keys.
- Run checks before pushing:

```sh
cargo test -p xtask
cargo xtask policy --staged
```
