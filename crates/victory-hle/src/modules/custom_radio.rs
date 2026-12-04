//! Custom radio stream replacement (`VICTORY_CUSTOM_RADIO=1`).
//!
//! Correlates `audio.rpf` DirectStorage `ADAT` reads with `xapu.dll` Opus
//! activations (without modifying `audio.rpf` on disk) and substitutes
//! 48 kHz stereo `f32` PCM streamed from user-supplied `.opus` or `.wav`
//! playlists under `local/custom_radio/` (or `VICTORY_CUSTOM_RADIO_DIR`).

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use opus_pure::OpusDecoder;
use victory_core::radio::{self, LibraryIndex, LibraryPlaylist, PlayerAction, PlayerStatus};

const TARGET_RATE: u32 = 48_000;
const MAX_OPUS_FRAMES: usize = 5760;
const ADAT_BLOCK_BYTES: u64 = 0x80000; // 512 KiB
const MAX_ADAT_RANGES: usize = 512;
const MAX_RING_BYTES: usize = 16 << 20; // 16 MiB rolling cache of recent stereo ADAT chunks
const MAX_RING_CHUNKS: usize = 32;
/// Broadcast-headroom RMS target (`-14.9 dBFS`) so custom songs sit clearly
/// over car engines and road noise without overpowering dialogue or SFX.
const TARGET_RMS: f32 = 0.180;
const INITIAL_ENV_RMS_SQ: f32 = 0.18 * 0.18;
const VIS_SAMPLES: usize = 512;
const VIS_BAND_HZ: [f32; 16] = [
    55.0, 85.0, 130.0, 195.0, 290.0, 420.0, 620.0, 900.0, 1300.0, 1900.0, 2700.0, 3800.0, 5200.0,
    7000.0, 9200.0, 12000.0,
];

/// Marker `0x0008_0000, 0x0000_0001` preceded by the ADAT 512 KiB block count.
const BLOCK_COUNT_MARKER: [u8; 8] = [0x00, 0x00, 0x08, 0x00, 0x01, 0x00, 0x00, 0x00];

static AUDIO_RPF_SOURCE: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Default, PartialEq, Eq)]
struct Manifest {
    station: Vec<StationConfig>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct StationConfig {
    name: String,
    folder: String,
    adat_ids: Vec<String>,
    shuffle: bool,
    navidrome_playlist: String,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let mut pos = 0;
    let limit = haystack.len() - needle.len();
    while pos <= limit {
        let Some(rel) = haystack[pos..=limit].iter().position(|&b| b == first) else {
            return None;
        };
        let idx = pos + rel;
        if &haystack[idx..idx + needle.len()] == needle {
            return Some(idx);
        }
        pos = idx + 1;
    }
    None
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut esc = false;
    for (idx, ch) in line.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        match ch {
            '\\' if in_str => esc = true,
            '"' => in_str = !in_str,
            '#' if !in_str => return &line[..idx],
            _ => {}
        }
    }
    line
}

