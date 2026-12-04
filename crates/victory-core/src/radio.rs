//! Shared custom-radio Now Playing state, HUD toggle, library index, and
//! player-control mailbox between `victory-hle` and `victory-gpu`.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::Deserialize;

/// How the on-screen Now Playing box behaves (`VICTORY_CUSTOM_RADIO_HUD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RadioHudMode {
    /// Disabled (`0` / `off`).
    Off = 0,
    /// Visible whenever custom radio is actively playing (`1` / `active`).
    Active = 1,
    /// Visible for 6 seconds on station tune or track change (`toast`), still
    /// hiding immediately if custom radio stops.
    Toast = 2,
}

impl RadioHudMode {
    /// Parses `VICTORY_CUSTOM_RADIO_HUD` values (`1`/`active`/`on`, `toast`, `0`/`off`).
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" => Self::Off,
            "toast" => Self::Toast,
            _ => Self::Active,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Off,
            2 => Self::Toast,
            _ => Self::Active,
        }
    }
}

/// Snapshot rendered by the HUD while custom radio is active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    pub station: String,
    pub title: String,
    pub artist: String,
    pub paused: bool,
    pub buffering: bool,
    pub seq: u64,
}

/// Metadata for one playable track from either local folders or Navidrome.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryTrack {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration_sec: u32,
    /// Path relative to the custom radio root (for local tracks) or `cache/<id>.opus`.
    #[serde(default)]
    pub local_path: String,
}

/// Playlist, album, or station group browsable in the `F7` Music Player HUD.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryPlaylist {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// `"local"`, `"navidrome"`, `"starred"`, or `"album"`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub tracks: Vec<LibraryTrack>,
}

/// Library index written by `tools/custom-radio.sh` into `bridge/library.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryIndex {
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub navidrome_configured: bool,
    #[serde(default)]
    pub playlists: Vec<LibraryPlaylist>,
}

/// Default radio volume percentage (`100%` over `-15 dBFS` auto-leveled RMS).
pub const DEFAULT_VOLUME_PCT: u32 = 100;

/// Player control command sent by the `F7` HUD / `F8` hotkey / controller to `victory-hle`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerAction {
    TogglePause,
    Next,
    Prev,
    ToggleShuffle,
    AdjustVolume(i32),
    ToggleVisualizer,
    PlayPlaylistTrack { playlist_id: String, track_idx: usize },
    ReloadLibrary,
}

/// UI navigation command pushed from physical controllers (`gameinput`) to `victory-gpu`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerUiCommand {
    ToggleOpen,
    Close,
    Up,
    Down,
    Left,
    Right,
    Activate,
    Back,
    BackOrClose,
}

/// Live player UI state displayed by `victory-gpu`'s `F7` Music Player drawer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerStatus {
    pub enabled: bool,
    pub active_station: String,
    pub active_playlist_id: String,
    pub active_playlist_name: String,
    pub track_title: String,
    pub track_artist: String,
    pub queue_pos: usize,
    pub queue_len: usize,
    pub paused: bool,
    pub buffering: bool,
    pub shuffle: bool,
    pub volume_pct: u32,
    pub visualizer: bool,
    pub seq: u64,
}

#[derive(Default)]
struct TrackState {
    station: String,
    title: String,
    artist: String,
    paused: bool,
    buffering: bool,
}

const ACTIVE_TIMEOUT_MS: u64 = 650;
const TOAST_MS: u64 = 6_000;
const REENTRY_GAP_MS: u64 = 900;

static START: OnceLock<Instant> = OnceLock::new();
static HUD_MODE: OnceLock<AtomicU8> = OnceLock::new();
static LAST_ON_MODE: OnceLock<AtomicU8> = OnceLock::new();
static LAST_AUDIO_MS: AtomicU64 = AtomicU64::new(0);
static STARTED_MS: AtomicU64 = AtomicU64::new(0);
static TRACK_SEQ: AtomicU64 = AtomicU64::new(1);
static TRACK: Mutex<TrackState> = Mutex::new(TrackState {
    station: String::new(),
    title: String::new(),
    artist: String::new(),
    paused: false,
    buffering: false,
});

