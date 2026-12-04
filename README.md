# VIctory-xmem — Custom Radio Fork

Custom radio fork of [lobomfz/VIctory-xmem](https://github.com/lobomfz/VIctory-xmem)
([VIctory](https://github.com/Marvisak/VIctory) on Linux with an AMD card), adding
**non-destructive runtime custom radio stations** so you can swap out any in-game
radio station for your own music playlists without modifying `audio.rpf` or
including copyrighted game assets, keys, or audio in git.

> This repository contains source code and tooling only. Supply your own
> lawfully obtained copy of the game and your own audio tracks (local playlists,
> `stations.toml`, `station-presets.toml`, and `run.conf` stay git-ignored under
> `local/`).

## Clone & build

**Prerequisites:** Standard [VIctory-xmem setup & build requirements](#build-and-update), plus `ffmpeg` (with `libopus`) and `python3` for [tools/custom-radio.sh](tools/custom-radio.sh).

```sh
git clone https://github.com/SylveonaMx/VIctory-xmem-custom-radio.git
cd VIctory-xmem-custom-radio
./setup.sh          # or skip setup deps if Mesa/vkd3d/Wine are already ready
./build.sh
```

---

## 1. Swap out an in-game radio station

Inside `audio.rpf`, each audio stream container (`ADAT`) is tagged with a 32-bit
hex ID (`0x........` at `+0x1c`) rather than a plaintext station name (the
title tables live inside encrypted `RPF9` archives). Clean dumps of the same
`Xbox v1.0.2.1` build share the exact same `ADAT` hex IDs, so once you identify
a station's ID(s), you can replace **only** what you don't want to listen to and
keep everything else vanilla.

### Swap one station you dislike (`scan` + `bind`)

1. Set up a music source in [Section 2](#2-custom-ui-in-game-player--live-visualizer)
   (Navidrome or local `import`) so `VICTORY_CUSTOM_RADIO=1` is active when `audio.rpf` streams are scanned.
2. Start the game once (`./run.sh play`), get into a vehicle, tune to **only the
   radio station you want to replace**, listen for 3–5 seconds, then exit.
3. Scan `local/run/last.log` (`blocks >= 3` highlights radio broadcasts and hides
   short 1–2 block ambient/SFX loops; large `blocks >= 30` IDs are continuous
   station mixes, while `4–9` block IDs are individual songs/segments):
   ```sh
   ./tools/custom-radio.sh scan
   ```
4. Bind that `ADAT` ID to your custom station (`--last` grabs the most recent
   radio `ADAT` ID, or pass an explicit `0x...` hex ID):
   ```sh
   ./tools/custom-radio.sh bind custom_1 --last --shuffle
   # or explicit hex ID:
   ./tools/custom-radio.sh bind custom_1 0xc8402a6b --replace --shuffle
   ```
5. Remove unwanted IDs anytime with `unbind`:
   ```sh
   ./tools/custom-radio.sh unbind custom_1 0xa2077124
   ```

### Label station names & share presets (`calibrate` + `presets`)

Initialize `local/custom_radio/station-presets.toml` with the game's 24 station
slots and label `ADAT` IDs live as you flip channels in-game:

```sh
./tools/custom-radio.sh presets init
./tools/custom-radio.sh calibrate
```

Save, share (ID maps only—zero audio or keys), or import straight onto a named
preset:

```sh
./tools/custom-radio.sh presets save custom_1 --as "The Wipe"
./tools/custom-radio.sh presets export my-station-map.toml
./tools/custom-radio.sh presets import community-station-map.toml
./tools/custom-radio.sh import ~/Music/MyMix --preset "The Wipe" --shuffle
```

### Swap multiple stations (or all stations)

- Pass distinct `--station <name>` flags (`--station synthwave`,
  `--station rock_fm`) and bind each to different `ADAT` IDs in
  `local/custom_radio/stations.toml`.
- To override **every** stereo `ADAT` stream at once with your primary playlist,
  pass `--all` on `import` or launch with `VICTORY_CUSTOM_RADIO_ALL=1`.

---

## 2. Custom UI, in-game player & live visualizer

VIctory renders a built-in Symfonium-style **Music Player (`F7` / `View + D-Pad Down`)**,
an active-only **Now Playing (`F4`)** box, a **16-band live spectrum
visualizer**, **auto-leveled volume scaling** (`-15 dBFS` headroom + soft-knee
limiter + live volume slider so songs sit clearly above car engines without
overpowering dialogue), and **zero-interference controller controls**:

| Keyboard / Controller | Action |
|---|---|
| **`F7`** / **`View + D-Pad Down`** | Open/close the **Music Player** overlay (`View` = Xbox View / PS Share or Touchpad click; leaves face buttons `A`/`B`/`X`/`Y`, sticks, and triggers completely untouched in gameplay) |
| **Inside Player (controller)** | **`D-Pad` / `L-Stick`**: Move / Vol (`±5%`)   •   **`A`**: Play/Open   •   **`B`**: Back/Close   •   **`Start`**: Close   •   **`X`**: Pause   •   **`Y`**: Shuffle   •   **`LB`/`RB`**: Prev/Next *(game inputs fully suppressed while open)* |
| **`F8`** / **`Shift+F8`** · **`View + RB`** / **`View + LB`** *(or **`View + D-Pad Right/Left`**)* | Skip **Next** / **Previous** track even while driving (keeps steering, throttle, and face buttons untouched) |
| **`F4`** · **`View + D-Pad Up`** | Toggle the **Now Playing** box + 16-band spectrum bars (appears **only** while tuned to a custom radio station) |
| `VICTORY_CUSTOM_RADIO_HUD` | `1` (while tuned, default), `toast` (6 s on tune/track change), or `0` (also live in `F1` menu) |
| `VICTORY_CUSTOM_RADIO_VOLUME` | Default `100` (`%` over `-15 dBFS` headroom with soft limiter, `0`–`200`, live in `F7` / `F1`) |
| `VICTORY_CUSTOM_RADIO_VIS` | `1` (on, default) or `0` (off) for the 16-band spectrum bars |
| `VICTORY_CUSTOM_RADIO_PAD` | `1` (on when radio enabled) or `0` (off) for controller shortcuts & player navigation |

### Option 1: Navidrome / self-hosted music (`OpenSubsonic`, recommended)

If you host your own library with **Navidrome** (or any OpenSubsonic server used
behind Symfonium), link it once (`local/custom_radio/navidrome.toml`,
git-ignored, saved `chmod 600` as a salted MD5 token—never a plaintext
password):

```sh
./tools/custom-radio.sh navidrome setup https://your-navidrome-url/ --insecure
./tools/custom-radio.sh navidrome list
# Optional: bind a Navidrome playlist straight to your mapped radio station:
./tools/custom-radio.sh navidrome bind "My Playlist" --station custom_1 --shuffle
```
*(Omit `--insecure` if your server has a standard public TLS certificate.)*

When you launch with `./run.sh play`:
- `run.sh` automatically runs the Linux Navidrome bridge in the background
  (working cleanly even under Wine's `unshare -rnm` network isolation).
- Press **`F7`** in-game to browse your synced Navidrome **Playlists**, **Starred
  Favorites**, and **Albums**, pick any song, and pre-cache look-ahead tracks
  as 48 kHz `.opus` with embedded `title` / `artist` tags.

### Option 2: Locally downloaded music (`.mp3`, `.flac`, `.m3u`, etc.)

Mass-import a folder recursively, individual files, or `.m3u` / `.m3u8`
playlists. [tools/custom-radio.sh](tools/custom-radio.sh) converts them in
parallel to compact 48 kHz `.opus` tracks (or `.wav` with `--format wav`),
writes `local/custom_radio/stations.toml`, enables `VICTORY_CUSTOM_RADIO=1`, and
lists them under `[Local]` inside the **`F7` Music Player**:

```sh
# Import a folder recursively with shuffle and EBU R128 loudness normalization:
./tools/custom-radio.sh import ~/Music/MyStation --shuffle --normalize

# Mix albums, tracks, and playlists into one station (--clear replaces old tracks):
./tools/custom-radio.sh import ~/Music/track1.mp3 ~/Music/Album ~/Playlists/drive.m3u \
  --station custom_1 --shuffle --normalize
```

Supported inputs: `.mp3`, `.flac`, `.ogg`, `.opus`, `.m4a`, `.aac`, `.wav`,
`.wma`, `.aiff`, `.aif`, `.webm`, `.alac`, `.mka`, `.wv`, `.ape`, `.m3u`, `.m3u8`.

---

### How it works & current limitations

- **Audio & bridge ([custom_radio.rs](crates/victory-hle/src/modules/custom_radio.rs), [dstorage.rs](crates/victory-hle/src/modules/dstorage.rs), [apu.rs](crates/victory-hle/src/modules/apu.rs)):**
  Tracks uncompressed stereo `ADAT` DirectStorage reads from `audio.rpf`,
  matches active `xapu.dll` Opus streams by packet slice, streams 48 kHz `.opus`
  (via `opus-pure`) / `.wav` or Navidrome cached `.opus`, RMS-levels PCM to game
  radio headroom, and publishes 16 Goertzel spectrum bands. `audio.rpf` stays
  untouched.
- **UI overlay ([panel.rs](crates/victory-gpu/src/host/panel.rs), [radio.rs](crates/victory-core/src/radio.rs)):**
  GTA's native radio wheel still renders its internal encrypted track text
  underneath; VIctory renders the **`F7` Music Player**, **`F4` Now Playing**,
  and **spectrum visualizer** directly in the overlay while active.
- **Radio wheel icons / artwork:** Replacing station icons is **not implemented
  yet** (`ttdb_ui.ttpf` / `textures.rpf` use Xbox tiled GPU layouts and BCPack
  compression).
- **Full reference:** See [docs/CUSTOM_RADIO.md](docs/CUSTOM_RADIO.md) for all CLI
  options, `stations.toml` schema, `VICTORY_CUSTOM_RADIO_DIR`, and
  `VICTORY_RADIO_PROBE=1`.

---

## Upstream VIctory-xmem quick start

[VIctory](https://github.com/Marvisak/VIctory) on Linux with an AMD card.
A patched RADV maps the title's memory straight into the GPU, the way the
console shares it, so nothing is copied back and forth every frame.

```sh
./setup.sh
./run.sh shaders
./run.sh play
```

- The first run asks for your game folder and writes `run.conf`. You can instead
  set `GAME=/path/to/your/dump` in it.
- The first `play` opens the game once to learn its pipelines: it presses
  Enter by itself, closes, prepares them all and opens again. Leave it alone
  until then: several minutes and roughly 8 GiB of cache (empirical). If
  interrupted, run `play` again to resume.
- With `VICTORY_WARM=0`, the game opens at once and builds pipelines at first
  use: missing geometry and stutter at first, improving as the cache fills.

## Requirements

Linux and an AMD GPU. `setup.sh` names missing tools and Mesas dependencies.
The full tool and `pkg-config` lists are in [docs/BUILD.md](docs/BUILD.md).

`wine` is required when Proton is not used. Proton is auto-detected unless
`USE_SYSTEM_WINE=1`; `PROTON=` overrides the detection.

## Build and update

`setup.sh` fetches and builds Mesa, vkd3d-proton, a patched Wine server (unless
Proton is used), the Windows SDK and VIctory itself. `./setup.sh fsr4` is the
optional FSR 4 step. `build.sh` builds the Windows target; `update.sh` merges
the latest `origin/main` and rebuilds. Before merging, it backs up the title's
saves and settings to `saves-backup/` in this checkout, keeping the newest 10
per data directory.

See [docs/BUILD.md](docs/BUILD.md) for versions, required packages and the
single-step rebuild commands.

## Running

| Command | Effect |
|---|---|
| `./run.sh shaders` | Translates every shader in `shaders.rpf` into the shader cache |
| `./run.sh warm` | Prepares pipelines |
| `./run.sh play` | Runs the game, preparing pipelines first unless `VICTORY_WARM=0` |

The launcher warns when GPU-accessible memory (GTT) is below 10240 MiB.
`KEEP_FREE` leaves 8192 MiB of RAM to the system by default, or 2048 MiB on
hosts with 18 GiB or less. Below 12288 MiB available for the game, it may swap
and stutter. A `systemd-inhibit sleep:idle` lock is held while the game runs.

### 16 GB of RAM

The title allocates a fixed amount of memory at start: about 12 GB on Series X
and 7.8 GB on Series S, the same on every preset. Here it is pinned RAM unless
it is paged to the card, so presets lower detail and card memory but not this.
It fits in 16 GB, but tightly:

- Raise the GPU's memory limit: `amdgpu.gttsize=11264 ttm.pages_limit=3145728`
  on the kernel command line (the launcher warns below 10240 MiB).
- Close what you can. Browsers and launchers come out of the same RAM.
- **Series S is the more stable choice**: it fits with room to spare. It uses
  the title's own upscaler and 1920x1080 output by default. Larger outputs stop
  it while it starts, and render scales above 2/3 once gameplay starts.
- **Series X needs `VICTORY_TILE_HEAP_MB=3977`.** Its streaming heap is
  6236 MiB against Series S's 3977 MiB, and the title fills it once the world
  loads. With Series S's size Series X fits, but it is still tighter and slower
  than Series S, and it may stream more than the smaller heap holds. It is the
  only profile with FSR 4 output and frame generation.
- Frame generation and ray tracing add to memory use: turn them off first when
  it is too tight.

## Configuration

Put settings in `run.conf`, or after the mode:

```sh
./run.sh play VICTORY_PRESET=medium
```

> **`VICTORY_*` variables set before `./run.sh` are cleared.** Put them after the
> mode instead.

Precedence, from lowest to highest:

1. Preset files
2. `run.conf`
3. `NAME=value` arguments after the mode

`F1` opens the in-game menu. It is on by default; `VICTORY_MENU=0` disables it.
In it, `F10` saves and restarts the game.
The menu edits `run.conf` directly, keeps comments and unknown lines, and saves
at once. Changes apply at the next start, except `VICTORY_PANEL`, which applies
immediately. Choosing a preset writes its name and clears explicit overrides
for the settings it owns; preset values are not copied into the file. An
existing `local/menu.conf` is migrated once, with a backup at
`local/run.conf.before-menu`.

> Settings without an explicit choices list only cycle `0|1` in the menu,
> including numeric ones. Edit `run.conf` for other values.

### Common settings

| Setting | Default | Effect |
|---|---|---|
| `CONSOLE` | `series-x` | `series-x` or `series-s` |
| `VICTORY_PRESET` | unset | `potato`, `low`, `medium`, `high`, `ultra` |
| `VICTORY_OUTPUT` | `2560x1440` | Output size; with FSR 4, 3840x2160 unless set; Series S: 1920x1080 unless set, and no larger ([#66](https://github.com/lobomfz/VIctory-xmem/issues/66)) |
| `VICTORY_FULLSCREEN` | unset | `1`: borderless fullscreen |
| `VICTORY_FRAME_INTERVAL_MS` | unset | 16.667 is 60 fps, 33.333 is 30 fps, 0 is no wait |
| `VICTORY_FSR_4K` | unset | FSR 4 (or FSR 3.1 fallback on RDNA 2/3) to the output size; requires `CONSOLE=series-x` and `./setup.sh fsr4` |
| `VICTORY_FIDELITYFX_FRAMEGEN` | unset | AMD frame generation over FSR 4 (or FSR 3.1 fallback on RDNA 2/3); `4`: experimental ML frame generation (FSR FG 4.x from the driver, direct path only; RDNA 4, run `./setup.sh win11` once for a Windows 11 prefix, and an amdxc64.dll shim with MLFG support from GE-Proton 11, Proton-EM 10.0-33+ or proton-cachyos (`./setup.sh fsr4` picks it); without it, falls back to the built-in 3.x generator on the direct path, never the proxy) |
| `VICTORY_BVH_BUILDER` | `1` | `0`: no ray tracing |
| `VICTORY_CARD_PULL` | unset | `0`: CPU reads GPU memory; `1`: GPU copies; unset auto |
| `VICTORY_PANEL` | `full` | `full`, `compact`, `fps`, `off`; `F3` hides, `Shift+F3` steps |
| `VICTORY_LOG` | `info` | `info`, `warn`, `error`, `off` |
| `VICTORY_KBM_PC` | unset | `1`: PC-style keyboard and mouse |
| `VICTORY_DUALSENSE` | unset | `1`: DualSense light bar, triggers and haptics |
| `VICTORY_DUALSHOCK` | unset | `1`: DualShock 4 light bar only |
| `VICTORY_WARM` | unset | `0`: no pipeline preparation |
| `VICTORY_CUSTOM_RADIO` | unset | `1`: replaces mapped in-game radio `ADAT` streams with local `.opus`/`.wav` playlists ([docs/CUSTOM_RADIO.md](docs/CUSTOM_RADIO.md)) |
| `KEEP_FREE` | `8192` | MiB of RAM left to the system; 2048 on hosts with 18 GiB or less |

The full reference, including ranges, defaults and diagnostics-only switches, is
in [docs/SETTINGS.md](docs/SETTINGS.md). `run.conf.default` is the source for
the menu: its sections, names and descriptions.

## Presets

Preset files are in `presets/`. Select one with `VICTORY_PRESET` or in the `F1`
menu. Individual settings override it. Presets do not set the output resolution.

| Preset | Intended hardware | Ray tracing | FSR 4 |
|---|---|---|---|
| `potato` | 8 GB cards, slow CPUs | off | performance |
| `low` | 8-12 GB cards | off | performance |
| `medium` | 12-16 GB cards | off | balanced |
| `high` | 16 GB cards | off | quality |
| `ultra` | 16 GB+ cards | on | quality |

Every preset sets `VICTORY_FSR_4K`, which requires `CONSOLE=series-x` and
`./setup.sh fsr4`. Exact values are in the preset files.

Measured on a 16 GB AMD GPU, 8-core AMD CPU, 32 GB RAM at 1080p, runs of 3-5
minutes (empirical):

| Preset | Avg FPS | Median | Min 5 s |
|---|---:|---:|---:|
| potato | 45.0 | 45.0 | 15.7 |
| low | 39.5 | 40.9 | 23.2 |
| medium | 35.8 | 36.1 | 14.9 |
| high | 34.8 | 34.8 | 21.2 |
| ultra | 28.5 | 27.4 | 15.8 |

The route and sample count varied. "Min 5 s" is the worst 5-second window, not a
per-frame 1% low.

## Controls

A controller works, as does the keyboard while the window has focus.

| Keys | Controller |
|---|---|
| W/A/S/D, I/J/K/L | Left stick, right stick |
| Arrows | D-pad |
| Enter, Backspace, X, Y | A, B, X, Y |
| Q/E, Z/C | Shoulders, triggers |
| F/H | Stick clicks |
| Esc, Tab | Menu, View |

`VICTORY_KBM_PC=1` adds a PC-style keyboard and mouse layout. The full layout,
mouse-lock keys, DualSense/DualShock details and controller settings are in
[docs/CONTROLS.md](docs/CONTROLS.md).

## Benchmark

```sh
./run.sh play VICTORY_BENCH=rt
./run.sh play VICTORY_BENCH=nort
```

`rt` runs with ray tracing on, `nort` with it off. `VICTORY_BENCH_MINUTES` sets
the length: 1 to 240, default 5. The run uses Series X, FSR 4 Quality to
3840x2160, no frame generation, intro skipped and the full panel.
The `F1` menu's benchmark rows start the same run.

Enter (and the first controller's A) is pressed once a second from 5 to 65
seconds. The game closes after the requested time. For runs of 2 minutes or
more, stats leave out the first 60 seconds.

`screenshot.png`, `bench_stats.txt` and `bench_results.txt` are saved under
`local/benchmark/<date>-rt|nort/`. Reported figures are average, slowest and
quickest whole second, 1% low, peak video memory and working set; no frame-time
log is made. The game restarts with your settings; a crash also writes results
and restarts. Uploading to the [PortWatch](https://portwatch-vi.xyz/lab/#report)
form is manual.

## Diagnostics and development

Build the diagnostics profile with `PROFILE=diag ./build.sh`. Page sampling, RT
timestamps, capture/replay, shader optimization switches and the Xbox frame
comparison are documented in
[docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md).

`tools/session-fps.sh [log] [min-draws]` summarizes in-world `stats: frame`
samples. For custom radio details, see [docs/CUSTOM_RADIO.md](docs/CUSTOM_RADIO.md).

## Troubleshooting: Wine crashes and freezes

A crash in `ntdll.dll` (`RtlWakeAddressSingle`, a read near null) or a random
freeze, minutes or hours in, points to a known Wine wait-on-address race. It is
fixed by Wine commit `81e52628b` (2026-10-14). `tools/wake-race.sh` tests
whether your Wine or Proton has the fix.

## Patches

Changes to Mesa, vkd3d-proton and Wine are in `patches/`. Edit under
`deps/<name>`, rebuild with `./setup.sh <name>`, and save with
`tools/patch.sh <name>`.

## Repacks and third-party distributions

This project does not collaborate with, endorse or support repacks that include
proprietary code, assets, keys or cracks. Such a package is not this project,
and problems it causes are out of scope. Do not ask for, link to or distribute
them.

If you share a build, share this repository's source only and let each user
supply their own copy. Do not put proprietary files in a release archive.

## Credits

[VIctory](https://github.com/Marvisak/VIctory) by Marvisak and contributors,
through [avatarmanz](https://github.com/avatarmanz/VIctory-7900XTX),
[fxceless](https://github.com/fxceless/victory-fork),
[DexNom](https://github.com/DexNom/VIctory),
[Belobug](https://github.com/Belobug/VIctory-Belobug-AMD),
[FQY55kai](https://github.com/FQY55kai/ZJOU-VICTORY),
[myokex](https://github.com/myokex/victory-amd),
[triippywhale](https://github.com/triippywhale/VIctory-7900XTX),
[trustno1-coder](https://github.com/trustno1-coder/VIctory-NVIDIA),
[PastiiJay](https://github.com/PastiiJay/klbf-lab), Geckomacabre,
cxy0072019-sketch and [gassy](https://codeberg.org/erry/coasting/src/branch/sex).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