/// Parses our lightweight `stations.toml` manifest without external crates.
fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut out = Manifest::default();
    let mut current: Option<StationConfig> = None;
    let mut in_adat_ids = false;
    let mut array_buf = String::new();

    let unquote = |s: &str| -> String {
        let t = s.trim();
        t.strip_prefix('"')
            .and_then(|r| r.strip_suffix('"'))
            .unwrap_or(t)
            .to_owned()
    };

    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if in_adat_ids {
            array_buf.push(' ');
            array_buf.push_str(line);
            if line.contains(']') {
                if let Some(st) = &mut current {
                    st.adat_ids = parse_string_array(&array_buf);
                }
                in_adat_ids = false;
                array_buf.clear();
            }
            continue;
        }
        if line == "[[station]]" {
            if let Some(st) = current.take() {
                out.station.push(st);
            }
            current = Some(StationConfig::default());
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let Some(st) = &mut current else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "name" => st.name = unquote(val),
            "folder" => st.folder = unquote(val),
            "shuffle" => st.shuffle = val == "true",
            "navidrome_playlist" => st.navidrome_playlist = unquote(val),
            "adat_ids" => {
                if val.contains(']') {
                    st.adat_ids = parse_string_array(val);
                } else {
                    in_adat_ids = true;
                    array_buf = val.to_owned();
                }
            }
            _ => {}
        }
    }
    if let Some(st) = current {
        out.station.push(st);
    }
    Ok(out)
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let inner = raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    inner
        .split(',')
        .map(|s| {
            let t = s.trim();
            t.strip_prefix('"')
                .and_then(|r| r.strip_suffix('"'))
                .unwrap_or(t)
                .trim()
                .to_owned()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleFormat {
    Pcm16,
    Pcm24,
    Float32,
}

#[derive(Debug, Clone)]
enum TrackMeta {
    Wav(WavTrack),
    Opus(OpusTrack),
    Remote(RemoteTrack),
}

impl TrackMeta {
    fn title(&self) -> &str {
        match self {
            TrackMeta::Wav(w) => &w.title,
            TrackMeta::Opus(o) => &o.title,
            TrackMeta::Remote(r) => &r.title,
        }
    }

    fn artist(&self) -> &str {
        match self {
            TrackMeta::Wav(_) => "",
            TrackMeta::Opus(o) => &o.artist,
            TrackMeta::Remote(r) => &r.artist,
        }
    }

    fn sample_rate(&self) -> u32 {
        match self {
            TrackMeta::Wav(w) => w.sample_rate,
            TrackMeta::Opus(_) | TrackMeta::Remote(_) => TARGET_RATE,
        }
    }

    fn remote_id(&self) -> Option<&str> {
        match self {
            TrackMeta::Remote(r) => Some(&r.id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct RemoteTrack {
    id: String,
    title: String,
    artist: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct OpusTrack {
    path: PathBuf,
    title: String,
    artist: String,
    channels: usize,
    pre_skip: usize,
    gain_scale: f32,
}

#[derive(Debug, Clone)]
struct WavTrack {
    path: PathBuf,
    title: String,
    format: SampleFormat,
    channels: u16,
    sample_rate: u32,
    data_offset: u64,
    bytes_per_frame: usize,
    total_frames: u64,
}

enum OpenTrack {
    Wav(OpenWav),
    Opus(OpenOpus),
}

struct OpenWav {
    meta: WavTrack,
    reader: BufReader<File>,
    frame_pos: u64,
    /// Fractional sample position for linear resampling when `sample_rate != TARGET_RATE`.
    resample_pos: f64,
    prev_frame: [f32; 2],
    curr_frame: [f32; 2],
    curr_loaded: bool,
}

struct OpenOpus {
    reader: BufReader<File>,
    decoder: OpusDecoder,
    channels: usize,
    pre_skip_left: usize,
    gain_scale: f32,
    packets: VecDeque<Vec<u8>>,
    cur_packet: Vec<u8>,
    /// Interleaved stereo `f32` samples buffered from decoded Opus packets.
    pcm: VecDeque<f32>,
    eof: bool,
}

struct SpectrumAnalyzer {
    ring: [f32; VIS_SAMPLES],
    pos: usize,
    bars: [f32; 16],
}

impl SpectrumAnalyzer {
    fn new() -> Self {
        Self {
            ring: [0.0; VIS_SAMPLES],
            pos: 0,
            bars: [0.0; 16],
        }
    }

    fn reset(&mut self) {
        self.bars.fill(0.0);
        radio::set_spectrum(&[0; 16]);
    }

    /// Feeds interleaved stereo PCM, computes 16 logarithmic Goertzel bands,
    /// and publishes quantized `0..=255` levels to `victory_core::radio`.
    fn push_and_publish(&mut self, stereo: &[f32]) {
        for frame in stereo.chunks_exact(2) {
            self.ring[self.pos] = 0.5 * (frame[0] + frame[1]);
            self.pos = (self.pos + 1) % VIS_SAMPLES;
        }
        if !radio::visualizer_enabled() {
            return;
        }
        let n = VIS_SAMPLES as f32;
        let mut out = [0u8; 16];
        for (b, &freq) in VIS_BAND_HZ.iter().enumerate() {
            let omega = std::f32::consts::TAU * freq / TARGET_RATE as f32;
            let coeff = 2.0 * omega.cos();
            let mut s1 = 0.0f32;
            let mut s2 = 0.0f32;
            for i in 0..VIS_SAMPLES {
                let sample = self.ring[(self.pos + i) % VIS_SAMPLES];
                let hann = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n).cos();
                let s0 = sample * hann + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
            let mag = power.sqrt() / (n * 0.25);
            let db = 20.0 * mag.max(1e-5).log10();
            let tilt_db = (b as f32) * 0.45;
            let target = ((db + tilt_db + 46.0) / 40.0).clamp(0.0, 1.0);
            self.bars[b] = if target > self.bars[b] {
                self.bars[b] * 0.40 + target * 0.60
            } else {
                self.bars[b] * 0.80 + target * 0.20
            };
            out[b] = (self.bars[b].clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        radio::set_spectrum(&out);
    }
}

struct StationPlayer {
    root: PathBuf,
    name: String,
    playlist_id: String,
    playlist_name: String,
    tracks: Vec<TrackMeta>,
    shuffle: bool,
    paused: bool,
    buffering: bool,
    initial_pick_done: bool,
    track_idx: usize,
    rng_state: u64,
    active: Option<OpenTrack>,
    last_req_at: Option<Instant>,
    last_req_id: String,
    env_rms_sq: f32,
    spectrum: SpectrumAnalyzer,
}

struct Runtime {
    root: PathBuf,
    override_all: bool,
    library: Mutex<LibraryIndex>,
    stations: Vec<Mutex<StationPlayer>>,
    station_names: Vec<String>,
    by_adat: HashMap<u32, usize>,
}

#[derive(Clone, Copy)]
struct AdatRange {
    start: u64,
    end: u64,
    adat_id: u32,
    channels: u32,
    blocks: u32,
}

struct ChunkEntry {
    adat_id: u32,
    blocks: u32,
    bytes: Vec<u8>,
}

struct ChunkRing {
    ranges: Vec<AdatRange>,
    chunks: VecDeque<ChunkEntry>,
    total_bytes: usize,
    logged_adats: Vec<u32>,
}

static RING: Mutex<ChunkRing> = Mutex::new(ChunkRing::new());

static ACTIVE_STREAMS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static LAST_REPORTED_STATION: AtomicUsize = AtomicUsize::new(usize::MAX);

static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();

/// Returns `true` when `VICTORY_CUSTOM_RADIO=1` and at least one track is loaded.
pub(crate) fn active() -> bool {
    runtime().is_some()
}

fn runtime() -> Option<&'static Runtime> {
    RUNTIME
        .get_or_init(|| {
            if !std::env::var("VICTORY_CUSTOM_RADIO").is_ok_and(|v| v.trim() == "1") {
                return None;
            }
            match load_runtime() {
                Ok(Some(rt)) => {
                    tracing::info!(
                        stations = rt.stations.len(),
                        mapped_adats = rt.by_adat.len(),
                        override_all = rt.override_all,
                        "custom_radio: enabled"
                    );
                    Some(rt)
                }
                Ok(None) => {
                    tracing::warn!("custom_radio: VICTORY_CUSTOM_RADIO=1 set, but no tracks found");
                    None
                }
                Err(err) => {
                    tracing::warn!(%err, "custom_radio: failed to initialize");
                    None
                }
            }
        })
        .as_ref()
}

fn parse_adat_id(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16).ok()
}

fn tracks_from_library_playlist(root: &Path, pl: &LibraryPlaylist) -> Vec<TrackMeta> {
    pl.tracks
        .iter()
        .filter_map(|tr| {
            if tr.local_path.is_empty() {
                return None;
            }
            let full_path = root.join(&tr.local_path);
            if tr.id.starts_with("local:") {
                parse_track(&full_path)
            } else {
                Some(TrackMeta::Remote(RemoteTrack {
                    id: tr.id.clone(),
                    title: if tr.title.is_empty() {
                        tr.id.clone()
                    } else {
                        tr.title.clone()
                    },
                    artist: tr.artist.clone(),
                    path: full_path,
                }))
            }
        })
        .collect()
}

fn find_library_playlist<'a>(lib: &'a LibraryIndex, query: &str) -> Option<&'a LibraryPlaylist> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    lib.playlists
        .iter()
        .find(|p| p.id == q || p.name.eq_ignore_ascii_case(q))
}

fn load_runtime() -> Result<Option<Runtime>, String> {
    let root = radio::radio_root();
    if !root.is_dir() {
        return Ok(None);
    }
    let env_all = std::env::var("VICTORY_CUSTOM_RADIO_ALL").is_ok_and(|v| v.trim() == "1");
    let library = radio::load_library(&root).unwrap_or_default();
    let manifest_path = root.join("stations.toml");
    let manifest: Manifest = if manifest_path.is_file() {
        let text = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("reading {}: {e}", manifest_path.display()))?;
        parse_manifest(&text)
            .map_err(|e| format!("parsing {}: {e}", manifest_path.display()))?
    } else {
        let default_folder = if root.join("station_1").is_dir() {
            "station_1"
        } else {
            "."
        };
        Manifest {
            station: vec![StationConfig {
                name: "custom_1".to_owned(),
                folder: default_folder.to_owned(),
                adat_ids: vec!["*".to_owned()],
                shuffle: false,
                navidrome_playlist: String::new(),
            }],
        }
    };

    let mut stations = Vec::new();
    let mut station_names = Vec::new();
    let mut by_adat = HashMap::new();
    let mut override_all = env_all;

    for entry in manifest.station {
        let mut playlist_id = format!("local:{}", entry.name);
        let mut playlist_name = entry.name.clone();
        let mut tracks = Vec::new();

        if !entry.navidrome_playlist.is_empty()
            && let Some(pl) = find_library_playlist(&library, &entry.navidrome_playlist)
        {
            playlist_id = pl.id.clone();
            playlist_name = pl.name.clone();
            tracks = tracks_from_library_playlist(&root, pl);
        }
        if tracks.is_empty() {
            let folder = root.join(&entry.folder);
            tracks = scan_station_folder(&folder);
        }
        if tracks.is_empty()
            && let Some(pl) = library.playlists.first()
        {
            playlist_id = pl.id.clone();
            playlist_name = pl.name.clone();
            tracks = tracks_from_library_playlist(&root, pl);
        }
        if tracks.is_empty() {
            tracing::warn!(
                station = entry.name,
                folder = %root.join(&entry.folder).display(),
                "custom_radio: station has no valid local or Navidrome tracks; skipping"
            );
            continue;
        }
        let idx = stations.len();
        tracing::info!(
            station = entry.name,
            playlist = playlist_name,
            tracks = tracks.len(),
            shuffle = entry.shuffle,
            "custom_radio: loaded station"
        );
        for raw_id in &entry.adat_ids {
            if raw_id.trim() == "*" {
                override_all = true;
            } else if let Some(id) = parse_adat_id(raw_id) {
                by_adat.insert(id, idx);
            } else {
                tracing::warn!(station = entry.name, id = raw_id, "custom_radio: invalid ADAT ID");
            }
        }
        station_names.push(entry.name.clone());
        let mut player = StationPlayer::new(entry.name, tracks, entry.shuffle);
        player.root = root.clone();
        player.playlist_id = playlist_id;
        player.playlist_name = playlist_name;
        stations.push(Mutex::new(player));
    }

    if stations.is_empty() {
        return Ok(None);
    }
    if let Ok(first) = stations[0].lock() {
        first.publish_status();
    }
    Ok(Some(Runtime {
        root,
        override_all,
        library: Mutex::new(library),
        stations,
        station_names,
        by_adat,
    }))
}

fn parse_track(p: &Path) -> Option<TrackMeta> {
    let ext = p.extension().and_then(|e| e.to_str())?;
    let res = if ext.eq_ignore_ascii_case("opus") {
        parse_opus(p).map(TrackMeta::Opus)
    } else if ext.eq_ignore_ascii_case("wav") {
        parse_wav(p).map(TrackMeta::Wav)
    } else {
        return None;
    };
    match res {
        Ok(track) => Some(track),
        Err(why) => {
            tracing::warn!(path = %p.display(), why, "custom_radio: skipping track");
            None
        }
    }
}

fn scan_station_folder(folder: &Path) -> Vec<TrackMeta> {
    let Ok(rd) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("wav") || e.eq_ignore_ascii_case("opus"))
        })
        .collect();
    paths.sort();
    paths.into_iter().filter_map(|p| parse_track(&p)).collect()
}

fn read_ogg_page(
    reader: &mut BufReader<File>,
    packets: &mut VecDeque<Vec<u8>>,
    cur_packet: &mut Vec<u8>,
) -> Result<bool, String> {
    let mut hdr = [0u8; 27];
    match reader.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
        Err(e) => return Err(e.to_string()),
    }
    if &hdr[0..4] != b"OggS" || hdr[4] != 0 {
        return Err("invalid OggS page header".into());
    }
    let n_segs = usize::from(hdr[26]);
    let mut segs = vec![0u8; n_segs];
    reader.read_exact(&mut segs).map_err(|e| e.to_string())?;
    if hdr[5] & 0x01 == 0 {
        cur_packet.clear();
    }
    for seg_len in segs {
        let len = usize::from(seg_len);
        if len > 0 {
            let start = cur_packet.len();
            cur_packet.resize(start + len, 0);
            reader
                .read_exact(&mut cur_packet[start..])
                .map_err(|e| e.to_string())?;
        }
        if seg_len < 255 {
            packets.push_back(std::mem::take(cur_packet));
        }
    }
    Ok(true)
}

