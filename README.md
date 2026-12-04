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

## Custom radio quick start

### Prerequisites for custom radio

- Standard [VIctory-xmem setup & build requirements](#build-and-update)
- `ffmpeg` (built with `libopus`) and `python3` for batch conversion via
  [tools/custom-radio.sh](tools/custom-radio.sh)

```sh
git clone https://github.com/SylveonaMx/VIctory-xmem-custom-radio.git
cd VIctory-xmem-custom-radio
./setup.sh          # or skip setup deps if Mesa/vkd3d/Wine are already ready
./build.sh
```

### 1. Mass-import custom songs

Point [tools/custom-radio.sh](tools/custom-radio.sh) at a folder of songs,
individual audio files, or `.m3u` / `.m3u8` playlists. It parallel-converts
everything to compact 48 kHz stereo Ogg `.opus` tracks (or uncompressed `.wav`
with `--format wav`), generates `local/custom_radio/stations.toml`, and sets
`VICTORY_CUSTOM_RADIO=1` in `run.conf`:

```sh
# Import an entire music folder recursively, shuffle tracks, and normalize volume:
./tools/custom-radio.sh import ~/Music/MyStation --shuffle --normalize

# Or combine albums, single tracks, and playlists into one custom station:
./tools/custom-radio.sh import ~/Music/track1.mp3 ~/Music/Album ~/Playlists/drive.m3u \
  --station custom_1 --shuffle --normalize
```

Supported input formats include `.mp3`, `.flac`, `.ogg`, `.opus`, `.m4a`,
`.aac`, `.wav`, `.wma`, `.aiff`, `.aif`, `.webm`, `.alac`, `.mka`, `.wv`, `.ape`,
and `.m3u` / `.m3u8`. Pass `--clear` when replacing all tracks in an existing
station folder instead of appending. Converted tracks land under
`local/custom_radio/<station>/` alongside `local/custom_radio/stations.toml`.

### 2. Pick which radio station to swap out

Inside `audio.rpf`, each audio container (`ADAT`) stores a 32-bit hex ID
(`0x........` at `+0x1c`) rather than plaintext radio names—the station title
tables live inside encrypted `RPF9` archives. To avoid bundling decryption keys
or extracted game tables, this fork identifies active radio `ADAT` streams live
when you tune them:

#### Option A: Swap the one station you dislike (keep the rest vanilla)

1. Import your tracks first (with no `--adat` bound yet, every in-game station
   stays vanilla while `custom_radio` logs active `ADAT` IDs).
2. Run `./run.sh play`, enter a vehicle, switch to **only the radio station you
   want to replace**, listen for 3–5 seconds, then exit.
3. Scan `local/run/last.log` for stereo `ADAT` streams (`blocks >= 3` filters
   for full radio broadcasts instead of short 1–2 block ambient/SFX loops):
   ```sh
   ./tools/custom-radio.sh scan
   ```
4. Bind that `ADAT` ID to your custom playlist (use `--last` right after tuning
   it, or pass the explicit `0x...` ID from `scan`):
   ```sh
   ./tools/custom-radio.sh bind custom_1 --last --shuffle
   # or: ./tools/custom-radio.sh bind custom_1 0xc8402a6b --replace --shuffle
   ```
   To stop overriding an extra station ID later, remove it with:
   ```sh
   ./tools/custom-radio.sh unbind custom_1 0xa2077124
   ```

#### Option B: Label stations by name & use presets

Initialize `local/custom_radio/station-presets.toml` with unmapped slots for
the game's stations, then tag `ADAT` IDs live while flipping channels in-game:

```sh
./tools/custom-radio.sh presets init
./tools/custom-radio.sh calibrate
```

Once labeled (or saved with `presets save custom_1 --as "Station Name"`), you
can mass-import straight onto a named preset or export/share your ID-only map
(no audio or keys):

```sh
./tools/custom-radio.sh import ~/Music/Rock --preset "V-Rock" --shuffle
./tools/custom-radio.sh presets export my-station-map.toml
./tools/custom-radio.sh presets import community-station-map.toml
```

#### Option C: Multiple custom stations (or override all stereo stations)

- Pass different `--station <name>` values (`--station synthwave`,
  `--station rock_fm`) and bind each to a different station `ADAT` ID in
  `local/custom_radio/stations.toml`.
- To override every stereo `ADAT` stream at once with your first playlist, pass
  `--all` on `import` or launch with `VICTORY_CUSTOM_RADIO_ALL=1`.

#### Option D: Connect Navidrome / OpenSubsonic & open the `F7` Music Player

If you run a self-hosted **Navidrome** / OpenSubsonic server (for example behind
Symfonium), link it once (`local/custom_radio/navidrome.toml`, git-ignored,
salted MD5 token only) and stream your playlists directly into the game:

```sh
./tools/custom-radio.sh navidrome setup
./tools/custom-radio.sh navidrome list
./tools/custom-radio.sh navidrome bind "My Playlist" --station custom_1 --shuffle
```

While playing (`./run.sh play`):
- Press **`F7`** to open the interactive **Music Player** overlay—browse local
  stations, Navidrome playlists, starred favorites, and albums, jump to any song,
  pause/resume, or toggle shuffle.
- Press **`F8`** / **`Shift+F8`** anytime to skip forward / back.
- Press **`F4`** to toggle the **Now Playing** HUD box (appears only while your
  custom radio is playing; configure `1` / `toast` / `0` via
  `VICTORY_CUSTOM_RADIO_HUD` in the `F1` menu).

### 3. How it works & current limitations

- **Audio leveling & Navidrome bridge ([custom_radio.rs](crates/victory-hle/src/modules/custom_radio.rs), [tools/custom-radio.sh](tools/custom-radio.sh)):**
  Records `audio.rpf` DirectStorage `ADAT` reads in [dstorage.rs](crates/victory-hle/src/modules/dstorage.rs),
  matches newly activated stereo `xapu.dll` Opus packets in [apu.rs](crates/victory-hle/src/modules/apu.rs)
  back to their `ADAT` ID, and streams 48 kHz stereo `f32` PCM from local
  `.opus` / `.wav` tracks or on-demand cached Navidrome `.opus` tracks (`run.sh`
  runs the host stream bridge automatically when `navidrome.toml` exists).
  Outputs are RMS-leveled cleanly to game-radio headroom and scaled by
  `VICTORY_CUSTOM_RADIO_VOLUME` (adjustable live inside `F7`) so songs sit
  underneath dialogue and SFX.
- **In-game Music Player, Now Playing & Visualizer ([panel.rs](crates/victory-gpu/src/host/panel.rs)):**
  Because GTA's native radio wheel reads encrypted internal metadata, VIctory
  renders an **`F7` Music Player** drawer and an **`F4` Now Playing** box
  with a **16-band live spectrum visualizer** (toggleable via `F7` or
  `VICTORY_CUSTOM_RADIO_VIS`) strictly while custom radio audio is active.
- **Radio wheel icons / station artwork:** Replacing station artwork is **not
  implemented yet**—icons are loaded from UI texture archives (`ttdb_ui.ttpf` /
  `textures.rpf`) using Xbox tiled GPU layouts and BCPack compression.
- **Full guide:** See [docs/CUSTOM_RADIO.md](docs/CUSTOM_RADIO.md) for all CLI
  flags, `stations.toml` syntax, environment toggles (`VICTORY_CUSTOM_RADIO`,
  `VICTORY_CUSTOM_RADIO_HUD`, `VICTORY_CUSTOM_RADIO_VOLUME`,
  `VICTORY_CUSTOM_RADIO_VIS`, `VICTORY_CUSTOM_RADIO_DIR`,
  `VICTORY_CUSTOM_RADIO_ALL`), and diagnostic logging (`VICTORY_RADIO_PROBE=1`).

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
| `VICTORY_FIDELITYFX_FRAMEGEN` | unset | AMD frame generation over FSR 4 (or FSR 3.1 fallback on RDNA 2/3) |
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