static PLAYER_SEQ: AtomicU64 = AtomicU64::new(1);
static PLAYER_OPEN: AtomicBool = AtomicBool::new(false);
static HAS_UI_COMMANDS: AtomicBool = AtomicBool::new(false);
static RADIO_ENV_ENABLED: OnceLock<bool> = OnceLock::new();
static PAD_CONTROLS_ENABLED: OnceLock<AtomicBool> = OnceLock::new();
static PLAYER_STATUS: Mutex<Option<PlayerStatus>> = Mutex::new(None);
static ACTIONS: Mutex<VecDeque<PlayerAction>> = Mutex::new(VecDeque::new());
static UI_COMMANDS: Mutex<VecDeque<PlayerUiCommand>> = Mutex::new(VecDeque::new());
static VOLUME_PCT: OnceLock<AtomicU32> = OnceLock::new();
static VIS_ENABLED: OnceLock<AtomicBool> = OnceLock::new();
static SPECTRUM_LO: AtomicU64 = AtomicU64::new(0);
static SPECTRUM_HI: AtomicU64 = AtomicU64::new(0);

fn radio_env_enabled() -> bool {
    *RADIO_ENV_ENABLED.get_or_init(|| {
        std::env::var("VICTORY_CUSTOM_RADIO").is_ok_and(|v| v.trim() == "1")
    })
}

fn parse_pad_setting(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "0" | "off" | "false" => Some(false),
        _ => Some(true),
    }
}

fn pad_cell() -> &'static AtomicBool {
    PAD_CONTROLS_ENABLED.get_or_init(|| {
        let initial = std::env::var("VICTORY_CUSTOM_RADIO_PAD")
            .ok()
            .and_then(|v| parse_pad_setting(&v))
            .unwrap_or_else(radio_env_enabled);
        AtomicBool::new(initial)
    })
}

/// Returns `true` when non-interfering controller radio shortcuts/UI are enabled.
pub fn pad_controls_enabled() -> bool {
    pad_cell().load(Ordering::Relaxed)
}

/// Applies `VICTORY_CUSTOM_RADIO_PAD` live from the `F1` menu.
pub fn set_pad_controls_str(raw: &str) {
    let enabled = parse_pad_setting(raw).unwrap_or_else(radio_env_enabled);
    pad_cell().store(enabled, Ordering::Relaxed);
}

/// Returns whether the `F7` Music Player overlay is currently open.
pub fn is_player_open() -> bool {
    PLAYER_OPEN.load(Ordering::Relaxed)
}

/// Publishes whether the `F7` Music Player overlay is open (`victory-gpu`).
pub fn set_player_open(open: bool) {
    PLAYER_OPEN.store(open, Ordering::Relaxed);
}

fn volume_cell() -> &'static AtomicU32 {
    VOLUME_PCT.get_or_init(|| {
        let initial = std::env::var("VICTORY_CUSTOM_RADIO_VOLUME")
            .ok()
            .and_then(|v| v.trim().trim_end_matches('%').parse::<u32>().ok())
            .map_or(DEFAULT_VOLUME_PCT, |v| v.min(200));
        AtomicU32::new(initial)
    })
}

fn vis_cell() -> &'static AtomicBool {
    VIS_ENABLED.get_or_init(|| {
        let off = std::env::var("VICTORY_CUSTOM_RADIO_VIS")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"));
        AtomicBool::new(!off)
    })
}

/// Returns the custom radio volume percentage (`0..=200`, default `75`).
pub fn volume_pct() -> u32 {
    volume_cell().load(Ordering::Relaxed)
}

/// Sets custom radio volume percentage (`0..=200`) immediately.
pub fn set_volume_pct(pct: u32) -> u32 {
    let clamped = pct.min(200);
    volume_cell().store(clamped, Ordering::Relaxed);
    clamped
}

/// Applies `VICTORY_CUSTOM_RADIO_VOLUME` string changes live from the `F1` menu.
pub fn set_volume_str(raw: &str) {
    if let Ok(v) = raw.trim().trim_end_matches('%').parse::<u32>() {
        set_volume_pct(v);
    } else if raw.trim().is_empty() {
        set_volume_pct(DEFAULT_VOLUME_PCT);
    }
}

/// Adjusts custom radio volume by `delta` percentage points (clamped `0..=200`).
pub fn adjust_volume(delta: i32) -> u32 {
    let cur = volume_pct() as i32;
    set_volume_pct((cur + delta).clamp(0, 200) as u32)
}

/// Returns whether the spectrum visualizer is enabled (`VICTORY_CUSTOM_RADIO_VIS`).
pub fn visualizer_enabled() -> bool {
    vis_cell().load(Ordering::Relaxed)
}