fn next_ogg_packet(
    reader: &mut BufReader<File>,
    packets: &mut VecDeque<Vec<u8>>,
    cur_packet: &mut Vec<u8>,
) -> Result<Option<Vec<u8>>, String> {
    while packets.is_empty() {
        if !read_ogg_page(reader, packets, cur_packet)? {
            return Ok(None);
        }
    }
    Ok(packets.pop_front())
}

/// Strips leading playlist track numbers (e.g. `01_`) and turns underscores
/// into spaces for clean HUD display when no VorbisComment title exists.
fn pretty_title(stem: &str) -> String {
    let trimmed = stem.trim();
    let mut rest = trimmed;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0
        && let Some(after) = rest[digits..].strip_prefix(['_', '-', '.'])
        && !after.trim().is_empty()
    {
        rest = after;
    }
    let clean: String = rest
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        trimmed.to_owned()
    } else {
        clean
    }
}

/// Parses `TITLE=` and `ARTIST=` fields from a VorbisComment `OpusTags` packet.
fn parse_opus_tags(packet: &[u8]) -> (Option<String>, Option<String>) {
    if packet.len() < 16 || &packet[0..8] != b"OpusTags" {
        return (None, None);
    }
    let vendor_len = u32::from_le_bytes([packet[8], packet[9], packet[10], packet[11]]) as usize;
    let Some(mut pos) = 12usize.checked_add(vendor_len) else {
        return (None, None);
    };
    if pos + 4 > packet.len() {
        return (None, None);
    }
    let count = u32::from_le_bytes([
        packet[pos],
        packet[pos + 1],
        packet[pos + 2],
        packet[pos + 3],
    ]) as usize;
    pos += 4;

    let mut title = None;
    let mut artist = None;
    for _ in 0..count.min(256) {
        if pos + 4 > packet.len() {
            break;
        }
        let len = u32::from_le_bytes([
            packet[pos],
            packet[pos + 1],
            packet[pos + 2],
            packet[pos + 3],
        ]) as usize;
        pos += 4;
        let Some(end) = pos.checked_add(len) else {
            break;
        };
        if end > packet.len() {
            break;
        }
        if let Ok(entry) = std::str::from_utf8(&packet[pos..end])
            && let Some((k, v)) = entry.split_once('=')
        {
            let v = v.trim();
            if !v.is_empty() {
                if k.eq_ignore_ascii_case("title") && title.is_none() {
                    title = Some(v.to_owned());
                } else if k.eq_ignore_ascii_case("artist") && artist.is_none() {
                    artist = Some(v.to_owned());
                }
            }
        }
        pos = end;
    }
    (title, artist)
}

fn parse_opus(path: &Path) -> Result<OpusTrack, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut reader = BufReader::with_capacity(16 << 10, file);
    let mut packets = VecDeque::new();
    let mut cur = Vec::new();
    let head = next_ogg_packet(&mut reader, &mut packets, &mut cur)?
        .ok_or_else(|| "missing OpusHead".to_owned())?;
    if head.len() < 19 || &head[0..8] != b"OpusHead" {
        return Err("not an Ogg Opus file (missing OpusHead)".into());
    }
    let channels = usize::from(head[9]);
    if !(1..=2).contains(&channels) {
        return Err(format!("unsupported Opus channels: {channels}"));
    }
    let pre_skip = usize::from(u16::from_le_bytes([head[10], head[11]]));
    let output_gain_q8 = i16::from_le_bytes([head[16], head[17]]);
    let gain_scale = if output_gain_q8 == 0 {
        1.0
    } else {
        10.0f32.powf(f32::from(output_gain_q8) / (20.0 * 256.0))
    };
    let (tag_title, tag_artist) = match next_ogg_packet(&mut reader, &mut packets, &mut cur) {
        Ok(Some(pkt)) => parse_opus_tags(&pkt),
        _ => (None, None),
    };
    let fallback = pretty_title(path.file_stem().and_then(|s| s.to_str()).unwrap_or("track"));
    Ok(OpusTrack {
        path: path.to_owned(),
        title: tag_title.unwrap_or(fallback),
        artist: tag_artist.unwrap_or_default(),
        channels,
        pre_skip,
        gain_scale,
    })
}

