//! Shared custom-radio Now Playing state and HUD visibility toggle.
//!
//! Updated by `victory-hle::modules::custom_radio` while custom radio streams
//! actively decode, and read by `victory-gpu`'s overlay HUD (`panel.rs`) so
//! the track box only appears while tuned to a custom radio station.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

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

/// Snapshot rendered by the HUD when custom radio is active.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    pub station: String,
    pub title: String,
    pub artist: String,
    pub seq: u64,
}

#[derive(Default)]
struct TrackState {
    station: String,
    title: String,
    artist: String,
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
});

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
        seq: TRACK_SEQ.load(Ordering::Relaxed),
    })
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
        assert!(current_visible().is_none());

        note_audio_tick();
        let shown = current_visible().expect("visible while custom audio ticks");
        assert_eq!(shown.station, "custom_1");
        assert_eq!(shown.title, "Expensive Depression");

        mark_inactive();
        assert!(current_visible().is_none());
    }
}
