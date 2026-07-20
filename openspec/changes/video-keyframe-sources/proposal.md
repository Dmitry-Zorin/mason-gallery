## Why

Viewing a video's keyframes currently requires an external script (`~/Scripts/keyframes.command`) that runs ffmpeg and dumps JPEG folders into `~/Pictures/Thumbnails/<video>/`, which the user then opens in Mason Gallery. This litters the Pictures folder with permanent extraction artifacts and duplicates work the app's archive pipeline already knows how to do: enumerate entries in a container, thumbnail them at scan time, and extract originals on demand under a managed cache policy. Videos should be a native source type so keyframes appear in the grid with no user-visible folders and no new cache locations.

(Reusing IINA's `thumb_cache` was investigated and rejected: IINA samples seek-bar previews at even time intervals — not I-frames — in an undocumented binary format, and blobs exist only for videos IINA has already played.)

## What Changes

- Video files (`.mp4`, `.m4v`, `.mov`, `.mkv`, `.avi`, `.webm`, `.wmv`) become a first-class source type alongside folders and archives, keyed by `origin_path` in the existing `sources` table.
- Scanning a video (directly, or encountered inline during a folder scan) probes its keyframes (I-frames) via ffmpeg/ffprobe and streams one `ImageEntry` per keyframe into the existing `images:batch` pipeline, with grid thumbnails generated into the existing thumbnails cache.
- The viewer requests full-resolution keyframes on demand through the existing `GET /image` endpoint via a new `video:///<path>?ts=<pts>` URI; extraction honors the per-source `CachePolicy`, including the `no-cache` tempfile mode (frame decoded, served, deleted — nothing persisted).
- No new cache directories or tables: keyframe thumbnails live in the `thumbnails` table/dir, extracted frames in the `extracted` table/dir with existing LRU accounting.
- ffmpeg/ffprobe are runtime dependencies discovered on `PATH` (Homebrew); when absent, videos are ignored during scans and a settings hint explains how to enable the feature.
- A behavior setting gates the feature (`videoKeyframes: off | on`, default off) so ordinary Movies-folder browsing doesn't explode into thousands of frames unexpectedly.
- The external `keyframes.command` workflow becomes obsolete (script retirement itself is out of repo scope).

## Capabilities

### New Capabilities

- `video-keyframe-sources`: videos as scannable sources — keyframe probing, entry enumeration, scan-time thumbnailing, on-demand frame extraction under `CachePolicy`, ffmpeg availability detection, and the gating setting.

### Modified Capabilities

- `mixed-folder-discovery`: folder scans inline-expand video files into their keyframe entries (when the feature is enabled and ffmpeg is present), mirroring archive inline expansion.
- `sources-cache`: the unified `sources` table gains a `video` source kind; thumbnail/extracted rows for keyframes participate in existing cascade-delete and cache-clear semantics.
- `image-http-server`: `GET /image` resolves `video:///` URIs by extracting the requested keyframe on demand, with the same concurrency guard and cache-policy enforcement as archive entries.

## Impact

- **Rust backend**: `source_service` (new kind), new `video_service` (ffprobe keyframe enumeration, single-frame extraction), `image_service` (URI resolution + `ExtractResult` reuse), `thumbnail_service` (scan-time generation from video frames), `commands.rs`/`scan_directory` (inline expansion), `server.rs` (URI parsing).
- **Database**: no schema change expected — `sources.origin_path` + existing `thumbnails`/`extracted` tables cover it; entry hashing keys on `(video path, keyframe pts)`.
- **Frontend**: `useSettingsStore` (+`videoKeyframes`), `BehaviorSection` settings UI, i18n keys. Grid/viewer are unchanged — entries arrive shaped like archive entries with `thumbnails[]` and an opaque source URI.
- **Dependencies**: ffmpeg/ffprobe at runtime (not bundled); absence degrades gracefully.
- **Out of scope**: web target (no ffmpeg in the browser — `capabilities` flag stays off), audio/subtitle handling, non-keyframe extraction, bundling ffmpeg.
