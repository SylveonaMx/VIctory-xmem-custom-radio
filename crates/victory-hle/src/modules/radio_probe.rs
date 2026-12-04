//! Diagnostic probe (`VICTORY_RADIO_PROBE=1`) for mapping radio stream paths
//! across `dstorage`, `xapu` (Opus), and `acphal` (XMA) at runtime.
//!
//! No-op when `VICTORY_RADIO_PROBE` is unset or not `"1"`.

use std::fmt::Write as _;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Returns `true` when `VICTORY_RADIO_PROBE=1` is set in the environment.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_RADIO_PROBE").is_ok_and(|v| v.trim() == "1"))
}

/// FNV-1a 64-bit hash for compact packet fingerprinting in probe logs.
pub(crate) fn fnv64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Formats up to `limit` bytes as lowercase hex for log inspection.
pub(crate) fn hex_prefix(bytes: &[u8], limit: usize) -> String {
    let n = bytes.len().min(limit);
    let mut out = String::with_capacity(n * 2);
    for &b in &bytes[..n] {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Pointer of the currently opened `audio.rpf` DirectStorage file object, if any.
static AUDIO_RPF_SOURCE: AtomicUsize = AtomicUsize::new(0);

/// Records the DirectStorage file object pointer if `path` ends with `audio.rpf`.
pub(crate) fn note_dstorage_file(path: &str, file_ptr: usize) {
    if !enabled() {
        return;
    }
    if path.to_ascii_lowercase().ends_with("audio.rpf") {
        AUDIO_RPF_SOURCE.store(file_ptr, Ordering::Relaxed);
        tracing::info!(
            path,
            source = format_args!("{file_ptr:#x}"),
            "radio_probe: tracking DirectStorage audio.rpf"
        );
    }
}

/// Logs a DirectStorage read when `source` is `audio.rpf`.
pub(crate) fn dstorage_read(
    source: usize,
    offset: u64,
    source_size: u32,
    destination_size: u32,
    options: u64,
    ok: bool,
) {
    if !enabled() || source == 0 || source != AUDIO_RPF_SOURCE.load(Ordering::Relaxed) {
        return;
    }
    tracing::info!(
        offset = format_args!("{offset:#x}"),
        source_size,
        destination_size,
        options = format_args!("{options:#x}"),
        ok,
        "radio_probe: audio.rpf dstorage read"
    );
}

/// Logs Win32/CRT opens targeting `audio.rpf` or `.awc`/`.adat` files.
pub(crate) fn note_win32_open(path_utf16: &[u16]) {
    if !enabled() {
        return;
    }
    let path = String::from_utf16_lossy(path_utf16);
    let lower = path.to_ascii_lowercase();
    if lower.ends_with("audio.rpf") || lower.ends_with(".awc") || lower.ends_with(".adat") {
        tracing::info!(path, "radio_probe: Win32/CRT file open");
    }
}
