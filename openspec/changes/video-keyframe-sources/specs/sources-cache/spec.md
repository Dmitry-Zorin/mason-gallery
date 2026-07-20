## MODIFIED Requirements

### Requirement: Unified sources table
The Rust backend SHALL persist archive, folder, and video cache metadata in a single `sources` table with a `kind` column restricted to `'archive'`, `'folder'`, or `'video'`. Each source SHALL have a unique `origin_path` (the absolute path of the archive file, folder root, or video file) and an `identity_segment` column containing the last path segment of `origin_path` (the filename for archives and videos, the directory name for folders), indexed alongside `size_hint` to support migration-candidate lookups.

#### Scenario: Archive source row
- **WHEN** a user opens `D:/packs/vacation.zip` for the first time
- **THEN** the backend SHALL insert a row into `sources` with `kind='archive'`, `origin_path='D:/packs/vacation.zip'`, `identity_segment='vacation.zip'`, `size_hint=<archive file size>`, and `content_hash=hash(path+size+mtime)`

#### Scenario: Folder source row
- **WHEN** a user opens the folder `D:/photos/2026/`
- **THEN** the backend SHALL insert a row into `sources` with `kind='folder'`, `origin_path='D:/photos/2026/'`, `identity_segment='2026'`, `size_hint=NULL`, and `content_hash=hash(origin_path)`

#### Scenario: Video source row
- **WHEN** a video `~/Movies/clip.mp4` is scanned for the first time
- **THEN** the backend SHALL insert a row into `sources` with `kind='video'`, `origin_path='~/Movies/clip.mp4'`, `identity_segment='clip.mp4'`, `size_hint=<video file size>`, and `content_hash=hash(path+size+mtime)`

#### Scenario: Uniqueness by origin path
- **WHEN** `scan_archive` or `scan_directory` is invoked twice with the same origin path
- **THEN** the second invocation SHALL find the existing source row (by `origin_path` UNIQUE constraint) and reuse it, updating `last_accessed`
