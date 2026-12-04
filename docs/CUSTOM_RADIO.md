# Custom radio stations

[Back to README](../README.md) · [Settings](SETTINGS.md)

Replace in-game radio stations with your own music playlists—and control them from
an in-game Symfonium-style **Music Player (`F7`)** with a **Now Playing (`F4`)**
box and **16-band spectrum visualizer**—without modifying `audio.rpf` or
committing copyrighted game files, decryption keys, or audio.

All user audio, `navidrome.toml`, `stations.toml`, `station-presets.toml`, and
`run.conf` stay under git-ignored paths (`local/` and `run.conf`) so your fork
remains safe to publish on GitHub.

---

## 1. Swap out an in-game radio station

### How ADAT station mapping works

At runtime (when `VICTORY_CUSTOM_RADIO=1` is set), VIctory-xmem:

1. Watches uncompressed `ADAT` container reads from `audio.rpf` via DirectStorage
   and records each stereo stream's 32-bit hex `adat_id` (`+0x1c`) and `512 KiB`
   block count (`blocks`). Clean dumps of the same `Xbox v1.0.2.1` build share
   the exact same `ADAT` hex IDs.
2. When `xapu.dll` activates a stereo 48 kHz Opus stream, matches its initial
   Opus packet bytes against recent `ADAT` reads to identify which `adat_id` is
   playing.
3. If that `adat_id` is mapped in `local/custom_radio/stations.toml`, substitutes
   RMS-leveled 48 kHz stereo `f32` PCM from your Navidrome cache or local
   `.opus` (via `opus-pure`) / `.wav` tracks instead of the original broadcast.

> Because `ADAT` headers store a 32-bit hex ID (`0x........`) rather than
> plaintext station titles (which live inside encrypted `RPF9` archives), you map
> specific stations using live log scanning or shareable ID-only presets—so you
> replace **only** the station(s) you want and leave the rest vanilla.

### Option A: Scan your session log and bind an ID

