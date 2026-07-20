## Context

Mason Gallery's desktop backend already has a complete pipeline for "container of images" sources: the unified `sources` table, scan-time thumbnail generation into `<cache-dir>/thumbs/`, on-demand original extraction into `<cache-dir>/extracted/` (or a tempfile in `no-cache` mode), per-entry extract locks, LRU accounting, and split `/image` + `/thumb` HTTP endpoints. Archives exercise all of it. A video file is structurally the same thing: a container whose "entries" are its keyframes. Today keyframe viewing happens through an external script (`~/Scripts/keyframes.command`) that dumps permanent JPEG folders into `~/Pictures/Thumbnails/` — the artifact this change eliminates.

Reusing IINA's `thumb_cache` was investigated and rejected: it stores even-interval seek previews (not I-frames) in an undocumented concatenated-JPEG binary format, only for videos IINA has played, evicted at IINA's own cap.

## Goals / Non-Goals

**Goals:**
- Open a video (or a folder containing videos) and see its keyframes in the grid, with the normal viewer experience.
- Zero user-visible artifacts: everything lives in the app's existing managed cache, subject to existing `CachePolicy` (including `no-cache`).
- Reuse the archive pipeline's shapes end-to-end so the frontend grid/viewer need no changes.

**Non-Goals:**
- Web target support (no ffmpeg in the browser).
- Bundling ffmpeg with the app.
- Non-keyframe (arbitrary timestamp) extraction, video playback, audio/subtitles.
- Deleting/retiring `~/Scripts/keyframes.command` (outside the repo).

## Decisions

### D1: Shell out to ffmpeg/ffprobe rather than linking a decoder crate
Spawn `ffprobe`/`ffmpeg` as child processes (like the existing script does), discovered on `PATH` plus known Homebrew prefixes (`/opt/homebrew/bin`, `/usr/local/bin`) since GUI apps don't inherit the shell `PATH`.
- *Alternative — `ffmpeg-next` (FFI bindings)*: rejected; adds a heavy native build dependency to every CI/dev build, complicates bundling, and crashes take the app down instead of one child process.
- *Alternative — pure-Rust decoders*: no crate covers H.264/H.265/VP9/AV1 across all target containers.
- Absence of the binaries degrades gracefully: videos are skipped, settings shows a `brew install ffmpeg` hint via a capability probe command.

### D2: Entry identity is `(video content_hash, pts)`, URI is `video:///<path>?ts=<pts>`
Keyframes are identified by presentation timestamp in stream time-base units — stable across rescans of an unmodified file, cheap to obtain from packet metadata. The `entry_path` stored in `thumbnails`/`extracted` rows is the string `ts=<pts>`; entry-hash derivation is unchanged. Query-parameter form (`?ts=`) avoids colliding with the `#fragment` convention used by `archive:///` and survives `encodeURIComponent` round-trips identically.
- *Alternative — frame index*: fragile; index shifts if probing parameters change.
- *Alternative — wall-clock seconds*: float formatting instability across ffprobe versions.

### D3: Keyframe enumeration reads packet metadata only
`ffprobe -select_streams v:0 -show_packets` (JSON output), filtering packets with the `K` flag, plus one `-show_streams` call for dimensions and time base. No frames are decoded during enumeration, so probing even a 2-hour file is I/O-bound and fast. Entry count and dimensions are known before any decoding starts.