/// Sets visualizer visibility immediately (`1`/`0`).
pub fn set_visualizer_str(raw: &str) {
    let off = matches!(raw.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false");
    vis_cell().store(!off, Ordering::Relaxed);
}

/// Toggles the spectrum visualizer on/off.
pub fn toggle_visualizer() -> bool {
    let next = !visualizer_enabled();
    vis_cell().store(next, Ordering::Relaxed);
    next
}

/// Publishes 16 quantized (`0..=255`) live spectrum analyzer bars atomically.
pub fn set_spectrum(bands: &[u8; 16]) {
    let lo = u64::from_le_bytes(bands[0..8].try_into().unwrap());
    let hi = u64::from_le_bytes(bands[8..16].try_into().unwrap());
    SPECTRUM_LO.store(lo, Ordering::Relaxed);
    SPECTRUM_HI.store(hi, Ordering::Relaxed);
}

/// Returns the latest 16 spectrum bands (`0` if inactive or disabled).
pub fn spectrum() -> [u8; 16] {
    if !visualizer_enabled() || !is_audio_active() {
        return [0; 16];
    }
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&SPECTRUM_LO.load(Ordering::Relaxed).to_le_bytes());
    out[8..16].copy_from_slice(&SPECTRUM_HI.load(Ordering::Relaxed).to_le_bytes());
    out
}

/// Returns `true` when custom radio PCM has streamed recently.
pub fn is_audio_active() -> bool {
    let last = LAST_AUDIO_MS.load(Ordering::Relaxed);
    last != 0 && elapsed_ms().saturating_sub(last) <= ACTIVE_TIMEOUT_MS
}

fn elapsed_ms() -> u64 {
    let start = START.get_or_init(Instant::now);
    (start.elapsed().as_millis() as u64).saturating_add(1)
}

fn hud_mode_cell() -> &'static AtomicU8 {
    HUD_MODE.get_or_init(|| {
        let initial = std::env::var("VICTORY_CUSTOM_RADIO_HUD")
            .ok()
            .map(|v| RadioHudMode::parse(&v))
            .unwrap_or(RadioHudMode::Active);
        AtomicU8::new(initial as u8)
    })
}

fn last_on_cell() -> &'static AtomicU8 {
    LAST_ON_MODE.get_or_init(|| {
        let initial = match hud_mode() {
            RadioHudMode::Off => RadioHudMode::Active,
            m => m,
        };
        AtomicU8::new(initial as u8)
    })
}

/// Resolves the custom radio root directory (`VICTORY_CUSTOM_RADIO_DIR`, else `local/custom_radio`).
pub fn radio_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("VICTORY_CUSTOM_RADIO_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return dir;
    }
    PathBuf::from("local/custom_radio")
}

/// Returns the current `VICTORY_CUSTOM_RADIO_HUD` display mode.
pub fn hud_mode() -> RadioHudMode {
    RadioHudMode::from_u8(hud_mode_cell().load(Ordering::Relaxed))
}

/// Applies a new HUD display mode immediately (used by `F1` menu updates).
pub fn set_hud_mode(mode: RadioHudMode) {
    hud_mode_cell().store(mode as u8, Ordering::Relaxed);
    if mode != RadioHudMode::Off {
        last_on_cell().store(mode as u8, Ordering::Relaxed);
    }
}

/// Applies a mode named in `run.conf` / menu (`1`, `toast`, `0`).
pub fn set_hud_mode_str(raw: &str) {
    set_hud_mode(RadioHudMode::parse(raw));
}

/// Toggles Now Playing between hidden and the last enabled mode (`1` or `toast`).
pub fn toggle_hud() -> RadioHudMode {
    if hud_mode() == RadioHudMode::Off {
        let restored = RadioHudMode::from_u8(last_on_cell().load(Ordering::Relaxed));
        set_hud_mode(restored);
        restored
    } else {
        set_hud_mode(RadioHudMode::Off);
        RadioHudMode::Off
    }
}

/// Updates the current track metadata and resets toast display timing.
pub fn set_track(station: &str, title: &str, artist: &str) {
    let mut guard = TRACK.lock().unwrap_or_else(|e| e.into_inner());
    let changed = guard.station != station || guard.title != title || guard.artist != artist;
    guard.station.clear();
    guard.station.push_str(station);
    guard.title.clear();
    guard.title.push_str(title);
    guard.artist.clear();
    guard.artist.push_str(artist);
    drop(guard);

    if changed {
        let now = elapsed_ms();
        STARTED_MS.store(now, Ordering::Relaxed);
        TRACK_SEQ.fetch_add(1, Ordering::Relaxed);
    }
}