fn parse_wav(path: &Path) -> Result<WavTrack, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff).map_err(|e| e.to_string())?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }

    let mut fmt_info: Option<(SampleFormat, u16, u32, usize)> = None;
    let mut data_info: Option<(u64, u64)> = None;
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(u64::MAX);

    loop {
        let mut hdr = [0u8; 8];
        if file.read_exact(&mut hdr).is_err() {
            break;
        }
        let chunk_id = &hdr[0..4];
        let chunk_size = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as u64;
        let payload_pos = file.stream_position().map_err(|e| e.to_string())?;
        if chunk_id == b"fmt " {
            if chunk_size < 16 {
                return Err("truncated fmt chunk".into());
            }
            let read_len = chunk_size.min(64) as usize;
            let mut buf = vec![0u8; read_len];
            file.read_exact(&mut buf).map_err(|e| e.to_string())?;
            let tag = u16::from_le_bytes(buf[0..2].try_into().unwrap());
            let channels = u16::from_le_bytes(buf[2..4].try_into().unwrap());
            let sample_rate = u32::from_le_bytes(buf[4..8].try_into().unwrap());
            let bits = u16::from_le_bytes(buf[14..16].try_into().unwrap());
            let effective_tag = if tag == 0xFFFE && read_len >= 40 {
                u16::from_le_bytes(buf[24..26].try_into().unwrap())
            } else {
                tag
            };
            let format = match (effective_tag, bits) {
                (1, 16) => SampleFormat::Pcm16,
                (1, 24) => SampleFormat::Pcm24,
                (3, 32) => SampleFormat::Float32,
                _ => {
                    return Err(format!(
                        "unsupported WAV format tag={effective_tag:#x} bits={bits}"
                    ));
                }
            };
            if !(1..=2).contains(&channels) || sample_rate == 0 {
                return Err(format!(
                    "unsupported channel/rate ({channels}ch @ {sample_rate} Hz)"
                ));
            }
            let bytes_per_frame = usize::from(channels) * usize::from(bits / 8);
            fmt_info = Some((format, channels, sample_rate, bytes_per_frame));
        } else if chunk_id == b"data" {
            let clamped = chunk_size.min(file_len.saturating_sub(payload_pos));
            data_info = Some((payload_pos, clamped));
            if fmt_info.is_some() {
                break;
            }
        }
        let next = payload_pos.saturating_add(chunk_size + (chunk_size & 1));
        if next >= file_len {
            break;
        }
        file.seek(SeekFrom::Start(next)).map_err(|e| e.to_string())?;
    }

    let (format, channels, sample_rate, bytes_per_frame) =
        fmt_info.ok_or_else(|| "missing fmt chunk".to_owned())?;
    let (data_offset, data_bytes) = data_info.ok_or_else(|| "missing data chunk".to_owned())?;
    let total_frames = data_bytes / bytes_per_frame as u64;
    if total_frames == 0 {
        return Err("empty audio data".into());
    }
    let title = pretty_title(path.file_stem().and_then(|s| s.to_str()).unwrap_or("track"));
    Ok(WavTrack {
        path: path.to_owned(),
        title,
        format,
        channels,
        sample_rate,
        data_offset,
        bytes_per_frame,
        total_frames,
    })
}

impl StationPlayer {
    fn new(name: String, tracks: Vec<TrackMeta>, shuffle: bool) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
            ^ 0x517c_c1b7_2722_0a95;
        StationPlayer {
            root: PathBuf::new(),
            playlist_id: format!("local:{name}"),
            playlist_name: name.clone(),
            name,
            tracks,
            shuffle,
            paused: false,
            buffering: false,
            initial_pick_done: false,
            track_idx: 0,
            rng_state: seed.max(1),
            active: None,
            last_req_at: None,
            last_req_id: String::new(),
            env_rms_sq: INITIAL_ENV_RMS_SQ,
            spectrum: SpectrumAnalyzer::new(),
        }
    }

    fn publish_status(&self) {
        let cur = self.tracks.get(self.track_idx);
        let title = cur.map_or("", TrackMeta::title);
        let artist = cur.map_or("", TrackMeta::artist);
        radio::update_player_status(PlayerStatus {
            enabled: true,
            active_station: self.name.clone(),
            active_playlist_id: self.playlist_id.clone(),
            active_playlist_name: self.playlist_name.clone(),
            track_title: title.to_owned(),
            track_artist: artist.to_owned(),
            queue_pos: self.track_idx,
            queue_len: self.tracks.len(),
            paused: self.paused,
            buffering: self.buffering,
            shuffle: self.shuffle,
            volume_pct: radio::volume_pct(),
            visualizer: radio::visualizer_enabled(),
            seq: 0,
        });
        radio::set_playback_flags(self.paused, self.buffering);
    }

    fn lookahead_remote_ids(&self, start_idx: usize) -> Vec<String> {
        let mut ids = Vec::new();
        for offset in 0..=2 {
            if self.tracks.is_empty() {
                break;
            }
            let idx = (start_idx + offset) % self.tracks.len();
            if let Some(id) = self.tracks[idx].remote_id() {
                let s = id.to_owned();
                if !ids.contains(&s) {
                    ids.push(s);
                }
            }
        }
        ids
    }

    fn request_remote(&mut self, track_id: &str, force: bool) {
        if self.root.as_os_str().is_empty() {
            return;
        }
        let recently = self.last_req_id == track_id
            && self
                .last_req_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(450));
        if !force && recently {
            return;
        }
        self.last_req_id = track_id.to_owned();
        self.last_req_at = Some(Instant::now());
        let ids = self.lookahead_remote_ids(self.track_idx);
        let _ = radio::write_bridge_request(&self.root, &ids, false);
    }

    fn next_rand(&mut self) -> usize {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x as usize
    }

    fn open_meta(meta: &TrackMeta) -> Option<OpenTrack> {
        match meta {
            TrackMeta::Wav(w) => {
                let mut file = File::open(&w.path).ok()?;
                file.seek(SeekFrom::Start(w.data_offset)).ok()?;
                Some(OpenTrack::Wav(OpenWav {
                    meta: w.clone(),
                    reader: BufReader::with_capacity(64 << 10, file),
                    frame_pos: 0,
                    resample_pos: 0.0,
                    prev_frame: [0.0; 2],
                    curr_frame: [0.0; 2],
                    curr_loaded: false,
                }))
            }
            TrackMeta::Opus(o) => Self::open_opus_file(&o.path, o.channels, o.pre_skip, o.gain_scale),
            TrackMeta::Remote(r) => {
                if !r.path.is_file() {
                    return None;
                }
                let parsed = parse_opus(&r.path).ok()?;
                Self::open_opus_file(
                    &parsed.path,
                    parsed.channels,
                    parsed.pre_skip,
                    parsed.gain_scale,
                )
            }
        }
    }

    fn open_opus_file(
        path: &Path,
        channels: usize,
        pre_skip: usize,
        gain_scale: f32,
    ) -> Option<OpenTrack> {
        let file = File::open(path).ok()?;
        let mut reader = BufReader::with_capacity(64 << 10, file);
        let mut packets = VecDeque::new();
        let mut cur_packet = Vec::new();
        // Skip OpusHead and optional OpusTags packets.
        let _head = next_ogg_packet(&mut reader, &mut packets, &mut cur_packet).ok()??;
        let tags = next_ogg_packet(&mut reader, &mut packets, &mut cur_packet).ok()?;
        if let Some(pkt) = tags
            && !pkt.starts_with(b"OpusTags")
        {
            packets.push_front(pkt);
        }
        let decoder = OpusDecoder::new(TARGET_RATE as i32, channels).ok()?;
        Some(OpenTrack::Opus(OpenOpus {
            reader,
            decoder,
            channels,
            pre_skip_left: pre_skip,
            gain_scale,
            packets,
            cur_packet,
            pcm: VecDeque::with_capacity(MAX_OPUS_FRAMES * 2),
            eof: false,
        }))
    }

    fn ensure_open(&mut self) -> Option<&mut OpenTrack> {
        if self.active.is_none() && !self.tracks.is_empty() {
            if !self.initial_pick_done {
                self.initial_pick_done = true;
                if self.shuffle && self.tracks.len() > 1 {
                    self.track_idx = self.next_rand() % self.tracks.len();
                }
            }
            let meta = self.tracks[self.track_idx].clone();
            if let Some(opened) = Self::open_meta(&meta) {
                self.buffering = false;
                self.env_rms_sq = INITIAL_ENV_RMS_SQ;
                tracing::info!(
                    station = self.name,
                    track = meta.title(),
                    artist = meta.artist(),
                    sample_rate = meta.sample_rate(),
                    "custom_radio: playing track"
                );
                radio::set_track(&self.name, meta.title(), meta.artist());
                if let Some(id) = meta.remote_id() {
                    self.request_remote(id, true);
                }
                self.publish_status();
                self.active = Some(opened);
            } else if let Some(remote_id) = meta.remote_id() {
                if !self.buffering {
                    self.buffering = true;
                    radio::set_track(&self.name, meta.title(), meta.artist());
                    self.publish_status();
                }
                self.request_remote(remote_id, false);
                return None;
            } else {
                self.advance_index();
            }
        }
        self.active.as_mut()
    }

    fn advance_index(&mut self) {
        self.active = None;
        self.buffering = false;
        self.initial_pick_done = true;
        if self.tracks.is_empty() {
            return;
        }
        if self.shuffle && self.tracks.len() > 1 {
            let next = self.next_rand() % (self.tracks.len() - 1);
            self.track_idx = (self.track_idx + 1 + next) % self.tracks.len();
        } else {
            self.track_idx = (self.track_idx + 1) % self.tracks.len();
        }
    }

    fn prev_index(&mut self) {
        self.active = None;
        self.buffering = false;
        self.initial_pick_done = true;
        if self.tracks.is_empty() {
            return;
        }
        self.track_idx = if self.track_idx == 0 {
            self.tracks.len() - 1
        } else {
            self.track_idx - 1
        };
    }

    fn fill_stereo_f32(&mut self, out: &mut [f32]) {
        if self.paused {
            out.fill(0.0);
            return;
        }
        let mut pos = 0;
        let frames_wanted = out.len() / 2;
        while pos < frames_wanted {
            let Some(track) = self.ensure_open() else {
                out[pos * 2..].fill(0.0);
                return;
            };
            let produced = track.read_stereo_f32(&mut out[pos * 2..]);
            if produced == 0 {
                self.advance_index();
                continue;
            }
            pos += produced;
        }
    }

    /// Computes live spectrum bars and smoothly levels PCM volume to game
    /// radio headroom (`TARGET_RMS`) scaled by `radio::volume_pct()`.
    fn finalize_output(&mut self, out: &mut [f32]) {
        if out.is_empty() || self.paused || self.buffering {
            self.spectrum.reset();
            out.fill(0.0);
            return;
        }
        self.spectrum.push_and_publish(out);

        let block_sq = out.iter().map(|&s| s * s).sum::<f32>() / out.len() as f32;
        if block_sq > 1e-6 {
            let alpha = if block_sq > self.env_rms_sq { 0.18 } else { 0.015 };
            self.env_rms_sq += alpha * (block_sq - self.env_rms_sq);
        }
        let rms = self.env_rms_sq.sqrt().max(0.025);
        let auto_gain = (TARGET_RMS / rms).clamp(0.25, 3.0);
        let gain = auto_gain * (radio::volume_pct() as f32 / 100.0);
        for s in out.iter_mut() {
            *s = soft_limit(*s * gain);
        }
    }
}

