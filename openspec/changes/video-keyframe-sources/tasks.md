## 1. Backend foundation

- [x] 1.1 Add ffmpeg/ffprobe discovery (`PATH` + `/opt/homebrew/bin` + `/usr/local/bin`) with a cached probe result and a `check_video_support` Tauri command returning availability + version
- [x] 1.2 Relax the `sources.kind` constraint to accept `'video'`; extend `source_service` upsert/identity-segment/migration paths to the video kind (existing DBs get an in-place table rebuild — SQLite can't ALTER a CHECK)
- [x] 1.3 Create `services/video_service.rs`: `probe_keyframes(path)` via ffprobe stream + packet CSV listing filtered to `K`-flagged video packets, returning `(dimensions, time_base, Vec<pts>)` without decoding frames

## 2. Scan pipeline

- [x] 2.1 Implement scan-time thumbnail generation: one streaming `ffmpeg -skip_frame nokey` pass per video, resizing each decoded keyframe to all `thumbnailSizes` through the existing WebP encode path in `thumbnail_service`, writing standard thumbs layout + `thumbnails` rows (decoded frames map onto the probe list by order — `-frame_pts` numbers files in the output time base, not stream pts)
- [x] 2.2 ~~Add `scan_video` command mirroring `scan_archive`~~ — resolved as unnecessary: dropping a single video file flows through `scan_directory` (WalkDir on a file path yields that file), so inline expansion covers both workflows with no dedicated command
- [x] 2.3 Inline-expand videos in `scan_directory` when `videoKeyframes` is on and ffmpeg is available: emit keyframe entries at the video's sort position ordered by ascending `ts`; skip videos silently otherwise; corrupt/unreadable videos log-and-skip
- [x] 2.4 Register scanned video paths as allowed roots on the HTTP server (inherited from `scan_directory`'s root registration); migration-candidate detection works for videos through the existing `check_migration` path (size-hint matching now covers the video kind)

## 3. On-demand full-res extraction

- [x] 3.1 Implement `video_service::extract_single_frame`: input-side `-ss` keyframe-accurate seek (rounded down 0.5 ms so float artifacts never land on the *next* frame), `-frames:v 1 -q:v 2` JPEG
- [x] 3.2 Route `video:///` URIs in `image_service::resolve_original` (parse `?ts=`, per-entry `ExtractLocks`, cached-row fast path, tempfile for `no-cache`/below-`minFileSize`, extracted cache + LRU accounting otherwise); `server.rs` `effective_policy` resolves per-source overrides for video URIs
- [x] 3.3 Cache management is kind-agnostic by construction: `get_cache_stats`, `clear_thumbnails`/`clear_extracted`, cascade delete, and LRU eviction all key on `source_id` (covered by existing DB tests plus the new video-kind tests)

## 4. Frontend

- [x] 4.1 Add `videoKeyframes: "off" | "on"` (default `"off"`) to `useSettingsStore` with persistence; passed per scan via `ScanParams.video_keyframes` (also fixed: `saveFolder` was missing from `TauriPlatformService.loadSettings`, so it never survived a restart)
- [x] 4.2 Add `canScanVideos` to `PlatformService.capabilities` (desktop true, web false) plus an async `checkVideoSupport()` runtime probe — capabilities are static objects, so ffmpeg presence is a runtime question layered on top
- [x] 4.3 Settings → Behavior toggle, hidden without the capability, disabled with a `brew install ffmpeg` hint when the probe reports ffmpeg missing; i18n keys added
- [x] 4.4 Grid/viewer render keyframe entries unchanged (srcSet thumbnails, `getImageUrl` full-res); context menus treat the video as the container — Reveal targets the video file, delete-to-trash suppressed for keyframes (and, fixed in passing, for archive entries in the viewer, which previously offered Reveal/Delete on raw `archive:///` URIs); lazy folder-thumbnail hook gated out for video entries

## 5. "Open With" a video (follow-up increment)

- [x] 5.1 Declare video extensions in `Info.plist` `CFBundleDocumentTypes` (Viewer, `LSHandlerRank` Alternate — default player stays QuickTime)
- [x] 5.2 `open_with.rs`: a video file passes through as itself (image files still resolve to their parent folder; folders unchanged)
- [x] 5.3 `startScan` forces `video_keyframes` when any input path is a video file — explicitly opening a video expands it even with the setting off (helper `isVideoFilePath` in `videoUri.ts`, kept in sync with the Rust extension list)
- [x] 5.4 `scan_directory` no longer registers a folder-source row for non-directory inputs (a folder row would collide on `origin_path` and freeze the wrong `kind` — upsert never updates `kind`)

## 6. Verification

- [x] 6.1 Rust unit tests: pts entry-path stability, `video:///` URI parse/round-trip (incl. pathological paths), ffprobe CSV parsing fixtures, seek rounding, kind-check DB migration; plus an ffmpeg-gated integration test (synthesized clip → probe finds 10 keyframes → streaming pass produces 10 JPEGs → single-frame seek succeeds)
- [ ] 6.2 Manual end-to-end pass in the desktop app on a real Movies folder: default-off produces no ffmpeg spawns; enabling + rescan inline-expands; `no-cache` mode leaves no files after viewing; ffmpeg-missing machine degrades silently with settings hint. (Note: the app has no scan-cancellation mechanism today, so "cancel kills the ffmpeg child" has nothing to hook into — the child runs to completion within the blocking scan.)
- [x] 6.3 `bun run check` and `cargo check`/`cargo test` clean (50 tests passing)
