## ADDED Requirements

### Requirement: Video files encountered during folder scan are inline-expanded
During a `scan_directory` traversal, when the `videoKeyframes` setting is `"on"` and ffmpeg/ffprobe are available, a file whose extension matches a video format (`.mp4`, `.m4v`, `.mov`, `.mkv`, `.avi`, `.webm`, `.wmv`) SHALL NOT be emitted as an image entry. Instead, the backend SHALL (a) upsert a `sources` row with `kind='video'` for the video, (b) enumerate its keyframes via the video service, (c) generate or retrieve cached thumbnails for each keyframe, and (d) emit the keyframe entries as part of the same `images:batch` stream at the video file's sort position, mirroring archive inline expansion. Keyframe entries SHALL be ordered among themselves by ascending timestamp. When the setting is `"off"` or ffmpeg is unavailable, video files SHALL be ignored entirely (no entry, no placeholder).

#### Scenario: Video in mixed folder
- **WHEN** `scan_directory` scans a folder sorted `name-asc` containing `a.jpg`, `clip.mp4` (30 keyframes), `z.jpg` with the feature enabled
- **THEN** the emission order SHALL be `a.jpg`, then the 30 keyframe entries of `clip.mp4` in ascending `ts` order, then `z.jpg`
- **AND** the `images:count` event SHALL report 32

#### Scenario: Feature disabled skips videos silently
- **WHEN** `videoKeyframes` is `"off"` and a scanned folder contains videos
- **THEN** no entries SHALL be emitted for the videos and the count SHALL exclude them

#### Scenario: ffmpeg missing skips videos silently
- **WHEN** `videoKeyframes` is `"on"` but ffprobe is not installed
- **THEN** video files SHALL be ignored during the scan without errors or placeholders