/// Smooth soft-knee limiter keeping linear signal untouched below `0.78` and
/// asymptotically compressing peaks below `0.98` when boosted (`150%`–`200%`).
#[inline]
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.78;
    const HEAD: f32 = 0.20;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = ax - KNEE;
        x.signum() * (KNEE + HEAD * (excess / (excess + HEAD)))
    }
}

impl OpenTrack {
    fn read_stereo_f32(&mut self, out: &mut [f32]) -> usize {
        match self {
            OpenTrack::Wav(w) => w.read_stereo_f32(out),
            OpenTrack::Opus(o) => o.read_stereo_f32(out),
        }
    }
}

impl OpenOpus {
    fn read_stereo_f32(&mut self, out: &mut [f32]) -> usize {
        let frames_wanted = out.len() / 2;
        let mut written = 0;
        while written < frames_wanted {
            while self.pcm.len() >= 2 && written < frames_wanted {
                out[written * 2] = self.pcm.pop_front().unwrap_or(0.0);
                out[written * 2 + 1] = self.pcm.pop_front().unwrap_or(0.0);
                written += 1;
            }
            if written >= frames_wanted || self.eof {
                break;
            }
            let pkt = match next_ogg_packet(&mut self.reader, &mut self.packets, &mut self.cur_packet) {
                Ok(Some(p)) => p,
                _ => {
                    self.eof = true;
                    break;
                }
            };
            let mut decoded_pcm = vec![0.0f32; MAX_OPUS_FRAMES * self.channels];
            let Ok(frames) = self.decoder.decode(&pkt, MAX_OPUS_FRAMES, &mut decoded_pcm) else {
                continue;
            };
            let skip = self.pre_skip_left.min(frames);
            self.pre_skip_left -= skip;
            let scale = self.gain_scale;
            if self.channels == 2 {
                for frame in decoded_pcm[skip * 2..frames * 2].chunks_exact(2) {
                    self.pcm.push_back(frame[0] * scale);
                    self.pcm.push_back(frame[1] * scale);
                }
            } else {
                for &s in &decoded_pcm[skip..frames] {
                    let v = s * scale;
                    self.pcm.push_back(v);
                    self.pcm.push_back(v);
                }
            }
        }
        written
    }
}

impl OpenWav {
    fn read_raw_frame(&mut self) -> Option<[f32; 2]> {
        if self.frame_pos >= self.meta.total_frames {
            return None;
        }
        let mut buf = [0u8; 8];
        let bpf = self.meta.bytes_per_frame;
        if self.reader.read_exact(&mut buf[..bpf]).is_err() {
            self.frame_pos = self.meta.total_frames;
            return None;
        }
        self.frame_pos += 1;
        Some(decode_frame(self.meta.format, self.meta.channels, &buf[..bpf]))
    }

    fn read_stereo_f32(&mut self, out: &mut [f32]) -> usize {
        let frames_wanted = out.len() / 2;
        if frames_wanted == 0 {
            return 0;
        }
        if self.meta.sample_rate == TARGET_RATE {
            let remaining = (self.meta.total_frames - self.frame_pos) as usize;
            let count = frames_wanted.min(remaining);
            if count == 0 {
                return 0;
            }
            let mut raw = vec![0u8; count * self.meta.bytes_per_frame];
            if self.reader.read_exact(&mut raw).is_err() {
                self.frame_pos = self.meta.total_frames;
                return 0;
            }
            self.frame_pos += count as u64;
            for (i, chunk) in raw.chunks_exact(self.meta.bytes_per_frame).enumerate() {
                let s = decode_frame(self.meta.format, self.meta.channels, chunk);
                out[i * 2] = s[0];
                out[i * 2 + 1] = s[1];
            }
            return count;
        }

        // Linear interpolation fallback for non-48 kHz WAVs.
        if !self.curr_loaded {
            let Some(first) = self.read_raw_frame() else {
                return 0;
            };
            self.prev_frame = first;
            self.curr_frame = self.read_raw_frame().unwrap_or(first);
            self.curr_loaded = true;
        }
        let step = f64::from(self.meta.sample_rate) / f64::from(TARGET_RATE);
        let mut written = 0;
        while written < frames_wanted {
            while self.resample_pos >= 1.0 {
                self.resample_pos -= 1.0;
                self.prev_frame = self.curr_frame;
                match self.read_raw_frame() {
                    Some(next) => self.curr_frame = next,
                    None => return written,
                }
            }
            let t = self.resample_pos as f32;
            out[written * 2] = self.prev_frame[0] + (self.curr_frame[0] - self.prev_frame[0]) * t;
            out[written * 2 + 1] =
                self.prev_frame[1] + (self.curr_frame[1] - self.prev_frame[1]) * t;
            self.resample_pos += step;
            written += 1;
        }
        written
    }
}

