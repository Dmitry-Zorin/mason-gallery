/**
 * Video URI helpers — must stay compatible with the Rust
 * `build_video_uri` / `parse_video_uri_rest` in
 * `packages/desktop/src-tauri/src/services/video_service.rs`.
 *
 * Video keyframe sources are encoded as `video:///<path>?ts=<pts>`. The path
 * is raw; parsing splits on the *last* `?ts=` so paths containing the literal
 * substring still round-trip.
 */

const VIDEO_PREFIX = "video:///";

/**
 * Extract the containing video's filesystem path from a `video:///` source
 * URI, or null when the source is not a video keyframe entry.
 */
export function videoPathFromSource(source: string): string | null {
  if (!source.startsWith(VIDEO_PREFIX)) return null;
  const rest = source.slice(VIDEO_PREFIX.length);
  const idx = rest.lastIndexOf("?ts=");
  return idx === -1 ? rest : rest.slice(0, idx);
}

/** Must stay in sync with `VIDEO_EXTENSIONS` in the Rust video_service. */
const VIDEO_EXTENSIONS = ["mp4", "m4v", "mov", "mkv", "avi", "webm", "wmv"];

/** Whether a filesystem path looks like a video file the backend can expand. */
export function isVideoFilePath(path: string): boolean {
  const dot = path.lastIndexOf(".");
  if (dot === -1) return false;
  return VIDEO_EXTENSIONS.includes(path.slice(dot + 1).toLowerCase());
}