1. Configure your music source first in [Section 2](#2-custom-ui-in-game-player--live-visualizer)
   (Navidrome or local `import`) so `VICTORY_CUSTOM_RADIO=1` is active when `audio.rpf` streams are scanned.
2. Launch the game (`./run.sh play`), get into a vehicle, switch to **only** the
   station you want to replace, listen for 3–5 seconds, then exit.
3. Inspect detected stereo ADAT streams in `local/run/last.log`:

```sh
./tools/custom-radio.sh scan
```

Longer multi-block streams (`blocks >= 3`, shown by default) are radio
broadcasts (`blocks >= 30` continuous station mixes, `4–9` individual songs);
shorter 1–2 block stereo streams (`--all`) are usually ambient loops or UI
stingers.

4. Bind the most recent radio `ADAT` ID (or explicit hex IDs) to your custom
   station:

```sh
./tools/custom-radio.sh bind custom_1 --last --shuffle
# or explicit hex ID(s) (--replace clears old IDs on custom_1):
./tools/custom-radio.sh bind custom_1 0xc8402a6b --replace --shuffle
```

To keep non-target stations vanilla, remove unwanted IDs anytime with `unbind`:

```sh
./tools/custom-radio.sh unbind custom_1 0xa2077124
```

### Option B: Interactive station naming & presets (`station-presets.toml`)

1. Initialize an unmapped catalog of named radio slots in
   `local/custom_radio/station-presets.toml`:

```sh
./tools/custom-radio.sh presets init
```

2. Run interactive calibration while switching stations in-game (press Enter
   after waiting 3–5 seconds on each station):

```sh
./tools/custom-radio.sh calibrate
```

3. Or save a known custom station binding under its real station name:

```sh
./tools/custom-radio.sh presets save custom_1 --as "The Wipe"
```

Once named in `station-presets.toml`, anyone can bind or import straight onto a
named station and share ID-only maps:

```sh
./tools/custom-radio.sh presets export my-station-map.toml
./tools/custom-radio.sh presets import community-station-map.toml
./tools/custom-radio.sh import ~/Music/Rock --preset "V-Rock" --shuffle
```

### Multiple custom stations (or override all stations)

Create separate playlists under distinct `--station` names, each mapped to its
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

Or launch with `VICTORY_CUSTOM_RADIO_ALL=1` (or `--all` on `import`) to override
every stereo `ADAT` stream at once using your first station.

---

## 2. Custom UI, in-game player & live visualizer

VIctory renders an in-game Symfonium-style **Music Player (`F7` / `View + D-Pad Down`)**,
an active-only **Now Playing (`F4`)** overlay box, a **16-band Goertzel
spectrum visualizer**, **RMS auto-leveling with soft limiting** (`-15 dBFS`
radio headroom + live `Radio Volume` slider `0%`–`200%`, default `100%`), and
**non-interfering controller shortcuts & navigation** so your music punches
cleanly over car engines and you never have to reach for a keyboard while
playing.

### Option 1: Navidrome / self-hosted music (`OpenSubsonic`, recommended)

If you host your own music library with **Navidrome** (or any OpenSubsonic /
Subsonic-compatible server, e.g. behind Symfonium), you can browse playlists,
starred favorites, and albums directly inside GTA and stream tracks through the
radio pipeline:

1. Link your Navidrome server (saved with `chmod 600` in git-ignored
   `local/custom_radio/navidrome.toml` as a salted MD5 token—never a plaintext
   password):

```sh
./tools/custom-radio.sh navidrome setup https://your-navidrome-url/ --insecure
./tools/custom-radio.sh navidrome list
```
*(Omit `--insecure` if your server uses a standard public TLS certificate.)*

2. Optionally bind a Navidrome playlist straight onto a station
   (`navidrome_playlist` in `stations.toml`) so it plays automatically when tuned:

```sh
./tools/custom-radio.sh navidrome bind "Synthwave Mix" --station custom_1 --shuffle
```

3. Play via `./run.sh play`. `run.sh` automatically runs
   `tools/custom-radio.sh bridge` in the background on Linux so tracks transcode,
   pre-cache look-ahead `.opus` files, and stream smoothly even when Wine runs
   inside `unshare -rnm`.

### Option 2: Locally downloaded music (`.mp3`, `.flac`, `.m3u`, etc.)

**Prerequisites:** `ffmpeg` (with `libopus` support) and `python3` for batch
conversion via `tools/custom-radio.sh`.

1. Import a single track, a whole music directory (recursive), or `.m3u`/`.m3u8`
   playlists into compact 48 kHz stereo `.opus` files:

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

Any folder containing valid `.opus` or `.wav` tracks loads automatically and
appears under **`[Local]`** in the **`F7` Music Player**. WAV files at other
sample rates (such as 44.1 kHz) or PCM bit depths (16-bit, 24-bit, 32-bit float)
are converted/resampled on the fly.

2. Rebuild if you have not built with custom radio support yet (`./build.sh`),
   then run `./run.sh play`. `tools/custom-radio.sh import` automatically sets
   `VICTORY_CUSTOM_RADIO=1` in `run.conf`.

### In-game player (`F7` / `F8`), "Now Playing" (`F4`), visualizer & controller

The game's built-in radio wheel continues to show the original slot's encrypted
internal metadata. While a mapped custom radio station is actively streaming,
`victory-gpu` renders the live custom UI (hiding Now Playing automatically when
you leave the vehicle, pause, or switch back to a vanilla station):

- **`F7`**: Open/close the **Music Player** overlay—browse `[Navidrome]`
  playlists, `[Starred]` favorites, `[Album]`s, and `[Local]` stations, trigger
  Play/Pause, toggle Shuffle, refresh your Navidrome library, adjust live
  **`Radio Volume` (`0%`–`200%`)**, toggle **`Spectrum Visualizer`**, or jump
  directly to any song (`Up`/`Down` move, `Enter`/`Right` play or open,
  `Left`/`Backspace` go back, `F7`/`Esc` close).
- **`F8`** / **`Shift+F8`**: Skip immediately to the **next** / **previous** track
  without opening the player UI.
- **`F4`**: Toggle the **Now Playing** box (with live 16-band spectrum bars) on
  or off anytime.

#### Controller support (zero gameplay interference)

Works with Xbox controllers (`View`) and PlayStation DualSense / DualShock 4
(`Share`/`Create` or `Touchpad Click`):

- **While playing / driving (player closed):** `gameinput` holds `View` briefly
  (180 ms) so normal quick taps still switch GTA cameras and long holds still
  open GTA's Interaction Menu—while pressing a chord masks `View` and the chord
  button from GTA **and leaves all face buttons (`A`/`B`/`X`/`Y`), sticks, and
  triggers untouched**, so safe prompts (`Hold Y`), entering cars, steering, and
  throttle never conflict:
  - **`View + D-Pad Down`**: Open / close Music Player (row 0 toggles Play/Pause)
  - **`View + RB`** or **`View + D-Pad Right`**: Next track (no UI needed)
  - **`View + LB`** or **`View + D-Pad Left`**: Previous track (no UI needed)
  - **`View + D-Pad Up`**: Toggle Now Playing HUD (`F4`)
- **Inside Music Player (open):** All gamepad buttons, sticks, and triggers are
  safely masked from GTA (even holding the closing button until you let go, so
  you never exit a car, open the phone, or change camera):
  - **`D-Pad` / `Left Stick` Up/Down**: Scroll rows (`Left/Right` adjusts volume `±5%` or toggles options)
  - **`A` (`Cross`)**: Play / open playlist / toggle
  - **`B` (`Circle`)**: Back to playlists (or close from root); **`Start` (`Options`)**: always close
  - **`LB` / `RB`**: Prev / Next track   |   **`X`**: Play / Pause   |   **`Y`**: Shuffle

- **`VICTORY_CUSTOM_RADIO_HUD`**: Configure in `run.conf` or `F1` (`Misc -> Custom radio now playing`):
  - `1` (default): stays visible while custom radio audio is actively playing.
  - `toast`: pops up for 6 seconds whenever you tune onto the station or a new track starts.
  - `0`: disabled.
- Reads `TITLE` and `ARTIST` metadata from Ogg `.opus` `OpusTags` when present,
  or falls back to a cleaned filename.
- Configure `VICTORY_CUSTOM_RADIO_VOLUME=100` (`0`–`200`),
  `VICTORY_CUSTOM_RADIO_VIS=1` (`1`/`0`), and `VICTORY_CUSTOM_RADIO_PAD=1`
  (`1`/`0`) in `run.conf` or adjust live inside `F7` / `F1`.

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
| `VICTORY_CUSTOM_RADIO_VOLUME=100` | Radio volume % over `-15 dBFS` auto-leveled headroom with soft limiter (`0`–`200`, live in `F7`) |
| `VICTORY_CUSTOM_RADIO_VIS=1\|0` | Toggles the 16-band live spectrum visualizer in `F4` / `F7` |
| `VICTORY_CUSTOM_RADIO_PAD=1\|0` | Toggles non-interfering controller shortcuts & `F7` controller navigation (`View+...`) |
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