fn decode_frame(format: SampleFormat, channels: u16, bytes: &[u8]) -> [f32; 2] {
    let sample = |ch: usize| -> f32 {
        let bps = bytes.len() / usize::from(channels);
        let s = &bytes[ch * bps..(ch + 1) * bps];
        match format {
            SampleFormat::Pcm16 => {
                f32::from(i16::from_le_bytes([s[0], s[1]])) / 32_768.0
            }
            SampleFormat::Pcm24 => {
                let raw = i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8;
                raw as f32 / 8_388_608.0
            }
            SampleFormat::Float32 => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        }
    };
    let left = sample(0);
    let right = if channels == 2 { sample(1) } else { left };
    [left, right]
}

/// Records the DirectStorage `audio.rpf` file pointer when opened.
pub(crate) fn note_dstorage_file(path: &str, file_ptr: usize) {
    if path.to_ascii_lowercase().ends_with("audio.rpf") {
        AUDIO_RPF_SOURCE.store(file_ptr, Ordering::Relaxed);
    }
}

impl ChunkRing {
    const fn new() -> Self {
        ChunkRing {
            ranges: Vec::new(),
            chunks: VecDeque::new(),
            total_bytes: 0,
            logged_adats: Vec::new(),
        }
    }

    fn record(&mut self, offset: u64, bytes: &[u8]) {
        if bytes.len() >= 0x40 && &bytes[0..4] == b"ADAT" {
            let channels = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
            let adat_id = u32::from_le_bytes(bytes[0x1c..0x20].try_into().unwrap());
            let blocks = find_bytes(&bytes[..bytes.len().min(2048)], &BLOCK_COUNT_MARKER)
                .and_then(|pos| pos.checked_sub(4))
                .map(|pos| u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()))
                .filter(|&c| (1..=4096).contains(&c))
                .unwrap_or(128);
            let end = offset.saturating_add((u64::from(blocks) + 1) * ADAT_BLOCK_BYTES);
            if let Some(existing) = self.ranges.iter_mut().find(|r| r.start == offset) {
                *existing = AdatRange {
                    start: offset,
                    end,
                    adat_id,
                    channels,
                    blocks,
                };
            } else {
                if self.ranges.len() >= MAX_ADAT_RANGES {
                    self.ranges.remove(0);
                }
                self.ranges.push(AdatRange {
                    start: offset,
                    end,
                    adat_id,
                    channels,
                    blocks,
                });
            }
            return;
        }

        if bytes.len() < 320 {
            return;
        }
        let matched = self
            .ranges
            .iter()
            .filter(|r| r.channels == 2 && offset >= r.start && offset < r.end)
            .max_by_key(|r| r.start)
            .copied();
        let Some(range) = matched else {
            return;
        };
        self.total_bytes += bytes.len();
        self.chunks.push_back(ChunkEntry {
            adat_id: range.adat_id,
            blocks: range.blocks,
            bytes: bytes.to_vec(),
        });
        while self.chunks.len() > MAX_RING_CHUNKS || self.total_bytes > MAX_RING_BYTES {
            if let Some(old) = self.chunks.pop_front() {
                self.total_bytes -= old.bytes.len();
            } else {
                break;
            }
        }
    }

    fn find_adat(&self, packet: &[u8]) -> Option<(u32, u32)> {
        self.chunks
            .iter()
            .rev()
            .find(|entry| find_bytes(&entry.bytes, packet).is_some())
            .map(|entry| (entry.adat_id, entry.blocks))
    }
}

/// Inspects an uncompressed `audio.rpf` DirectStorage read for `ADAT` headers
/// and stereo streaming chunks so `apu` can identify which `ADAT` each Opus
/// stream decodes.
pub(crate) fn on_audio_rpf_read(source: usize, offset: u64, bytes: &[u8]) {
    if runtime().is_none() || source == 0 || source != AUDIO_RPF_SOURCE.load(Ordering::Relaxed) {
        return;
    }
    RING.lock().unwrap_or_else(|e| e.into_inner()).record(offset, bytes);
}

/// Identifies a newly activated stereo Opus stream by matching its packet bytes
/// against recent `ADAT` chunks. Returns `Some(station_idx)` if mapped to a
/// custom station, `None` if unmapped (or not yet identified).
pub(crate) fn match_packet(stream: usize, packet: &[u8]) -> Option<Option<usize>> {
    let rt = runtime()?;
    if packet.len() < 32 {
        return None;
    }
    let mut ring = RING.lock().unwrap_or_else(|e| e.into_inner());
    let (adat_id, blocks) = ring.find_adat(packet)?;

    let mapped = rt
        .by_adat
        .get(&adat_id)
        .copied()
        .or_else(|| rt.override_all.then_some(0));

    let first_seen = !ring.logged_adats.contains(&adat_id);
    if first_seen {
        if ring.logged_adats.len() >= 512 {
            ring.logged_adats.remove(0);
        }
        ring.logged_adats.push(adat_id);
    }
    drop(ring);

    match mapped {
        Some(idx) => {
            tracing::info!(
                stream,
                adat_id = format_args!("{adat_id:#010x}"),
                blocks,
                station = rt.station_names[idx],
                "custom_radio: overriding stereo ADAT stream"
            );
            let mut active = ACTIVE_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
            if !active.contains(&stream) {
                active.push(stream);
            }
        }
        None if first_seen => {
            tracing::info!(
                stream,
                adat_id = format_args!("{adat_id:#010x}"),
                blocks,
                "custom_radio: unmapped stereo ADAT stream (add to stations.toml to override)"
            );
        }
        None => {}
    }
    Some(mapped)
}

/// Notes that a previously active custom radio stream has stopped or reset.
pub(crate) fn note_stream_stopped(stream: usize) {
    let mut active = ACTIVE_STREAMS.lock().unwrap_or_else(|e| e.into_inner());
    active.retain(|&s| s != stream);
    if active.is_empty() {
        LAST_REPORTED_STATION.store(usize::MAX, Ordering::Relaxed);
        victory_core::radio::mark_inactive();
    }
}

