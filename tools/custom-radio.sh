#!/usr/bin/env bash
set -euo pipefail

# Custom radio mass importer, log scanner, and station mapper for VIctory-xmem.
# Converts arbitrary music folders/files/playlists into local 48 kHz stereo
# .opus (or .wav) playlists under local/custom_radio/ without touching audio.rpf.

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export CUSTOM_RADIO_REPO="$REPO_ROOT"

for cmd in python3 ffmpeg; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "error: required tool '$cmd' not found in PATH" >&2
        exit 1
    fi
done

exec python3 - "$@" <<'PYEOF'
from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

try:
    import tomllib  # type: ignore[import-not-found]
except ModuleNotFoundError:  # pragma: no cover - Python < 3.11 fallback
    tomllib = None

AUDIO_EXTS = {
    ".mp3", ".flac", ".ogg", ".opus", ".m4a", ".aac", ".wav",
    ".wma", ".aiff", ".aif", ".webm", ".alac", ".mka", ".wv", ".ape",
}
PLAYLIST_EXTS = {".m3u", ".m3u8"}

# Known in-game station slots left unmapped by default so users/communities
# can populate verified 32-bit ADAT IDs via `calibrate`, `scan`, or `presets import`.
KNOWN_STATION_SLOTS = [
    "AfroBank FM",
    "Back Country Radio",
    "CircoLoco Records Radio",
    "Cocoteo FM",
    "Dirty South Classics",
    "Emotion 98.3",
    "Flash FM",
    "Gloriana Blues Radio",
    "Honey FM",
    "Kaleidoscope FM",
    "Leonida Jazz Radio",
    "Radio La Ola",
    "Radio On-U",
    "Stockyard FM",
    "Symphony FM",
    "The Chamber 106.6",
    "The Sniper of La Perle",
    "The Vault Radio",
    "The Wipe",
    "V-Rock",
    "Vice City FM",
    "Vice City Rap Radio (VCRR)",
    "WKTT",
    "Worldwide FM",
]

ANSI_RE = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
LOG_LINE_RE = re.compile(
    r"^(?P<ts>\S+)\s+\S+\s+.*?custom_radio:\s+"
    r"(?P<kind>overriding stereo ADAT stream|unmapped stereo ADAT stream)"
    r".*?\bstream=(?P<stream>\d+)\s+adat_id=(?P<adat>0x[0-9a-fA-F]+)"
    r"(?:\s+blocks=(?P<blocks>\d+))?"
    r"(?:.*?\bstation=\"(?P<station>[^\"]*)\")?"
)


def repo_root() -> Path:
    return Path(os.environ.get("CUSTOM_RADIO_REPO", ".")).resolve()


def default_radio_root() -> Path:
    env_dir = os.environ.get("VICTORY_CUSTOM_RADIO_DIR", "").strip()
    if env_dir:
        return Path(env_dir).expanduser()
    return repo_root() / "local" / "custom_radio"


def default_log_path() -> Path:
    return repo_root() / "local" / "run" / "last.log"


def default_run_conf() -> Path:
    return repo_root() / "run.conf"


def sanitize_slug(text: str) -> str:
    slug = re.sub(r"[^A-Za-z0-9]+", "_", text.strip()).strip("_").lower()
    return slug or "custom_station"


def sanitize_track_stem(stem: str) -> str:
    cleaned = re.sub(r"[\\/:*?\"<>|]+", "_", stem)
    cleaned = re.sub(r"\s+", "_", cleaned).strip("._")
    return (cleaned[:96] if len(cleaned) > 96 else cleaned) or "track"


def normalize_adat_id(raw: str) -> str:
    t = raw.strip()
    if t == "*":
        return "*"
    hex_part = t[2:] if t.lower().startswith("0x") else t
    try:
        val = int(hex_part, 16)
    except ValueError as exc:
        raise ValueError(f"invalid 32-bit hex ADAT ID '{raw}' (expected e.g. 0xc8402a6b or '*')") from exc
    if not (0 <= val <= 0xFFFFFFFF):
        raise ValueError(f"ADAT ID out of 32-bit range: '{raw}'")
    return f"0x{val:08x}"


def parse_adat_args(raw_items: list[str]) -> list[str]:
    out: list[str] = []
    seen: set[str] = set()
    for item in raw_items:
        for piece in item.split(","):
            piece = piece.strip()
            if not piece:
                continue
            norm = normalize_adat_id(piece)
            if norm not in seen:
                seen.add(norm)
                out.append(norm)
    return out