### D4: Scan-time thumbnails decode each keyframe once via a single streaming ffmpeg pass
For thumbnail generation the scan runs one ffmpeg process per video with `-skip_frame nokey -fps_mode passthrough`, decoding keyframes in sequence (exactly the script's approach — one pass, no per-frame seeks). Each decoded frame is resized to all configured `thumbnailSizes` in-process (reusing the existing WebP encode path in `thumbnail_service`) and written to the normal thumbs layout. Batches of entries are emitted over `images:batch` as their thumbnails complete, so the grid fills progressively like an archive scan.
- *Alternative — lazy per-keyframe thumbnails via the folder pipeline*: rejected; per-request `ffmpeg -ss` seeks are far more expensive than one streaming pass, and archives (the pattern we mirror) also thumbnail at scan time.
- Cancellation: the scan holds the child process handle and kills it if the scan is cancelled.

### D5: Full-res extraction is a single keyframe-accurate seek, behind existing policy machinery
`GET /image?path=video:///...` → `image_service` recognizes the scheme and calls the new `video_service::extract_frame(video, pts)`, which runs `ffmpeg -ss <pts_seconds> -i <video> -frames:v 1 -q:v 2` (input-side seek lands on the keyframe exactly, decodes one frame) writing JPEG to either the extracted-cache path or a tempfile per the effective `CachePolicy`. The existing `ExtractResult` variants, per-entry `ExtractLocks`, LRU eviction, `minFileSize` skip, and cache-clear commands apply unchanged. Extracted frames are JPEG `-q:v 2` — visually lossless for photographic content and what the script produced.

### D6: Feature gated by `videoKeyframes: "off" | "on"`, default off; desktop-only capability
A Movies folder expanding into tens of thousands of grid tiles must be opt-in. The setting lives in `useSettingsStore` (persisted via the platform service) and is passed to `scan_directory`/sync'd to the backend like `cachePolicy`. `PlatformService.capabilities` gains `canScanVideos` (desktop: true iff ffmpeg found; web: false), which gates both the settings control and the scan behavior.
- *Alternative — always-on*: rejected as a UX footgun; the user explicitly wants keyframes only when they ask for them.

### D7: Videos in folder scans mirror archive inline expansion; no locked-placeholder analogue
`scan_directory` treats a video like an unlocked archive: upsert source, enumerate, thumbnail, emit at the file's sort position (entries ordered by ascending `ts`). There is no analogue of the locked-archive placeholder — an unreadable/corrupt video is logged and skipped. Migration detection reuses the archive path (`identity_segment` + `size_hint`), which the sources table supports without schema change.

### D8: No database schema change
`kind='video'` is a new value in an existing column (the CHECK constraint, if present, is relaxed in place — additive). `thumbnails`/`extracted`/cascade/cache-stats all work by `source_id` and are kind-agnostic.

## Risks / Trade-offs

- [Scan cost: thumbnailing all keyframes of a long video is minutes of CPU] → progressive `images:batch` emission keeps the UI responsive; scan cancellation kills the child process; the off-by-default setting keeps it deliberate. Acceptable because the external script paid the same cost without progress UI.
- [Videos with sparse keyframes (e.g. 10s GOPs) give coarse coverage; screen-recordings with one keyframe give a single tile] → inherent to "keyframes = entries"; matches the script's semantics. Non-goal to synthesize extra frames.
- [ffprobe packet listing on huge files produces large JSON] → stream-parse or use `-of csv` compact output; packets are filtered to the video stream only.
- [ffmpeg version drift changes CLI behavior] → flags used are decade-stable (`-ss`, `-frames:v`, `-skip_frame nokey`); capability probe records the version for diagnostics.
- [Extracted JPEG re-encode is not bit-exact with the source frame] → acceptable: `-q:v 2` matches the script's output quality; "original bytes" has no meaning for a video frame.
- [`allowed roots` on the HTTP server] → video paths are registered as allowed roots by the scan, same as folders; the cache dir is already implicitly allowed.

## Migration Plan

Purely additive: new source kind, new URI scheme, new setting defaulting to `off`. No cache wipe, no schema migration. Rollback = removing the feature; stray `video` source rows are inert and clearable via existing cache-clear commands.

## Open Questions

- Thumbnail-only mode: should there be a mode that never allows full-res extraction (viewer shows the largest thumbnail) for maximum "no cache" hygiene? Deferred — `no-cache` tempfile mode already achieves zero persistence.
- ~~Should direct opening of a single video get its own `scan_video` command?~~ **Resolved during implementation: no.** Dropping a video file onto the app flows through `scan_directory` (WalkDir on a file path yields that file), so inline expansion covers both the folder and single-file workflows without a dedicated command.

## Implementation notes (deviations discovered while building)

- `-frame_pts 1` numbers output files in the *output* time base, not the stream-time-base pts the probe reports (verified empirically: files `0,30,60…` vs packet pts `0,15360,30720…`). Decoded frames are therefore mapped onto the probe's keyframe list **by order** (both ascending pts; `-map 0:v:0` pins the same stream), with a logged count-mismatch guard.
- SQLite can't widen a CHECK constraint in place; existing databases get a standard table-rebuild migration on open (copy → drop → rename), covered by a unit test. Fresh installs create the widened constraint directly.
- The single-frame `-ss` seek target is rounded down by 0.5 ms: input seeking lands on the last keyframe ≤ target then discards frames until pts ≥ target, so a float artifact just above the keyframe's exact time would serve the *next* frame.
- `PlatformCapabilities` is a static object, so `canScanVideos` is static (desktop true / web false) and ffmpeg presence is a separate async `checkVideoSupport()` probe used by the settings UI; the backend independently skips videos when ffmpeg is absent, so a stale probe can't break scans.
