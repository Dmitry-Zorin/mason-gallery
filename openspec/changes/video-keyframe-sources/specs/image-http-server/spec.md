## MODIFIED Requirements

### Requirement: Image file endpoint
The server SHALL expose a `GET /image?path=<encoded-uri>` endpoint that ALWAYS serves original image bytes. The `path` query parameter SHALL be a `encodeURIComponent`-encoded value containing either (a) a bare absolute filesystem path, (b) a `file://` URI, (c) an `archive:///` URI, or (d) a `video:///` URI. When `path` identifies an archive entry, the handler SHALL delegate to the Rust archive service to resolve the original — returning a cached extracted file if present, or extracting on demand when the cache misses. When `path` identifies a video keyframe (`video:///<path>?ts=<pts>`), the handler SHALL delegate to the video service to resolve the full-resolution frame — returning a cached extracted frame if present, or decoding the keyframe on demand when the cache misses, subject to the effective `CachePolicy`. The endpoint SHALL NEVER return thumbnails, regardless of URI scheme.

#### Scenario: Valid filesystem path request
- **WHEN** a GET request is made to `/image?path=%2Fphotos%2Fcat.jpg` and the file exists and is within an allowed directory
- **THEN** the server SHALL respond with HTTP 200, the file contents as the body, and the correct `Content-Type` header based on file extension

#### Scenario: Archive URI returns original, not thumbnail
- **WHEN** a GET request is made to `/image?path=archive%3A%2F%2F%2FD%3A%2Fpack.zip%23a.jpg` and the entry's original has been cached at `<cache-dir>/extracted/<source-hash>/<entry-hash>.jpg`
- **THEN** the server SHALL respond with HTTP 200 and the original image bytes (not the 400px thumbnail)

#### Scenario: Archive URI triggers on-demand extraction on cache miss
- **WHEN** a GET request is made to `/image?path=archive%3A%2F%2F%2F...` and no cached extracted file exists
- **THEN** the server SHALL extract the entry, persist to cache (subject to `cachePolicy`), and respond with HTTP 200 and the extracted bytes

#### Scenario: Video URI triggers on-demand frame decode on cache miss
- **WHEN** a GET request is made to `/image?path=video%3A%2F%2F%2F...%3Fts%3D54000` and no cached extracted frame exists
- **THEN** the server SHALL decode that keyframe via the video service, persist to cache (subject to `cachePolicy`), and respond with HTTP 200 and the full-resolution frame bytes

#### Scenario: Concurrent requests for same archive entry
- **WHEN** two concurrent GET requests are made to `/image?path=archive%3A%2F%2F%2F...` for the same entry on a cache miss
- **THEN** the server SHALL extract the entry exactly once (coordinated by a per-entry async lock) and both requests SHALL receive the same extracted bytes
- **AND** the same per-entry lock coordination SHALL apply to concurrent `video:///` keyframe requests

#### Scenario: Missing path parameter
- **WHEN** a GET request is made to `/image` without a `path` query parameter
- **THEN** the server SHALL respond with HTTP 400

#### Scenario: File not found
- **WHEN** a GET request is made with a `path` pointing to a nonexistent file or archive entry
- **THEN** the server SHALL respond with HTTP 404