def parse_toml_fallback(text: str, section_name: str) -> list[dict]:
    entries: list[dict] = []
    cur: dict | None = None
    in_array = False
    array_key = ""
    array_buf = ""

    def unquote(s: str) -> str:
        s = s.strip()
        if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
            return s[1:-1].replace('\\"', '"').replace("\\\\", "\\")
        return s

    def parse_arr(raw: str) -> list[str]:
        inner = raw.strip().lstrip("[").rstrip("]")
        items = []
        for part in inner.split(","):
            v = unquote(part)
            if v:
                items.append(v)
        return items

    for raw_line in text.splitlines():
        line = raw_line.split("#", 1)[0].strip()
        if not line:
            continue
        if in_array:
            array_buf += " " + line
            if "]" in line:
                assert cur is not None
                cur[array_key] = parse_arr(array_buf)
                in_array = False
            continue
        if line == f"[[{section_name}]]":
            if cur is not None:
                entries.append(cur)
            cur = {}
            continue
        if cur is None or "=" not in line:
            continue
        k, v = (p.strip() for p in line.split("=", 1))
        if v.startswith("["):
            if "]" in v:
                cur[k] = parse_arr(v)
            else:
                in_array = True
                array_key = k
                array_buf = v
        elif v in ("true", "false"):
            cur[k] = v == "true"
        else:
            cur[k] = unquote(v)
    if cur is not None:
        entries.append(cur)
    return entries


def load_stations(root: Path) -> list[dict]:
    path = root / "stations.toml"
    if not path.is_file():
        return []
    text = path.read_text(encoding="utf-8")
    if tomllib is not None:
        data = tomllib.loads(text)
        raw_list = data.get("station", [])
    else:
        raw_list = parse_toml_fallback(text, "station")
    stations: list[dict] = []
    for item in raw_list:
        adats = []
        for a in item.get("adat_ids", []):
            try:
                adats.append(normalize_adat_id(str(a)))
            except ValueError:
                adats.append(str(a))
        stations.append({
            "name": str(item.get("name", "custom_1")),
            "folder": str(item.get("folder", "station_1")),
            "shuffle": bool(item.get("shuffle", False)),
            "adat_ids": adats,
        })
    return stations


def quote_toml(s: str) -> str:
    escaped = s.replace("\\", "\\\\").replace('"', '\\"')
    return f'"{escaped}"'


def save_stations(root: Path, stations: list[dict]) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    path = root / "stations.toml"
    lines = [
        "# Custom radio station manifest for VIctory-xmem (VICTORY_CUSTOM_RADIO=1).",
        "# Managed by tools/custom-radio.sh (you can also edit this file manually).",
        "",
    ]
    for st in stations:
        lines.append("[[station]]")
        lines.append(f"name = {quote_toml(st['name'])}")
        lines.append(f"folder = {quote_toml(st['folder'])}")
        lines.append(f"shuffle = {'true' if st.get('shuffle') else 'false'}")
        adats = st.get("adat_ids", [])
        if not adats:
            lines.append("adat_ids = []")
        elif len(adats) == 1:
            lines.append(f"adat_ids = [{quote_toml(adats[0])}]")
        else:
            lines.append("adat_ids = [")
            for a in adats:
                lines.append(f"    {quote_toml(a)},")
            lines.append("]")
        lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")
    return path


