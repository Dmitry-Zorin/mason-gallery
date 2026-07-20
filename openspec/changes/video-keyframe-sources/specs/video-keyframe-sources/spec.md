## ADDED Requirements

### Requirement: Video files are scannable sources
The Rust backend SHALL treat files whose extension matches a video format (`.mp4`, `.m4v`, `.mov`, `.mkv`, `.avi`, `.webm`, `.wmv`) as scannable sources. Scanning a video SHALL upsert a `sources` row with `kind='video'` keyed by `origin_path` (with `size_hint` and `content_hash` computed as for archives) and SHALL enumerate the video's keyframes (I-frames) via `ffprobe`, reading packet metadata only (no frame decoding). Each keyframe SHALL become one `ImageEntry` whose `source` is a `video:///<absolute-path>?ts=<pts>` URI, where `<pts>` is the keyframe's presentation timestamp in stream time-base units. Entry identity (for thumbnail and extracted cache keys) SHALL be a deterministic hash of the `ts` value, so cache rows survive rescans.

#### Scenario: Video scanned into keyframe entries
- **WHEN** the user scans `~/Movies/clip.mp4` containing 42 keyframes
- **THEN** a `sources` row SHALL exist with `kind='video'` and `origin_path='~/Movies/clip.mp4'`
- **AND** 42 entries SHALL be emitted over the `images:batch` stream, each with `source="video:///~/Movies/clip.mp4?ts=<pts>"` and the video's pixel dimensions as `width`/`height`

#### Scenario: Keyframe enumeration does not decode frames
- **WHEN** keyframes are enumerated for a 2-hour video
- **THEN** the backend SHALL read only container/packet metadata (`ffprobe -show_packets`-equivalent) and SHALL NOT decode video frames during enumeration

#### Scenario: Rescan reuses cache rows
- **WHEN** a previously scanned video is scanned again without modification
- **THEN** the same entry hashes SHALL be produced and existing `thumbnails` rows SHALL be reused without regeneration

### Requirement: Keyframe thumbnails are generated at scan time into the existing cache
During a video scan, the backend SHALL generate grid thumbnails for each keyframe at the configured `thumbnailSizes` widths, decoding each keyframe exactly once and writing WebP files into the existing thumbnail cache (`<cache-dir>/thumbs/<source-hash>/<entry-hash>_<width>.webp`) with matching `thumbnails` table rows. Emitted entries SHALL carry the multi-resolution `thumbnails[]` array exactly as archive entries do. No new cache directory or table SHALL be introduced.

#### Scenario: Thumbnails emitted with entries
- **WHEN** a video is scanned with `thumbnailSizes: [400, 800]`
- **THEN** each emitted keyframe entry SHALL include two thumbnails, and two rows per entry SHALL exist in the `thumbnails` table

#### Scenario: Single decode per keyframe
- **WHEN** thumbnails at 3 widths are generated for one keyframe
- **THEN** the keyframe SHALL be decoded from the video once and resized 3 times, not decoded 3 times

### Requirement: Full-resolution keyframes are extracted on demand under CachePolicy
When the image server resolves a `video:///` URI, the backend SHALL extract that single keyframe as a full-resolution image by seeking to the requested `ts` (keyframe-accurate seek, decoding only the target frame). The extraction SHALL honor the source's effective `CachePolicy` identically to archive entries: `no-cache` extracts to a request-scoped tempfile that is deleted after the response; `lru-capped` and `unlimited` persist to `<cache-dir>/extracted/<source-hash>/<entry-hash>.jpg` with `extracted` table rows and LRU accounting. Concurrent requests for the same keyframe SHALL be coordinated by the existing per-entry extract locks.

#### Scenario: No-cache mode leaves no residue
- **WHEN** the effective policy is `extracted.mode="no-cache"` and the viewer opens a keyframe
- **THEN** the frame SHALL be decoded to a tempfile, served, and deleted, with no `extracted` row inserted