/// Updates paused / buffering badges reflected on the `F4` Now Playing box.
pub fn set_playback_flags(paused: bool, buffering: bool) {
    let mut guard = TRACK.lock().unwrap_or_else(|e| e.into_inner());
    let changed = guard.paused != paused || guard.buffering != buffering;
    guard.paused = paused;
    guard.buffering = buffering;
    drop(guard);
    if changed {
        TRACK_SEQ.fetch_add(1, Ordering::Relaxed);
    }
}

/// Lock-free heartbeat called while custom radio PCM is actively streamed.
pub fn note_audio_tick() {
    let now = elapsed_ms();
    let prev = LAST_AUDIO_MS.swap(now, Ordering::Relaxed);
    if prev == 0 || now.saturating_sub(prev) > REENTRY_GAP_MS {
        STARTED_MS.store(now, Ordering::Relaxed);
        TRACK_SEQ.fetch_add(1, Ordering::Relaxed);
    }
}

/// Clears active playback immediately when no mapped custom streams remain active.
pub fn mark_inactive() {
    LAST_AUDIO_MS.store(0, Ordering::Relaxed);
    SPECTRUM_LO.store(0, Ordering::Relaxed);
    SPECTRUM_HI.store(0, Ordering::Relaxed);
}

/// Returns the visible Now Playing info if enabled and custom radio is active.
pub fn current_visible() -> Option<NowPlaying> {
    let mode = hud_mode();
    if mode == RadioHudMode::Off {
        return None;
    }
    let last = LAST_AUDIO_MS.load(Ordering::Relaxed);
    if last == 0 {
        return None;
    }
    let now = elapsed_ms();
    if now.saturating_sub(last) > ACTIVE_TIMEOUT_MS {
        return None;
    }
    if mode == RadioHudMode::Toast {
        let started = STARTED_MS.load(Ordering::Relaxed);
        if now.saturating_sub(started) > TOAST_MS {
            return None;
        }
    }
    let guard = TRACK.lock().unwrap_or_else(|e| e.into_inner());
    if guard.title.is_empty() {
        return None;
    }
    Some(NowPlaying {
        station: guard.station.clone(),
        title: guard.title.clone(),
        artist: guard.artist.clone(),
        paused: guard.paused,
        buffering: guard.buffering,
        seq: TRACK_SEQ.load(Ordering::Relaxed),
    })
}

/// Enqueues a playback control action from the HUD / hotkeys / controller.
pub fn push_action(action: PlayerAction) {
    let mut q = ACTIONS.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() < 32 {
        q.push_back(action);
    }
}

/// Drains pending playback actions inside `custom_radio`.
pub fn pop_actions() -> Vec<PlayerAction> {
    let mut q = ACTIONS.lock().unwrap_or_else(|e| e.into_inner());
    q.drain(..).collect()
}

/// Enqueues a Music Player UI navigation command from `gameinput`.
pub fn push_ui_command(cmd: PlayerUiCommand) {
    let mut q = UI_COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() < 32 {
        q.push_back(cmd);
        HAS_UI_COMMANDS.store(true, Ordering::Release);
    }
}

/// Drains pending UI navigation commands inside `victory-gpu` (zero locks when empty).
pub fn pop_ui_commands() -> Vec<PlayerUiCommand> {
    if !HAS_UI_COMMANDS.swap(false, Ordering::AcqRel) {
        return Vec::new();
    }
    let mut q = UI_COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
    q.drain(..).collect()
}

/// Publishes the latest player state for `victory-gpu`'s `F7` drawer.
pub fn update_player_status(mut status: PlayerStatus) {
    let seq = PLAYER_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    status.seq = seq;
    *PLAYER_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
}