def load_presets(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    text = path.read_text(encoding="utf-8")
    if path.suffix.lower() == ".json":
        obj = json.loads(text)
        out: list[dict] = []
        if isinstance(obj, dict) and "stations" in obj and isinstance(obj["stations"], list):
            items = obj["stations"]
        elif isinstance(obj, dict):
            items = [{"name": k, "adat_ids": v} for k, v in obj.items()]
        elif isinstance(obj, list):
            items = obj
        else:
            raise ValueError(f"unsupported JSON preset schema in {path}")
        for item in items:
            raw_ids = item.get("adat_ids", [])
            if isinstance(raw_ids, str):
                raw_ids = [raw_ids]
            out.append({
                "name": str(item["name"]),
                "note": str(item.get("note", "")),
                "adat_ids": parse_adat_args([str(x) for x in raw_ids]),
            })
        return out

    if tomllib is not None:
        data = tomllib.loads(text)
        raw_list = data.get("preset") or data.get("station") or []
    else:
        raw_list = parse_toml_fallback(text, "preset") or parse_toml_fallback(text, "station")
    presets: list[dict] = []
    for item in raw_list:
        presets.append({
            "name": str(item.get("name", "")),
            "note": str(item.get("note", "")),
            "adat_ids": parse_adat_args([str(x) for x in item.get("adat_ids", [])]),
        })
    return [p for p in presets if p["name"]]


def save_presets(path: Path, presets: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = [
        "# Station name -> ADAT ID presets (git-ignored under local/custom_radio/).",
        "# Leave unmapped entries blank or populate them with `./tools/custom-radio.sh calibrate`",
        "# or `./tools/custom-radio.sh presets save <station> --as \"Station Name\"`.",
        "",
    ]
    for p in presets:
        lines.append("[[preset]]")
        lines.append(f"name = {quote_toml(p['name'])}")
        if p.get("note"):
            lines.append(f"note = {quote_toml(p['note'])}")
        adats = p.get("adat_ids", [])
        if not adats:
            lines.append("adat_ids = []")
        elif len(adats) == 1:
            lines.append(f"adat_ids = [{quote_toml(adats[0])}]")
        else:
            lines.append("adat_ids = [")
            for a in adats:
                lines.append(f"    {quote_toml(a)},")
            lines.append("]")
        lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")


def find_preset(presets: list[dict], query: str) -> dict:
    q = query.strip().lower()
    exact = [p for p in presets if p["name"].lower() == q]
    if len(exact) == 1:
        return exact[0]
    slug_match = [p for p in presets if sanitize_slug(p["name"]) == sanitize_slug(query)]
    if len(slug_match) == 1:
        return slug_match[0]
    partial = [p for p in presets if q in p["name"].lower()]
    if len(partial) == 1:
        return partial[0]
    if len(partial) > 1:
        names = ", ".join(p["name"] for p in partial)
        raise SystemExit(f"error: preset '{query}' is ambiguous; matches: {names}")
    raise SystemExit(
        f"error: preset '{query}' not found in station-presets.toml "
        "(run `presets init` or `presets list`)"
    )


def set_run_conf_custom_radio(run_conf: Path, enabled: bool) -> None:
    desired = f"VICTORY_CUSTOM_RADIO={'1' if enabled else '0'}"
    if not run_conf.is_file():
        default_conf = repo_root() / "run.conf.default"
        if default_conf.is_file():
            run_conf.write_text(default_conf.read_text(encoding="utf-8"), encoding="utf-8")
        else:
            run_conf.write_text(f"{desired}\n", encoding="utf-8")
    lines = run_conf.read_text(encoding="utf-8").splitlines()
    replaced = False
    new_lines: list[str] = []
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("VICTORY_CUSTOM_RADIO=") or stripped.startswith("#VICTORY_CUSTOM_RADIO="):
            if not replaced:
                new_lines.append(desired)
                replaced = True
        else:
            new_lines.append(line)
    if not replaced:
        if new_lines and new_lines[-1] != "":
            new_lines.append("")
        new_lines.append("# Override mapped radio ADAT streams with local playlists in local/custom_radio/.")
        new_lines.append(desired)
    run_conf.write_text("\n".join(new_lines) + "\n", encoding="utf-8")


def collect_audio_sources(inputs: list[str]) -> list[Path]:
    found: list[Path] = []
    seen: set[Path] = set()

    def add_audio(p: Path) -> None:
        rp = p.resolve()
        if rp not in seen:
            seen.add(rp)
            found.append(rp)

    def read_playlist(pl: Path) -> None:
        base = pl.parent
        for raw in pl.read_text(encoding="utf-8", errors="replace").splitlines():
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            target = Path(line)
            if not target.is_absolute():
                target = base / target
            if target.is_file() and target.suffix.lower() in AUDIO_EXTS:
                add_audio(target)
            elif not target.exists():
                print(f"warn: playlist entry missing: {target}", file=sys.stderr)

    for raw in inputs:
        p = Path(raw).expanduser()
        if not p.exists():
            raise SystemExit(f"error: input path does not exist: {p}")
        if p.is_file():
            ext = p.suffix.lower()
            if ext in PLAYLIST_EXTS:
                read_playlist(p)
            elif ext in AUDIO_EXTS:
                add_audio(p)
            else:
                print(f"warn: skipping unsupported file type: {p}", file=sys.stderr)
        elif p.is_dir():
            for child in sorted(p.rglob("*")):
                if child.is_file() and child.suffix.lower() in AUDIO_EXTS:
                    add_audio(child)
    return found


def next_track_index(folder: Path) -> int:
    if not folder.is_dir():
        return 1
    max_idx = 0
    existing_count = 0
    for item in folder.iterdir():
        if item.is_file() and item.suffix.lower() in {".opus", ".wav"}:
            existing_count += 1
            m = re.match(r"^(\d+)_", item.name)
            if m:
                max_idx = max(max_idx, int(m.group(1)))
    return max(max_idx, existing_count) + 1


def convert_one(
    src: Path,
    dst: Path,
    fmt: str,
    bitrate: str,
    normalize: bool,
) -> tuple[Path, int]:
    dst.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{dst.stem}.", suffix=dst.suffix, dir=str(dst.parent))
    os.close(fd)
    tmp = Path(tmp_name)
    try:
        cmd = [
            "ffmpeg", "-y", "-v", "error", "-nostdin",
            "-i", str(src),
            "-vn",
            "-ar", "48000",
            "-ac", "2",
        ]
        if normalize:
            cmd.extend(["-af", "loudnorm=I=-14:TP=-1.5:LRA=11"])
        if fmt == "opus":
            cmd.extend([
                "-c:a", "libopus",
                "-b:a", bitrate,
                "-vbr", "on",
                "-compression_level", "10",
                "-application", "audio",
            ])
        else:
            cmd.extend(["-c:a", "pcm_f32le"])
        cmd.append(str(tmp))
        proc = subprocess.run(cmd, capture_output=True, text=True)
        if proc.returncode != 0:
            raise RuntimeError(proc.stderr.strip() or f"ffmpeg exited {proc.returncode}")
        os.replace(tmp, dst)
        return dst, dst.stat().st_size
    except Exception:
        if tmp.exists():
            tmp.unlink()
        raise


def parse_log_line(raw_line: str, line_no: int = 0) -> dict | None:
    clean = ANSI_RE.sub("", raw_line).rstrip("\r\n")
    m = LOG_LINE_RE.search(clean)
    if not m:
        return None
    return {
        "line": line_no,
        "ts": m.group("ts"),
        "kind": "overriding" if m.group("kind").startswith("overriding") else "unmapped",
        "stream": int(m.group("stream")),
        "adat_id": m.group("adat").lower(),
        "blocks": int(m.group("blocks")) if m.group("blocks") else None,
        "station": m.group("station"),
    }


def parse_log_events(log_path: Path) -> list[dict]:
    if not log_path.is_file():
        raise SystemExit(f"error: log file not found: {log_path} (launch the game once with VICTORY_CUSTOM_RADIO=1 first)")
    events: list[dict] = []
    with log_path.open("r", encoding="utf-8", errors="replace") as fh:
        for line_no, line in enumerate(fh, start=1):
            ev = parse_log_line(line, line_no)
            if ev is not None:
                events.append(ev)
    return events


def format_size(num_bytes: int) -> str:
    val = float(num_bytes)
    for unit in ("B", "KiB", "MiB", "GiB"):
        if val < 1024.0 or unit == "GiB":
            return f"{val:.1f} {unit}" if unit != "B" else f"{int(val)} B"
        val /= 1024.0
    return f"{num_bytes} B"


def cmd_import(args: argparse.Namespace) -> None:
    root: Path = args.root
    presets_path = root / "station-presets.toml"
    presets = load_presets(presets_path) if presets_path.is_file() else []

    preset_obj = find_preset(presets, args.preset) if args.preset else None
    if args.station:
        station_name = args.station
    elif preset_obj is not None:
        station_name = sanitize_slug(preset_obj["name"])
    else:
        station_name = "custom_1"

    stations = load_stations(root)
    existing = next((s for s in stations if s["name"] == station_name), None)

    default_folder = (
        existing["folder"]
        if existing is not None
        else ("station_1" if station_name == "custom_1" else sanitize_slug(station_name))
    )
    folder_rel = args.folder or default_folder
    if os.path.isabs(folder_rel) or ".." in Path(folder_rel).parts:
        raise SystemExit(f"error: --folder must stay inside {root} (got '{folder_rel}')")
    dest_dir = root / folder_rel

    cli_adats = parse_adat_args(args.adat) if args.adat else []
    if args.all:
        cli_adats = ["*"]

    if cli_adats:
        if args.replace_adats or existing is None:
            adats = cli_adats
        else:
            adats = list(existing["adat_ids"])
            for a in cli_adats:
                if a not in adats:
                    adats.append(a)
    elif preset_obj is not None:
        if not preset_obj["adat_ids"]:
            print(
                f"warn: preset '{preset_obj['name']}' has no ADAT IDs yet; "
                "run `scan` + `bind` after tuning that station in-game.",
                file=sys.stderr,
            )
        adats = list(preset_obj["adat_ids"])
        if existing is not None and not args.replace_adats:
            for a in existing["adat_ids"]:
                if a not in adats:
                    adats.insert(0, a)
    elif existing is not None:
        adats = list(existing["adat_ids"])
    else:
        adats = []

    if args.shuffle is True:
        shuffle = True
    elif args.shuffle is False:
        shuffle = False
    elif existing is not None:
        shuffle = bool(existing["shuffle"])
    else:
        shuffle = False

    sources = collect_audio_sources(args.sources)
    if not sources:
        raise SystemExit("error: no supported audio files found in the given paths")

    start_idx = 1 if args.clear else next_track_index(dest_dir)
    width = max(2, len(str(start_idx + len(sources))))
    jobs = args.jobs or min(8, os.cpu_count() or 4)

    plan: list[tuple[Path, Path]] = []
    for offset, src in enumerate(sources):
        idx = start_idx + offset
        stem = sanitize_track_stem(src.stem)
        dst = dest_dir / f"{idx:0{width}d}_{stem}.{args.format}"
        plan.append((src, dst))

    print(
        f"Importing {len(plan)} track(s) -> station '{station_name}' "
        f"({dest_dir}) as {args.format.upper()}"
        + (f" @ {args.bitrate}" if args.format == "opus" else "")
        + (" [loudnorm]" if args.normalize else "")
    )
    if args.dry_run:
        for src, dst in plan:
            print(f"  [dry-run] {src} -> {dst.name}")
        return

    if args.clear and dest_dir.is_dir():
        for old in dest_dir.iterdir():
            if old.is_file() and old.suffix.lower() in {".opus", ".wav"}:
                old.unlink()

    t0 = time.monotonic()
    total_bytes = 0
    errors: list[tuple[Path, str]] = []
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        future_map = {
            pool.submit(convert_one, src, dst, args.format, args.bitrate, args.normalize): (src, dst)
            for src, dst in plan
        }
        done_count = 0
        for fut in as_completed(future_map):
            src, dst = future_map[fut]
            done_count += 1
            try:
                out_path, sz = fut.result()
                total_bytes += sz
                print(f"  [{done_count}/{len(plan)}] {out_path.name} ({format_size(sz)})")
            except Exception as exc:
                errors.append((src, str(exc)))
                print(f"  [FAIL] {src}: {exc}", file=sys.stderr)

    new_entry = {
        "name": station_name,
        "folder": folder_rel,
        "shuffle": shuffle,
        "adat_ids": adats,
    }
    if existing is not None:
        existing.update(new_entry)
    else:
        stations.append(new_entry)
    manifest_path = save_stations(root, stations)

    if not args.no_enable:
        set_run_conf_custom_radio(args.run_conf, True)

    elapsed = time.monotonic() - t0
    print(
        f"Done in {elapsed:.1f}s: {len(plan) - len(errors)} converted "
        f"({format_size(total_bytes)}), {len(errors)} failed."
    )
    print(f"Manifest: {manifest_path}")
    if adats:
        print(f"Bound ADAT IDs for '{station_name}': {', '.join(adats)}")
    else:
        print(
            f"Note: '{station_name}' has no ADAT IDs bound yet. Play once, tune to the "
            "station you want to replace for 3-5 seconds, then run:\n"
            f"  ./tools/custom-radio.sh scan\n"
            f"  ./tools/custom-radio.sh bind {station_name} --last"
        )
    if errors:
        raise SystemExit(1)


def cmd_scan(args: argparse.Namespace) -> None:
    events = parse_log_events(args.log)
    if not events:
        print(f"No custom_radio ADAT events found in {args.log}.")
        print("Ensure VICTORY_CUSTOM_RADIO=1 in run.conf and enter a vehicle / play radio once.")
        return

    stations = load_stations(args.root)
    adat_to_station: dict[str, list[str]] = {}
    for st in stations:
        for a in st["adat_ids"]:
            adat_to_station.setdefault(a.lower(), []).append(st["name"])

    summary: dict[str, dict] = {}
    filtered_timeline: list[dict] = []
    for ev in events:
        blocks = ev["blocks"]
        is_radio = blocks is None or blocks >= args.min_blocks
        if args.all or is_radio:
            filtered_timeline.append(ev)
        rec = summary.setdefault(ev["adat_id"], {
            "adat_id": ev["adat_id"],
            "blocks": blocks,
            "hits": 0,
            "first_ts": ev["ts"],
            "last_ts": ev["ts"],
            "mapped_to": adat_to_station.get(ev["adat_id"], []),
        })
        rec["hits"] += 1
        rec["last_ts"] = ev["ts"]
        if blocks is not None:
            rec["blocks"] = blocks if rec["blocks"] is None else max(rec["blocks"], blocks)

    rows = sorted(summary.values(), key=lambda r: (r["last_ts"], r["hits"]), reverse=True)
    if not args.all:
        shown = [r for r in rows if r["blocks"] is None or r["blocks"] >= args.min_blocks]
    else:
        shown = rows

    print(f"Scanned {len(events)} ADAT event(s) from {args.log}")
    print(
        f"{'ADAT ID':<12} {'Blocks':>6} {'Hits':>5} {'Last Seen':<28} {'Mapped Station(s)'}"
    )
    print("-" * 80)
    for r in shown:
        b_str = "?" if r["blocks"] is None else str(r["blocks"])
        tag = ""
        if r["blocks"] is not None and r["blocks"] < args.min_blocks:
            tag = " [short/ambient]"
        mapped = ", ".join(r["mapped_to"]) if r["mapped_to"] else "(unmapped)"
        print(f"{r['adat_id']:<12} {b_str:>6} {r['hits']:>5} {r['last_ts']:<28} {mapped}{tag}")

    hidden_short = len(rows) - len(shown)
    if hidden_short > 0:
        print(f"\n({hidden_short} shorter stream(s) with blocks < {args.min_blocks} hidden; pass --all to view.)")

    if filtered_timeline:
        print("\nChronological order (most helpful when cycling stations one by one):")
        for ev in filtered_timeline[-20:]:
            b_str = "?" if ev["blocks"] is None else f"{ev['blocks']}blk"
            st_str = f" -> {ev['station']}" if ev["station"] else ""
            print(f"  {ev['ts']}  {ev['adat_id']}  ({b_str}){st_str}")


def cmd_bind(args: argparse.Namespace) -> None:
    root: Path = args.root
    stations = load_stations(root)
    st = next((s for s in stations if s["name"] == args.station), None)

    new_ids: list[str] = []
    if args.adat_ids:
        new_ids.extend(parse_adat_args(args.adat_ids))
    if args.last:
        events = parse_log_events(args.log)
        candidates = [
            e for e in events
            if e["blocks"] is None or e["blocks"] >= args.min_blocks
        ]
        if not candidates:
            raise SystemExit(f"error: no stereo ADAT streams with blocks >= {args.min_blocks} found in {args.log}")
        picked = candidates[-1]["adat_id"]
        if picked not in new_ids:
            new_ids.append(picked)
        print(f"Picked most recent stereo ADAT from {args.log}: {picked}")
    if args.from_preset:
        presets = load_presets(root / "station-presets.toml")
        p = find_preset(presets, args.from_preset)
        if not p["adat_ids"]:
            raise SystemExit(f"error: preset '{p['name']}' has no ADAT IDs mapped yet")
        for a in p["adat_ids"]:
            if a not in new_ids:
                new_ids.append(a)

    if not new_ids and args.shuffle is None:
        raise SystemExit("error: pass ADAT IDs, --last, --from-preset, or --shuffle/--no-shuffle")

    if st is None:
        folder = "station_1" if args.station == "custom_1" else sanitize_slug(args.station)
        (root / folder).mkdir(parents=True, exist_ok=True)
        st = {
            "name": args.station,
            "folder": folder,
            "shuffle": bool(args.shuffle) if args.shuffle is not None else False,
            "adat_ids": [],
        }
        stations.append(st)
    elif args.shuffle is not None:
        st["shuffle"] = bool(args.shuffle)

    if new_ids:
        if args.replace:
            st["adat_ids"] = new_ids
        else:
            for a in new_ids:
                if a not in st["adat_ids"]:
                    st["adat_ids"].append(a)

    for other in stations:
        if other["name"] != st["name"]:
            overlap = set(other["adat_ids"]) & set(st["adat_ids"])
            if overlap:
                print(
                    f"warn: ADAT ID(s) {', '.join(sorted(overlap))} also mapped to '{other['name']}'; "
                    "later [[station]] overrides earlier in stations.toml",
                    file=sys.stderr,
                )

    manifest_path = save_stations(root, stations)
    print(f"Updated '{st['name']}' in {manifest_path}: shuffle={st['shuffle']}, adat_ids={st['adat_ids']}")


def cmd_unbind(args: argparse.Namespace) -> None:
    root: Path = args.root
    stations = load_stations(root)
    st = next((s for s in stations if s["name"] == args.station), None)
    if st is None:
        raise SystemExit(f"error: station '{args.station}' not found in {root / 'stations.toml'}")
    if args.all:
        st["adat_ids"] = []
    else:
        targets = set(parse_adat_args(args.adat_ids))
        st["adat_ids"] = [a for a in st["adat_ids"] if a not in targets]
    manifest_path = save_stations(root, stations)
    print(f"Updated '{st['name']}' in {manifest_path}: adat_ids={st['adat_ids']}")


def cmd_presets(args: argparse.Namespace) -> None:
    root: Path = args.root
    presets_path = root / "station-presets.toml"
    presets = load_presets(presets_path)

    sub = args.presets_cmd
    if sub == "list":
        if not presets:
            print(f"No presets at {presets_path}. Run `./tools/custom-radio.sh presets init` or `presets import <file>`.")
            return
        print(f"{'Station Name':<30} {'ADAT IDs'}")
        print("-" * 72)
        for p in presets:
            ids = ", ".join(p["adat_ids"]) if p["adat_ids"] else "(unmapped)"
            note = f"  # {p['note']}" if p.get("note") else ""
            print(f"{p['name']:<30} {ids}{note}")
        return

    if sub == "init":
        by_key = {p["name"].lower(): p for p in presets}
        added = 0
        for name in KNOWN_STATION_SLOTS:
            if name.lower() not in by_key:
                presets.append({"name": name, "note": "", "adat_ids": []})
                added += 1
        save_presets(presets_path, presets)
        print(f"Initialized {presets_path} ({added} new slot(s), {len(presets)} total).")
        return

    if sub == "import":
        incoming = load_presets(Path(args.file).expanduser())
        by_key = {p["name"].lower(): p for p in presets}
        for item in incoming:
            cur = by_key.get(item["name"].lower())
            if cur is None:
                presets.append(item)
                by_key[item["name"].lower()] = item
            else:
                for a in item["adat_ids"]:
                    if a not in cur["adat_ids"]:
                        cur["adat_ids"].append(a)
                if item.get("note") and not cur.get("note"):
                    cur["note"] = item["note"]
        save_presets(presets_path, presets)
        print(f"Imported {len(incoming)} preset(s) into {presets_path}.")
        return

    if sub == "export":
        if not presets:
            raise SystemExit(f"error: no presets to export at {presets_path}")
        out = Path(args.file).expanduser()
        save_presets(out, presets)
        print(f"Exported {len(presets)} preset(s) -> {out}")
        return

    if sub == "save":
        stations = load_stations(root)
        st = next((s for s in stations if s["name"] == args.station), None)
        if st is None:
            raise SystemExit(f"error: station '{args.station}' not found")
        if not st["adat_ids"]:
            raise SystemExit(f"error: station '{args.station}' has no ADAT IDs to save")
        target = next((p for p in presets if p["name"].lower() == args.as_name.lower()), None)
        if target is None:
            presets.append({
                "name": args.as_name,
                "note": args.note or "",
                "adat_ids": list(st["adat_ids"]),
            })
        else:
            for a in st["adat_ids"]:
                if a not in target["adat_ids"]:
                    target["adat_ids"].append(a)
            if args.note:
                target["note"] = args.note
        save_presets(presets_path, presets)
        print(f"Saved ADAT IDs from '{st['name']}' under preset '{args.as_name}' in {presets_path}.")


def cmd_calibrate(args: argparse.Namespace) -> None:
    root: Path = args.root
    presets_path = root / "station-presets.toml"
    presets = load_presets(presets_path)
    if not presets:
        presets = [{"name": n, "note": "", "adat_ids": []} for n in KNOWN_STATION_SLOTS]

    log_path: Path = args.log
    offset = log_path.stat().st_size if (not args.from_start and log_path.is_file()) else 0
    seen_adats: set[str] = set()

    print("Interactive station calibration")
    print(f"Watching log: {log_path}")
    print("Tip: in-game, tune to ONE station you want to identify for 3-5 seconds.")
    while True:
        print("\nKnown preset slots (or type any custom station name, 'r' to rescan log, 'q' to quit):")
        for idx, p in enumerate(presets, start=1):
            mark = f"[{', '.join(p['adat_ids'])}]" if p["adat_ids"] else "[ ]"
            print(f"  {idx:2d}. {p['name']:<28} {mark}")
        ans = input("\nTune a station in-game, then press Enter to check new ADAT IDs (or 'q' to finish): ").strip()
        if ans.lower() == "q":
            break
        if not log_path.is_file():
            print(f"  waiting for {log_path} to be created...")
            continue
        size = log_path.stat().st_size
        if size < offset:
            offset = 0
        with log_path.open("r", encoding="utf-8", errors="replace") as fh:
            fh.seek(offset)
            chunk = fh.read()
            offset = fh.tell()

        fresh: list[dict] = []
        for line in chunk.splitlines():
            ev = parse_log_line(line)
            if ev is None:
                continue
            adat = ev["adat_id"]
            blocks = ev["blocks"]
            if (blocks is None or blocks >= args.min_blocks) and adat not in seen_adats:
                seen_adats.add(adat)
                fresh.append({"adat_id": adat, "blocks": blocks, "ts": ev["ts"]})
        if not fresh:
            print("  no new multi-block stereo ADAT stream detected yet (wait ~3s on a new station and press Enter).")
            continue

        for item in fresh:
            b_str = "?" if item["blocks"] is None else f"{item['blocks']} blocks"
            choice = input(
                f"  Detected {item['adat_id']} ({b_str} at {item['ts']}). "
                "Enter preset # or station name (Enter to skip): "
            ).strip()
            if not choice:
                continue
            if choice.isdigit() and 1 <= int(choice) <= len(presets):
                target = presets[int(choice) - 1]
            else:
                target = next((p for p in presets if p["name"].lower() == choice.lower()), None)
                if target is None:
                    target = {"name": choice, "note": "", "adat_ids": []}
                    presets.append(target)
            if item["adat_id"] not in target["adat_ids"]:
                target["adat_ids"].append(item["adat_id"])
            save_presets(presets_path, presets)
            print(f"  -> recorded {item['adat_id']} under '{target['name']}'")


def cmd_list(args: argparse.Namespace) -> None:
    root: Path = args.root
    run_conf = args.run_conf
    enabled_str = "unset"
    if run_conf.is_file():
        for line in run_conf.read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if s.startswith("VICTORY_CUSTOM_RADIO="):
                enabled_str = s.split("=", 1)[1].strip() or "(empty)"
                break
    print(f"Radio root: {root}")
    print(f"run.conf VICTORY_CUSTOM_RADIO={enabled_str}")
    stations = load_stations(root)
    if not stations:
        print("No stations configured in stations.toml yet.")
        return
    for st in stations:
        folder = root / st["folder"]
        tracks = [
            p for p in (folder.iterdir() if folder.is_dir() else [])
            if p.is_file() and p.suffix.lower() in {".opus", ".wav"}
        ]
        total_sz = sum(p.stat().st_size for p in tracks)
        adats = ", ".join(st["adat_ids"]) if st["adat_ids"] else "(none)"
        print(f"\n[[station]] {st['name']}")
        print(f"  folder : {st['folder']} ({len(tracks)} track(s), {format_size(total_sz)})")
        print(f"  shuffle: {st['shuffle']}")
        print(f"  adats  : {adats}")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="tools/custom-radio.sh",
        description="Mass-import music and map radio ADAT streams for VIctory-xmem.",
    )
    p.add_argument("--root", type=Path, default=default_radio_root(), help="custom radio directory (default: local/custom_radio)")
    p.add_argument("--run-conf", type=Path, default=default_run_conf(), help="path to run.conf")

    sub = p.add_subparsers(dest="cmd", required=True)

    imp = sub.add_parser("import", help="convert files, directories, or .m3u playlists into a station")
    imp.add_argument("sources", nargs="+", help="audio files, directories (recursive), or .m3u/.m3u8 playlists")
    imp.add_argument("--station", help="station name in stations.toml (default: custom_1 or --preset slug)")
    imp.add_argument("--preset", help="station name from local/custom_radio/station-presets.toml")
    imp.add_argument("--folder", help="subfolder under --root (default: derived from --station)")
    imp.add_argument("--format", choices=["opus", "wav"], default="opus", help="output audio format (default: opus)")
    imp.add_argument("--bitrate", default="192k", help="Opus target bitrate (default: 192k)")
    imp.add_argument("--normalize", action="store_true", help="apply EBU R128 loudness normalization (-14 LUFS)")
    imp.add_argument("--shuffle", dest="shuffle", action="store_true", default=None, help="enable shuffle on this station")
    imp.add_argument("--no-shuffle", dest="shuffle", action="store_false", help="disable shuffle on this station")
    imp.add_argument("--adat", nargs="*", default=[], help="ADAT hex ID(s) (e.g. 0xc8402a6b) or '*'")
    imp.add_argument("--all", action="store_true", help="bind '*' (override all stereo ADAT streams)")
    imp.add_argument("--replace-adats", action="store_true", help="replace existing station ADAT IDs instead of merging")
    imp.add_argument("--clear", action="store_true", help="remove existing tracks in the target station folder first")
    imp.add_argument("--jobs", type=int, help="parallel ffmpeg jobs")
    imp.add_argument("--dry-run", action="store_true", help="print planned imports without converting")
    imp.add_argument("--no-enable", action="store_true", help="do not modify run.conf")

    sc = sub.add_parser("scan", help="list observed stereo ADAT IDs from local/run/last.log")
    sc.add_argument("--log", type=Path, default=default_log_path(), help="path to Victory log file")
    sc.add_argument("--min-blocks", type=int, default=3, help="hide short streams with fewer than N 512 KiB blocks (default: 3)")
    sc.add_argument("--all", action="store_true", help="show all stereo ADAT IDs including short ambient streams")

    bn = sub.add_parser("bind", help="bind ADAT ID(s) or a station preset to a custom station")
    bn.add_argument("station", help="station name in stations.toml")
    bn.add_argument("adat_ids", nargs="*", help="ADAT hex IDs (0x...) or '*'")
    bn.add_argument("--last", action="store_true", help="bind the most recent radio-sized ADAT ID in last.log")
    bn.add_argument("--log", type=Path, default=default_log_path(), help="log file used by --last")
    bn.add_argument("--min-blocks", type=int, default=3, help="minimum block count for --last (default: 3)")
    bn.add_argument("--from-preset", help="pull ADAT IDs from a named preset in station-presets.toml")
    bn.add_argument("--replace", action="store_true", help="replace existing ADAT IDs instead of appending")
    bn.add_argument("--shuffle", dest="shuffle", action="store_true", default=None, help="enable shuffle")
    bn.add_argument("--no-shuffle", dest="shuffle", action="store_false", help="disable shuffle")

    ub = sub.add_parser("unbind", help="remove ADAT ID(s) from a custom station")
    ub.add_argument("station", help="station name in stations.toml")
    ub.add_argument("adat_ids", nargs="*", help="ADAT hex IDs to remove")
    ub.add_argument("--all", action="store_true", help="remove all ADAT IDs from this station")

    pr = sub.add_parser("presets", help="manage named in-game station -> ADAT ID presets")
    pr_sub = pr.add_subparsers(dest="presets_cmd", required=True)
    pr_sub.add_parser("list", help="list station presets")
    pr_sub.add_parser("init", help="create unmapped preset slots in station-presets.toml")
    pr_imp = pr_sub.add_parser("import", help="merge a TOML or JSON preset map into station-presets.toml")
    pr_imp.add_argument("file", help="preset .toml or .json file")
    pr_exp = pr_sub.add_parser("export", help="export station-presets.toml for sharing")
    pr_exp.add_argument("file", help="destination .toml file")
    pr_sav = pr_sub.add_parser("save", help="save an existing station's ADAT IDs under a preset name")
    pr_sav.add_argument("station", help="existing station name in stations.toml")
    pr_sav.add_argument("--as", dest="as_name", required=True, help="in-game station name (e.g. 'Flash FM')")
    pr_sav.add_argument("--note", help="optional genre/note")

    cal = sub.add_parser("calibrate", help="interactively label ADAT IDs while tuning stations in-game")
    cal.add_argument("--log", type=Path, default=default_log_path(), help="path to Victory log file")
    cal.add_argument("--min-blocks", type=int, default=3, help="minimum 512 KiB block count (default: 3)")
    cal.add_argument("--from-start", action="store_true", help="read from start of existing log instead of tailing EOF")

    sub.add_parser("list", help="show configured custom stations and tracks")
    sub.add_parser("enable", help="set VICTORY_CUSTOM_RADIO=1 in run.conf")
    sub.add_parser("disable", help="set VICTORY_CUSTOM_RADIO=0 in run.conf")

    return p


def main() -> None:
    parser = build_parser()
    args = parser.parse_args()
    if args.cmd == "import":
        cmd_import(args)
    elif args.cmd == "scan":
        cmd_scan(args)
    elif args.cmd == "bind":
        cmd_bind(args)
    elif args.cmd == "unbind":
        cmd_unbind(args)
    elif args.cmd == "presets":
        cmd_presets(args)
    elif args.cmd == "calibrate":
        cmd_calibrate(args)
    elif args.cmd == "list":
        cmd_list(args)
    elif args.cmd == "enable":
        set_run_conf_custom_radio(args.run_conf, True)
        print(f"Enabled VICTORY_CUSTOM_RADIO=1 in {args.run_conf}")
    elif args.cmd == "disable":
        set_run_conf_custom_radio(args.run_conf, False)
        print(f"Disabled VICTORY_CUSTOM_RADIO=0 in {args.run_conf}")


if __name__ == "__main__":
    main()
PYEOF