fn apply_player_actions(rt: &Runtime, player: &mut StationPlayer) {
    let actions = radio::pop_actions();
    if actions.is_empty() {
        return;
    }
    for act in actions {
        match act {
            PlayerAction::TogglePause => {
                player.paused = !player.paused;
                player.publish_status();
            }
            PlayerAction::Next => {
                player.paused = false;
                player.advance_index();
                let _ = player.ensure_open();
            }
            PlayerAction::Prev => {
                player.paused = false;
                player.prev_index();
                let _ = player.ensure_open();
            }
            PlayerAction::ToggleShuffle => {
                player.shuffle = !player.shuffle;
                player.publish_status();
            }
            PlayerAction::AdjustVolume(delta) => {
                radio::adjust_volume(delta);
                player.publish_status();
            }
            PlayerAction::ToggleVisualizer => {
                if !radio::toggle_visualizer() {
                    player.spectrum.reset();
                }
                player.publish_status();
            }
            PlayerAction::ReloadLibrary => {
                if let Ok(fresh) = radio::load_library(&rt.root) {
                    *rt.library.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
                }
                let _ = radio::write_bridge_request(&rt.root, &[], true);
            }
            PlayerAction::PlayPlaylistTrack {
                playlist_id,
                track_idx,
            } => {
                if let Ok(fresh) = radio::load_library(&rt.root) {
                    *rt.library.lock().unwrap_or_else(|e| e.into_inner()) = fresh;
                }
                let lib = rt.library.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(pl) = find_library_playlist(&lib, &playlist_id) {
                    let next_tracks = tracks_from_library_playlist(&rt.root, pl);
                    if !next_tracks.is_empty() {
                        player.playlist_id = pl.id.clone();
                        player.playlist_name = pl.name.clone();
                        player.tracks = next_tracks;
                        player.track_idx = track_idx.min(player.tracks.len() - 1);
                        player.active = None;
                        player.paused = false;
                        player.buffering = false;
                        player.initial_pick_done = true;
                        let _ = player.ensure_open();
                    }
                }
            }
        }
    }
}