/// Reads the current player UI snapshot.
pub fn player_status() -> PlayerStatus {
    PLAYER_STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Loads `bridge/library.toml` from `root` if present.
pub fn load_library(root: &Path) -> Result<LibraryIndex, String> {
    let path = root.join("bridge").join("library.toml");
    if !path.is_file() {
        return Ok(LibraryIndex::default());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    toml::from_str::<LibraryIndex>(&text).map_err(|e| format!("parsing {}: {e}", path.display()))
}

/// Writes an atomic cache/sync request (`bridge/request.toml`) for the host
/// Navidrome bridge script running outside Wine's network sandbox.
pub fn write_bridge_request(root: &Path, ids: &[String], sync_library: bool) -> Result<(), String> {
    let bridge_dir = root.join("bridge");
    fs::create_dir_all(&bridge_dir).map_err(|e| e.to_string())?;
    let seq = elapsed_ms();
    let mut out = format!("seq = {seq}\nsync_library = {sync_library}\ntrack_ids = [\n");
    for id in ids {
        let escaped = id.replace('\\', "\\\\").replace('"', "\\\"");
        out.push_str(&format!("    \"{escaped}\",\n"));
    }
    out.push_str("]\n");
    let tmp = bridge_dir.join(".request.toml.tmp");
    let dst = bridge_dir.join("request.toml");
    fs::write(&tmp, out).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &dst).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn hud_mode_parsing_and_toggle_preserve_preferred_mode() {
        let _g = TEST_LOCK.lock().unwrap();
        assert_eq!(RadioHudMode::parse("1"), RadioHudMode::Active);
        assert_eq!(RadioHudMode::parse("toast"), RadioHudMode::Toast);
        assert_eq!(RadioHudMode::parse("0"), RadioHudMode::Off);
        assert_eq!(RadioHudMode::parse("off"), RadioHudMode::Off);

        set_hud_mode(RadioHudMode::Toast);
        assert_eq!(toggle_hud(), RadioHudMode::Off);
        assert_eq!(toggle_hud(), RadioHudMode::Toast);
        set_hud_mode(RadioHudMode::Active);
    }

    #[test]
    fn active_gate_hides_immediately_when_marked_inactive() {
        let _g = TEST_LOCK.lock().unwrap();
        set_hud_mode(RadioHudMode::Active);
        set_track("custom_1", "Expensive Depression", "");
        set_playback_flags(false, false);
        assert!(current_visible().is_none());

        note_audio_tick();
        let shown = current_visible().expect("visible while custom audio ticks");
        assert_eq!(shown.station, "custom_1");
        assert_eq!(shown.title, "Expensive Depression");
        assert!(!shown.paused);

        set_playback_flags(true, false);
        assert!(current_visible().unwrap().paused);

        mark_inactive();
        assert!(current_visible().is_none());
    }

    #[test]
    fn parses_library_index_and_queues_actions() {
        let _g = TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let bridge = dir.path().join("bridge");
        fs::create_dir_all(&bridge).unwrap();
        fs::write(
            bridge.join("library.toml"),
            r#"
updated_at = "2026-12-04T02:00:00Z"
navidrome_configured = true

[[playlists]]
id = "pl_1"
name = "Synthwave Mix"
kind = "navidrome"

[[playlists.tracks]]
id = "tr_42"
title = "Nightcall"
artist = "Kavinsky"
album = "OutRun"
duration_sec = 258
local_path = "cache/tr_42.opus"
"#,
        )
        .unwrap();

        let lib = load_library(dir.path()).unwrap();
        assert!(lib.navidrome_configured);
        assert_eq!(lib.playlists.len(), 1);
        assert_eq!(lib.playlists[0].tracks[0].title, "Nightcall");

        write_bridge_request(dir.path(), &["tr_42".into()], true).unwrap();
        let req = fs::read_to_string(bridge.join("request.toml")).unwrap();
        assert!(req.contains("tr_42"));
        assert!(req.contains("sync_library = true"));

        let _ = pop_actions();
        push_action(PlayerAction::TogglePause);
        push_action(PlayerAction::Next);
        assert_eq!(
            pop_actions(),
            vec![PlayerAction::TogglePause, PlayerAction::Next]
        );
    }

    #[test]
    fn packs_spectrum_clamps_volume_and_toggles_visualizer() {
        let _g = TEST_LOCK.lock().unwrap();
        set_volume_pct(DEFAULT_VOLUME_PCT);
        assert_eq!(adjust_volume(50), 150);
        assert_eq!(adjust_volume(1000), 200);
        assert_eq!(adjust_volume(-1000), 0);
        set_volume_pct(DEFAULT_VOLUME_PCT);

        set_visualizer_str("1");
        assert!(visualizer_enabled());
        note_audio_tick();
        let bands = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 255];
        set_spectrum(&bands);
        assert_eq!(spectrum(), bands);

        assert!(!toggle_visualizer());
        assert_eq!(spectrum(), [0; 16]);
        set_visualizer_str("1");
        mark_inactive();
        assert_eq!(spectrum(), [0; 16]);

        set_player_open(true);
        assert!(is_player_open());
        set_player_open(false);
        assert!(!is_player_open());

        assert!(pop_ui_commands().is_empty());
        push_ui_command(PlayerUiCommand::ToggleOpen);
        push_ui_command(PlayerUiCommand::Down);
        assert_eq!(
            pop_ui_commands(),
            vec![PlayerUiCommand::ToggleOpen, PlayerUiCommand::Down]
        );
        assert!(pop_ui_commands().is_empty());
    }
}
