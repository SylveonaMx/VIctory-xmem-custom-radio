//! Series X with Series S's streaming heap (`VICTORY_TILE_HEAP_MB`, off
//! without it).
//!
//! The title asks for a streaming heap at start, 6,236 MiB on Series X and
//! 3,977 MiB on Series S, and fills it as a cache. All title memory is pinned
//! RAM here, so the heap is most of what separates the two profiles' RAM use.
//! The title will not run with fewer pages than it asks for, so the size
//! Series X asks for is changed at load instead: with Series S's size it
//! needs as much less RAM.
//!
//! Opt-in: Series X may stream more than Series S and count on its larger
//! heap, so a smaller one can mean more reloading, late or blurry textures, or
//! problems Series S does not have.

#[cfg(windows)]
use crate::frame_rate::Patched;
use crate::resolution::Site;

/// `movabs r11, 0x185c00000`: the Series X heap size.
pub(crate) const TILE_HEAP: Site = Site {
    at: 0x24796bc,
    what: "Series X TileHeap size",
    bytes: &[0x49, 0xbb, 0x00, 0x00, 0xc0, 0x85, 0x01, 0x00, 0x00, 0x00],
};

/// The title's own Series X size, in MiB.
pub const SERIES_X_TILE_HEAP_MB: u64 = 6236;

/// `VICTORY_TILE_HEAP_MB=<MiB>`, 1,024 to 6,236; `None` if unset or out of
/// range (said why).
pub fn asked_tile_heap_mb() -> Option<u64> {
    let spec = std::env::var("VICTORY_TILE_HEAP_MB").ok()?;
    let mb = parse_tile_heap_mb(&spec);
    if mb.is_none() {
        eprintln!(
            "VIctory: VICTORY_TILE_HEAP_MB={spec}: expected MiB from 1024 to {SERIES_X_TILE_HEAP_MB}"
        );
    }
    mb
}

pub(crate) fn parse_tile_heap_mb(spec: &str) -> Option<u64> {
    spec.trim()
        .parse::<u64>()
        .ok()
        .filter(|mb| (1024..=SERIES_X_TILE_HEAP_MB).contains(mb))
}

/// The instruction with `mb` MiB in place of the title's size.
pub(crate) fn tile_heap_code(mb: u64) -> Vec<u8> {
    let mut code = vec![0x49, 0xbb];
    code.extend_from_slice(&(mb << 20).to_le_bytes());
    code
}

/// Applies `VICTORY_TILE_HEAP_MB`; a line in the log and on standard output.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    let Some(mb) = asked_tile_heap_mb() else {
        return;
    };
    // SAFETY: the caller's promise.
    let done = unsafe { crate::resolution::write(base, size, &TILE_HEAP, &tile_heap_code(mb)) };
    let offset = format!("{:#x}", TILE_HEAP.at);
    match done {
        Patched::Done => {
            tracing::info!(site = %offset, mb, "memory budget: Series X TileHeap size patched")
        }
        Patched::Differs => tracing::warn!(
            site = %offset,
            "memory budget: not patched, the title's bytes there are not the ones expected (another build?)"
        ),
        Patched::Failed(why) => {
            tracing::warn!(site = %offset, why, "memory budget: not patched")
        }
    }
    println!(
        "memory budget: {} ({mb} MiB, the title's {SERIES_X_TILE_HEAP_MB}) at title+{offset}: {done:?}",
        TILE_HEAP.what
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_keeps_the_instruction() {
        assert_eq!(tile_heap_code(SERIES_X_TILE_HEAP_MB), TILE_HEAP.bytes);
        assert_eq!(
            tile_heap_code(3977),
            [0x49, 0xbb, 0x00, 0x00, 0x90, 0xf8, 0x00, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_tile_heap_mb("4096"), Some(4096));
        assert_eq!(parse_tile_heap_mb(" 6236 "), Some(6236));
        assert_eq!(parse_tile_heap_mb("1000"), None);
        assert_eq!(parse_tile_heap_mb("7000"), None);
        assert_eq!(parse_tile_heap_mb("big"), None);
    }
}