#### Scenario: Cached keyframe served without re-decoding
- **WHEN** the policy allows caching and the same keyframe is opened twice
- **THEN** the second request SHALL be served from the extracted cache without invoking ffmpeg

#### Scenario: Seek decodes only the target frame
- **WHEN** the keyframe at `ts=54000` of a long video is requested
- **THEN** extraction SHALL seek directly to that keyframe and SHALL NOT decode the video from the beginning

### Requirement: ffmpeg availability detection with graceful degradation
The backend SHALL detect `ffmpeg` and `ffprobe` on `PATH` (including standard Homebrew locations not on the GUI app's inherited `PATH`, e.g. `/opt/homebrew/bin`). When either binary is missing, video files SHALL be silently skipped during scans (treated as non-image files), and the availability status SHALL be exposed to the frontend so settings can explain how to enable the feature. The binaries SHALL NOT be bundled with the app.

#### Scenario: ffmpeg present
- **WHEN** `ffprobe` is found at `/opt/homebrew/bin/ffprobe`
- **THEN** video scanning SHALL be operational and the capability SHALL be reported as available

#### Scenario: ffmpeg absent
- **WHEN** neither `PATH` nor known Homebrew locations contain `ffmpeg`
- **THEN** folder scans SHALL ignore video files entirely and the settings UI SHALL show an installation hint (`brew install ffmpeg`)

### Requirement: Feature is gated by a behavior setting
The application SHALL expose a `videoKeyframes` setting (`"off" | "on"`, default `"off"`), persisted like other settings and shown in Settings → Behavior only on platforms whose `PlatformService` reports the capability. When `"off"`, video files SHALL be ignored during all scans. The web target SHALL NOT report the capability.

#### Scenario: Default off
- **WHEN** a fresh install scans a folder containing videos
- **THEN** no keyframe entries SHALL be emitted and no ffmpeg processes SHALL be spawned

#### Scenario: Toggling on takes effect on next scan
- **WHEN** the user enables `videoKeyframes` and rescans the folder
- **THEN** video files SHALL be inline-expanded into keyframe entries

#### Scenario: Hidden on web
- **WHEN** the web target renders Settings → Behavior
- **THEN** the `videoKeyframes` control SHALL NOT be shown

### Requirement: Videos open from Finder via "Open With"
On macOS, the app SHALL declare the supported video extensions in its
`CFBundleDocumentTypes` (as a Viewer with `LSHandlerRank` Alternate, never the
default handler), so Finder offers "Open With → MasonGallery" on video files.
Opening a video this way (or dropping the file on the Dock icon) SHALL scan
the video itself — not its parent folder — and SHALL expand it into keyframes
regardless of the `videoKeyframes` setting: the setting gates only videos
*discovered* inside folder scans, not a video the user explicitly opened.

#### Scenario: Open With on a video
- **WHEN** the user picks "Open With → MasonGallery" on `clip.mp4` in Finder
- **THEN** the grid SHALL show `clip.mp4`'s keyframes, even when `videoKeyframes` is `"off"`

#### Scenario: Open With on an image is unchanged
- **WHEN** the user picks "Open With → MasonGallery" on a JPEG
- **THEN** the app SHALL scan the image's parent folder, as before

#### Scenario: Default handler unchanged
- **WHEN** the user double-clicks a video in Finder
- **THEN** the system default player (not MasonGallery) SHALL open it

### Requirement: Video caches participate in existing cache management
Keyframe thumbnails and extracted frames SHALL be visible to `get_cache_stats`, clearable via `clear_thumbnails(sourceId?)` / `clear_extracted(sourceId?)`, and removed by the `sources` cascade delete, with no video-specific cache commands.

#### Scenario: Clearing a video source's caches
- **WHEN** `clear_extracted` is invoked with a video source's id
- **THEN** its extracted keyframe files and rows SHALL be deleted while its thumbnails remain