/// Reads `frames` of 48 kHz interleaved stereo `f32` PCM (`2 * frames` floats)
/// from custom station `station_idx`.
pub(crate) fn read_stereo_f32(station_idx: usize, out: &mut [f32]) {
    let Some(rt) = runtime() else {
        out.fill(0.0);
        return;
    };
    let Some(player) = rt.stations.get(station_idx) else {
        out.fill(0.0);
        return;
    };
    let mut guard = player.lock().unwrap_or_else(|e| e.into_inner());
    let switched_station =
        LAST_REPORTED_STATION.swap(station_idx, Ordering::Relaxed) != station_idx;
    apply_player_actions(rt, &mut guard);
    guard.fill_stereo_f32(out);
    guard.finalize_output(out);
    if switched_station {
        if let Some(meta) = guard.tracks.get(guard.track_idx) {
            radio::set_track(&guard.name, meta.title(), meta.artist());
        }
        guard.publish_status();
    }
    radio::note_audio_tick();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, sample_rate: u32, channels: u16, format: SampleFormat, samples: &[f32]) {
        let bits: u16 = match format {
            SampleFormat::Pcm16 => 16,
            SampleFormat::Pcm24 => 24,
            SampleFormat::Float32 => 32,
        };
        let tag: u16 = match format {
            SampleFormat::Pcm16 | SampleFormat::Pcm24 => 1,
            SampleFormat::Float32 => 3,
        };
        let bpf = channels * (bits / 8);
        let mut data = Vec::new();
        for &s in samples {
            match format {
                SampleFormat::Pcm16 => {
                    let v = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                    data.extend_from_slice(&v.to_le_bytes());
                }
                SampleFormat::Pcm24 => {
                    let v = (s.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                    let b = v.to_le_bytes();
                    data.extend_from_slice(&b[0..3]);
                }
                SampleFormat::Float32 => data.extend_from_slice(&s.to_le_bytes()),
            }
        }
        let mut out = Vec::new();
        // Inject a JUNK chunk before data to verify non-contiguous chunk walking.
        let junk = b"JUNK\x04\x00\x00\x00abcd";
        let riff_size = (4 + 24 + junk.len() + 8 + data.len()) as u32;
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_size.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * u32::from(bpf)).to_le_bytes());
        out.extend_from_slice(&bpf.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(junk);
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        fs::write(path, out).unwrap();
    }

    #[test]
    fn parses_wav_formats_and_loops_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("01_a.wav");
        let b = dir.path().join("02_b.wav");
        write_wav(&a, 48_000, 2, SampleFormat::Float32, &[0.25, -0.25, 0.5, -0.5]);
        write_wav(&b, 48_000, 1, SampleFormat::Pcm16, &[0.75, -0.5]);

        let tracks = scan_station_folder(dir.path());
        assert_eq!(tracks.len(), 2);
        let mut player = StationPlayer::new("test".into(), tracks, false);

        // Request 5 stereo frames: 2 from a, 2 from b (mono->stereo), 1 wrapped back to a.
        let mut out = [0.0f32; 10];
        player.fill_stereo_f32(&mut out);
        assert!((out[0] - 0.25).abs() < 1e-4 && (out[1] + 0.25).abs() < 1e-4);
        assert!((out[2] - 0.5).abs() < 1e-4 && (out[3] + 0.5).abs() < 1e-4);
        assert!((out[4] - 0.75).abs() < 1e-3 && (out[5] - 0.75).abs() < 1e-3);
        assert!((out[6] + 0.5).abs() < 1e-3 && (out[7] + 0.5).abs() < 1e-3);
        assert!((out[8] - 0.25).abs() < 1e-4 && (out[9] + 0.25).abs() < 1e-4);
    }

    #[test]
    fn resamples_44100_wav_without_clipping() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("44k.wav");
        let samples: Vec<f32> = (0..441)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5)
            .collect();
        write_wav(&p, 44_100, 1, SampleFormat::Pcm24, &samples);

        let tracks = scan_station_folder(dir.path());
        let mut player = StationPlayer::new("resamp".into(), tracks, false);
        let mut out = vec![0.0f32; 480 * 2];
        player.fill_stereo_f32(&mut out);
        let peak = out.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(peak > 0.4 && peak <= 0.51, "peak={peak}");
    }

    fn write_ogg_page(out: &mut Vec<u8>, serial: u32, seq: u32, flags: u8, packet: &[u8]) {
        assert!(packet.len() < 255);
        out.extend_from_slice(b"OggS");
        out.push(0); // version
        out.push(flags);
        out.extend_from_slice(&0u64.to_le_bytes()); // granule
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // crc (unchecked in reader)
        out.push(1); // 1 segment
        out.push(packet.len() as u8);
        out.extend_from_slice(packet);
    }

    #[test]
    fn parses_and_decodes_ogg_opus_playlist() {
        use opus_pure::{Application, OpusEncoder};

        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("01_tone.opus");
        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1); // version
        head.push(2); // channels
        head.extend_from_slice(&312u16.to_le_bytes()); // pre-skip
        head.extend_from_slice(&48_000u32.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes()); // gain
        head.push(0); // mapping family

        let tags = b"OpusTags\x04\x00\x00\x00test\x00\x00\x00\x00";
        let tone: Vec<f32> = (0..960 * 2)
            .map(|i| ((i / 2) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut enc = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let mut pkt = [0u8; 250];
        let n = enc.encode(&tone, 960, &mut pkt).unwrap();

        let mut ogg = Vec::new();
        write_ogg_page(&mut ogg, 1, 0, 0x02, &head);
        write_ogg_page(&mut ogg, 1, 1, 0x00, tags);
        write_ogg_page(&mut ogg, 1, 2, 0x00, &pkt[..n]);
        write_ogg_page(&mut ogg, 1, 3, 0x04, &pkt[..n]);
        fs::write(&p, ogg).unwrap();

        let tracks = scan_station_folder(dir.path());
        assert_eq!(tracks.len(), 1);
        let mut player = StationPlayer::new("opus".into(), tracks, false);
        let mut out = vec![0.0f32; 960 * 2];
        player.fill_stereo_f32(&mut out);
        let energy: f32 = out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32;
        assert!(energy > 0.01, "decoded ogg opus tone, energy={energy}");
    }

    #[test]
    fn parses_adat_ids_with_or_without_prefix() {
        assert_eq!(parse_adat_id("0x27635e05"), Some(0x2763_5e05));
        assert_eq!(parse_adat_id("B1529CBF"), Some(0xb152_9cbf));
        assert_eq!(parse_adat_id("not-hex"), None);
    }

    #[test]
    fn parses_multiline_stations_manifest() {
        let toml = r#"
# comment
[[station]]
name = "custom_1"
folder = "station_1"
shuffle = true
adat_ids = [
    "0xc8402a6b", # inline comment
    "0x27635e05",
]
"#;
        let m = parse_manifest(toml).unwrap();
        assert_eq!(m.station.len(), 1);
        assert_eq!(m.station[0].name, "custom_1");
        assert_eq!(m.station[0].folder, "station_1");
        assert!(m.station[0].shuffle);
        assert_eq!(m.station[0].adat_ids, vec!["0xc8402a6b", "0x27635e05"]);
    }

    #[test]
    fn finds_exact_packet_subslice() {
        let pkt = vec![0xfc, 0x11, 0x22, 0x33, 0x44, 0x55];
        let mut chunk = vec![0xaa; 100];
        chunk[40..46].copy_from_slice(&pkt);
        assert_eq!(find_bytes(&chunk, &pkt), Some(40));
        assert_eq!(find_bytes(&chunk, &[0xfc, 0x99, 0x00]), None);
    }

    #[test]
    fn tracks_adat_ranges_and_matches_streaming_packets() {
        let mut ring = ChunkRing::new();
        let mut header = vec![0u8; 0x80];
        header[0..4].copy_from_slice(b"ADAT");
        header[8..12].copy_from_slice(&2u32.to_le_bytes());
        header[0x1c..0x20].copy_from_slice(&0x2763_5e05_u32.to_le_bytes());
        header[0x64..0x68].copy_from_slice(&8u32.to_le_bytes());
        header[0x68..0x70].copy_from_slice(&BLOCK_COUNT_MARKER);
        ring.record(0x1_0000_0000, &header);

        let mut payload = vec![0u8; 1024];
        let pkt = [0xfc, 0x34, 0xff, 0x41, 0x99, 0xaa, 0xbb, 0xcc];
        payload[200..208].copy_from_slice(&pkt);
        ring.record(0x1_0010_0000, &payload);

        assert_eq!(ring.find_adat(&pkt), Some((0x2763_5e05, 8)));
        assert_eq!(ring.find_adat(&[0xfc, 0x00, 0x00, 0x01]), None);
    }

    #[test]
    fn parses_opus_tags_and_cleans_filenames() {
        assert_eq!(
            pretty_title("01_Expensive_Depression"),
            "Expensive Depression"
        );
        assert_eq!(pretty_title("midnight-drive_mix"), "midnight-drive mix");

        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&4u32.to_le_bytes());
        tags.extend_from_slice(b"test");
        tags.extend_from_slice(&2u32.to_le_bytes());
        let c1 = b"ARTIST=Example Artist";
        let c2 = b"TITLE=Expensive Depression";
        for c in [c1.as_slice(), c2.as_slice()] {
            tags.extend_from_slice(&(c.len() as u32).to_le_bytes());
            tags.extend_from_slice(c);
        }
        let (title, artist) = parse_opus_tags(&tags);
        assert_eq!(title.as_deref(), Some("Expensive Depression"));
        assert_eq!(artist.as_deref(), Some("Example Artist"));
    }

    #[test]
    fn remote_buffering_writes_request_and_plays_once_cached() {
        let dir = tempfile::tempdir().unwrap();
        let cache_file = dir.path().join("cache").join("tr1.opus");
        let tracks = vec![TrackMeta::Remote(RemoteTrack {
            id: "tr1".into(),
            title: "Drive Home".into(),
            artist: "Night Owl".into(),
            path: cache_file.clone(),
        })];
        let mut player = StationPlayer::new("custom_1".into(), tracks, false);
        player.root = dir.path().to_path_buf();

        // While uncached, fill_stereo_f32 emits silence and asks the bridge to cache tr1.
        let mut out = [1.0f32; 8];
        player.fill_stereo_f32(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));
        assert!(player.buffering);
        let req = fs::read_to_string(dir.path().join("bridge/request.toml")).unwrap();
        assert!(req.contains("tr1"));

        // Pause outputs silence and clears when resumed.
        player.paused = true;
        out.fill(0.5);
        player.fill_stereo_f32(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));

        // Write a real cached Ogg Opus file and confirm seamless playback resumes.
        fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        use opus_pure::{Application, OpusEncoder};
        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1);
        head.push(2);
        head.extend_from_slice(&312u16.to_le_bytes());
        head.extend_from_slice(&48_000u32.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes());
        head.push(0);
        let tags = b"OpusTags\x04\x00\x00\x00test\x00\x00\x00\x00";
        let tone: Vec<f32> = (0..960 * 2)
            .map(|i| ((i / 2) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5)
            .collect();
        let mut enc = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let mut pkt = [0u8; 250];
        let n = enc.encode(&tone, 960, &mut pkt).unwrap();
        let mut ogg = Vec::new();
        write_ogg_page(&mut ogg, 7, 0, 0x02, &head);
        write_ogg_page(&mut ogg, 7, 1, 0x00, tags);
        write_ogg_page(&mut ogg, 7, 2, 0x04, &pkt[..n]);
        fs::write(&cache_file, ogg).unwrap();

        player.paused = false;
        let mut pcm = vec![0.0f32; 960 * 2];
        player.fill_stereo_f32(&mut pcm);
        let energy: f32 = pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32;
        assert!(energy > 0.01, "cached remote track decoded, energy={energy}");
        assert!(!player.buffering);
    }

    #[test]
    fn levels_loud_pcm_and_publishes_frequency_spectrum() {
        radio::set_volume_pct(radio::DEFAULT_VOLUME_PCT);
        radio::set_visualizer_str("1");
        radio::note_audio_tick();

        let mut player = StationPlayer::new("gain_test".into(), Vec::new(), false);
        let mut pcm: Vec<f32> = (0..960 * 2)
            .map(|i| ((i / 2) as f32 * 420.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.95)
            .collect();
        let before_peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(before_peak > 0.9);

        for _ in 0..8 {
            for (i, s) in pcm.iter_mut().enumerate() {
                *s = ((i / 2) as f32 * 420.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.95;
            }
            player.finalize_output(&mut pcm);
        }
        let after_peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(
            after_peak > 0.20 && after_peak < 0.45,
            "loud full-scale sine leveled smoothly around -15 dBFS (after_peak={after_peak})"
        );
        // Verify soft_limit engages cleanly without clipping when boosted to 200%.
        radio::set_volume_pct(200);
        for (i, s) in pcm.iter_mut().enumerate() {
            *s = ((i / 2) as f32 * 420.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.95;
        }
        player.finalize_output(&mut pcm);
        let boosted_peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(boosted_peak <= 0.98 && boosted_peak > after_peak);
        radio::set_volume_pct(radio::DEFAULT_VOLUME_PCT);
        let bands = radio::spectrum();
        assert!(
            bands[5] > 100 && bands[5] >= bands[15],
            "420 Hz band (idx 5) energized: {bands:?}"
        );
    }
}
