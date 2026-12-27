//! Video keyframe support: ffmpeg/ffprobe discovery, keyframe enumeration
//! (packet metadata only — no decoding), streaming keyframe extraction for
//! scan-time thumbnails, and single-frame seeks for on-demand full-res serving.
//!
//! Videos are treated like archives whose entries are their I-frames. Entry
//! identity is the keyframe's presentation timestamp in stream time-base
//! units, carried in `video:///<path>?ts=<pts>` URIs and stored as
//! `ts=<pts>` entry paths in the `thumbnails`/`extracted` tables.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "mkv", "avi", "webm", "wmv"];

pub fn is_video_extension(ext: &str) -> bool {
    VIDEO_EXTENSIONS.contains(&ext)
}

#[derive(Debug, Clone)]
pub struct VideoSupport {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub version: String,
}

/// Locate ffmpeg + ffprobe once per launch. GUI apps don't inherit the shell
/// `PATH`, so the standard Homebrew prefixes are probed explicitly.
pub fn video_support() -> Option<&'static VideoSupport> {
    static SUPPORT: OnceLock<Option<VideoSupport>> = OnceLock::new();
    SUPPORT.get_or_init(detect_support).as_ref()
}

fn detect_support() -> Option<VideoSupport> {
    let ffmpeg = find_binary("ffmpeg")?;
    let ffprobe = find_binary("ffprobe")?;
    let version = Command::new(&ffmpeg)
        .arg("-version")
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_default();
    Some(VideoSupport {
        ffmpeg,
        ffprobe,
        version,
    })
}

fn find_binary(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

#[derive(Debug, Clone)]
pub struct VideoProbe {
    pub width: u32,
    pub height: u32,
    /// Stream time base as (numerator, denominator); pts × num/den = seconds.
    pub time_base: (u32, u32),
    /// Presentation timestamps of the keyframes (I-frames), ascending.
    pub keyframes: Vec<i64>,
}

/// Parse a `num/den` time-base string.
fn parse_time_base(s: &str) -> Option<(u32, u32)> {
    let (num, den) = s.split_once('/')?;
    let num: u32 = num.trim().parse().ok()?;
    let den: u32 = den.trim().parse().ok()?;
    if den == 0 {
        return None;
    }
    Some((num, den))
}

/// Enumerate a video's keyframes from container/packet metadata — no frames
/// are decoded, so this is fast even for long videos. Two ffprobe calls: one
/// for stream geometry + time base, one CSV packet listing filtered to
/// `K`-flagged (keyframe) packets of the first video stream.
pub fn probe_keyframes(video_path: &Path) -> Result<VideoProbe, String> {
    let support = video_support().ok_or_else(|| "ffprobe not available".to_string())?;

    let stream_out = Command::new(&support.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,time_base",
            "-of",
            "csv=p=0",
        ])
        .arg(video_path)
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {}", e))?;
    if !stream_out.status.success() {
        return Err(format!(
            "ffprobe failed for {}: {}",
            video_path.display(),
            String::from_utf8_lossy(&stream_out.stderr).trim()
        ));
    }
    // "width,height,time_base" e.g. "1920,1080,1/30000"
    let line = String::from_utf8_lossy(&stream_out.stdout);
    let line = line.trim();
    let mut parts = line.split(',');
    let width: u32 = parts
        .next()
        .and_then(|s| s.trim().parse().ok())
        .ok_or_else(|| format!("No video stream in {}", video_path.display()))?;
    let height: u32 = parts
        .next()
        .and_then(|s| s.trim().parse().ok())
        .ok_or_else(|| format!("Bad stream geometry for {}", video_path.display()))?;
    let time_base = parts
        .next()
        .and_then(parse_time_base)
        .ok_or_else(|| format!("Bad time base for {}", video_path.display()))?;

    let packet_out = Command::new(&support.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=pts,dts,flags",
            "-of",
            "csv=p=0",
        ])
        .arg(video_path)
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {}", e))?;
    if !packet_out.status.success() {
        return Err(format!(
            "ffprobe packet listing failed for {}: {}",
            video_path.display(),
            String::from_utf8_lossy(&packet_out.stderr).trim()
        ));
    }

    let keyframes = parse_keyframe_packets(&String::from_utf8_lossy(&packet_out.stdout));
    Ok(VideoProbe {
        width,
        height,
        time_base,
        keyframes,
    })
}

/// Parse ffprobe `-show_entries packet=pts,dts,flags -of csv=p=0` output into
/// the ascending pts list of keyframe packets. Lines look like
/// `3000,3000,K__`; pts may be `N/A` (falls back to dts, else skipped).
fn parse_keyframe_packets(csv: &str) -> Vec<i64> {
    let mut out: Vec<i64> = csv
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim().split(',');
            let pts = parts.next()?.trim();
            let dts = parts.next()?.trim();
            let flags = parts.next()?.trim();
            if !flags.starts_with('K') {
                return None;
            }
            pts.parse::<i64>().ok().or_else(|| dts.parse::<i64>().ok())
        })
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Convert a keyframe pts to the `-ss` seek argument. Rounded *down* by a
/// hair (0.5 ms): input-side seeking lands on the last keyframe ≤ the target
/// and then discards decoded frames until pts ≥ the target, so a value just
/// below the keyframe's exact time yields exactly that keyframe, while a
/// float artifact just *above* it would yield the following frame instead.
pub fn pts_to_seek_seconds(pts: i64, time_base: (u32, u32)) -> String {
    let (num, den) = time_base;
    let exact = pts as f64 * num as f64 / den as f64;
    format!("{:.6}", (exact - 0.0005).max(0.0))
}

/// The `entry_path` cache key for a keyframe — shared by the scan pipeline,
/// the image service, and URI construction so all cache rows line up.
pub fn keyframe_entry_path(pts: i64) -> String {
    format!("ts={}", pts)
}

/// Build the `video:///` URI for a keyframe entry.
pub fn build_video_uri(video_path: &str, pts: i64) -> String {
    format!("video:///{}?ts={}", video_path, pts)
}

/// Parse `<path>?ts=<pts>` (the remainder of a `video:///` URI). Uses the
/// *last* `?ts=` so paths containing the literal substring still parse.
pub fn parse_video_uri_rest(rest: &str) -> Result<(String, i64), String> {
    let (path, pts) = rest
        .rsplit_once("?ts=")
        .ok_or_else(|| "Missing '?ts=' in video URI".to_string())?;
    let pts: i64 = pts
        .parse()
        .map_err(|_| format!("Bad pts in video URI: {}", pts))?;
    Ok((path.to_string(), pts))
}

/// Use the same visible output directory as the Finder Extract Keyframes command.
pub fn prepare_video_folder(video_path: &Path, output_root: &Path) -> Result<PathBuf, String> {
    prepare_video_folder_with(video_path, output_root, extract_keyframes_to_dir)
}

fn prepare_video_folder_with(
    video_path: &Path,
    output_root: &Path,
    extract: impl FnOnce(&Path, &Path) -> Result<Vec<PathBuf>, String>,
) -> Result<PathBuf, String> {
    // Native open events can race; serialize preparation so a second open
    // reuses the completed folder instead of launching another FFmpeg pass.
    static PREPARE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PREPARE.lock().map_err(|e| e.to_string())?;
    let stem = video_path.file_stem().ok_or("Video filename is missing")?;
    let folder = output_root.join(stem);
    if folder.is_symlink() {
        return Err("Keyframe output folder must not be a symlink".to_string());
    }
    if folder.is_dir() {
        let mut entries = std::fs::read_dir(&folder).map_err(|e| e.to_string())?;
        if entries.any(|entry| {
            entry.ok().is_some_and(|e| {
                let path = e.path();
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg"))
            })
        }) {
            // Match the existing Extract Keyframes command, including folders
            // it already produced. The user owns deletion/re-extraction.
            return Ok(folder);
        }
        if std::fs::read_dir(&folder)
            .map_err(|e| e.to_string())?
            .next()
            .is_some()
        {
            return Err(format!(
                "Output folder contains other files: {}",
                folder.display()
            ));
        }
    } else if folder.exists() {
        return Err(format!("Output path is not a folder: {}", folder.display()));
    }
    std::fs::create_dir_all(output_root).map_err(|e| e.to_string())?;
    // Publish only a successful extraction. Failure drops the staging folder,
    // so an interrupted run cannot be mistaken for complete output on retry.
    let staging = tempfile::Builder::new()
        .prefix(".mason-keyframes-")
        .tempdir_in(output_root)
        .map_err(|e| e.to_string())?;
    let frames = extract(video_path, staging.path())?;
    if frames.is_empty() {
        return Err("No keyframes were extracted".to_string());
    }
    if folder.exists() {
        std::fs::remove_dir(&folder).map_err(|e| e.to_string())?; // Empty only.
    }
    std::fs::rename(staging.path(), &folder).map_err(|e| e.to_string())?;
    Ok(folder)
}

/// Extract every keyframe of `video_path` into `out_dir` in a single
/// streaming decode pass (`-skip_frame nokey` + passthrough timing — one
/// `ffmpeg` invocation per video, no per-frame seeks). Returns the produced
/// JPEG paths in decode order.
///
/// Note: `-frame_pts` numbers files in the *output* time base, which does not
/// match the probe's stream-time-base pts values — so files are mapped onto
/// the probe's keyframe list by order instead (decode order == ascending pts;
/// `-map 0:v:0` pins the same stream the probe listed). Callers must verify
/// the counts line up.
pub fn extract_keyframes_to_dir(video_path: &Path, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let support = video_support().ok_or_else(|| "ffmpeg not available".to_string())?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Failed to create frames dir: {}", e))?;

    let out = Command::new(&support.ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-skip_frame",
            "nokey",
            "-i",
        ])
        .arg(video_path)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-frame_pts",
            "1",
            "-q:v",
            "2",
        ])
        .arg(out_dir.join("%d.jpg"))
        .output()
        .map_err(|e| format!("Failed to run ffmpeg: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg keyframe pass failed for {}: {}",
            video_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    // Decode order = ascending numeric filename (the numbers themselves are
    // output-time-base frame indices, only their ordering is meaningful).
    let mut frames: Vec<(i64, PathBuf)> = std::fs::read_dir(out_dir)
        .map_err(|e| format!("Failed to read frames dir: {}", e))?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let stem = path.file_stem()?.to_str()?;
            let n: i64 = stem.parse().ok()?;
            (path.extension()?.to_str()? == "jpg").then_some((n, path))
        })
        .collect();
    frames.sort_unstable_by_key(|(n, _)| *n);
    Ok(frames.into_iter().map(|(_, p)| p).collect())
}

/// Decode the single keyframe at `pts` to a full-resolution JPEG at
/// `out_path`. Input-side `-ss` seeks straight to the keyframe (keyframe-
/// accurate, decodes only the target frame — never from the start).
pub fn extract_single_frame(
    video_path: &Path,
    pts: i64,
    time_base: (u32, u32),
    out_path: &Path,
) -> Result<(), String> {
    let support = video_support().ok_or_else(|| "ffmpeg not available".to_string())?;
    let seek = pts_to_seek_seconds(pts, time_base);

    let out = Command::new(&support.ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-ss",
            &seek,
            "-i",
        ])
        .arg(video_path)
        .args(["-frames:v", "1", "-q:v", "2", "-f", "image2"])
        .arg(out_path)
        .output()
        .map_err(|e| format!("Failed to run ffmpeg: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg frame extraction failed for {} @ pts {}: {}",
            video_path.display(),
            pts,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if !out_path.exists() {
        return Err(format!(
            "ffmpeg produced no frame for {} @ pts {}",
            video_path.display(),
            pts
        ));
    }
    Ok(())
}

/// Probe only the stream time base (used by on-demand extraction, which has
/// a pts from the URI but needs seconds for `-ss`). Packet metadata is not
/// read — this is a single cheap header probe.
pub fn probe_time_base(video_path: &Path) -> Result<(u32, u32), String> {
    let support = video_support().ok_or_else(|| "ffprobe not available".to_string())?;
    let out = Command::new(&support.ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=time_base",
            "-of",
            "csv=p=0",
        ])
        .arg(video_path)
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "ffprobe failed for {}: {}",
            video_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_time_base(stdout.trim())
        .ok_or_else(|| format!("Bad time base for {}", video_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_packets_filtered_and_sorted() {
        let csv = "0,0,K__\n1001,1001,___\n3003,3003,K__\nN/A,2002,K__\n";
        assert_eq!(parse_keyframe_packets(csv), vec![0, 2002, 3003]);
    }

    #[test]
    fn keyframe_packets_skip_unparseable() {
        let csv = "N/A,N/A,K__\ngarbage\n500,500,K_\n";
        assert_eq!(parse_keyframe_packets(csv), vec![500]);
    }

    #[test]
    fn video_uri_round_trip() {
        let uri = build_video_uri("/Movies/clip.mp4", 54000);
        assert_eq!(uri, "video:////Movies/clip.mp4?ts=54000");
        let rest = uri.strip_prefix("video:///").unwrap();
        let (path, pts) = parse_video_uri_rest(rest).unwrap();
        assert_eq!(path, "/Movies/clip.mp4");
        assert_eq!(pts, 54000);
    }

    #[test]
    fn video_uri_path_containing_ts_literal() {
        let rest = "/weird?ts=dir/clip.mp4?ts=42";
        let (path, pts) = parse_video_uri_rest(rest).unwrap();
        assert_eq!(path, "/weird?ts=dir/clip.mp4");
        assert_eq!(pts, 42);
    }

    #[test]
    fn entry_path_stable_for_pts() {
        // Cache keys must be deterministic across rescans: same pts -> same key.
        assert_eq!(keyframe_entry_path(3000), "ts=3000");
        assert_eq!(keyframe_entry_path(3000), keyframe_entry_path(3000));
    }

    #[test]
    fn seek_seconds_rounds_down_below_keyframe() {
        // 90 kHz time base, pts 90000 = exactly 1.0 s; the seek target must be
        // a hair below so input seeking lands on this keyframe, never the next.
        let s = pts_to_seek_seconds(90000, (1, 90000));
        let v: f64 = s.parse().unwrap();
        assert!(v < 1.0 && v > 0.998);
        // Never negative for the first keyframe.
        assert_eq!(pts_to_seek_seconds(0, (1, 90000)), "0.000000");
    }

    #[test]
    fn time_base_parsing() {
        assert_eq!(parse_time_base("1/30000"), Some((1, 30000)));
        assert_eq!(parse_time_base("1001/30000"), Some((1001, 30000)));
        assert_eq!(parse_time_base("1/0"), None);
        assert_eq!(parse_time_base("nonsense"), None);
    }

    /// End-to-end against real ffmpeg on a synthesized clip: probe finds the
    /// expected keyframes, the streaming pass produces one JPEG per keyframe,
    /// and a single-frame seek lands a frame. Skips silently when ffmpeg
    /// isn't installed (CI without Homebrew).
    #[test]
    fn probe_and_extract_real_video() {
        let Some(support) = video_support() else {
            eprintln!("ffmpeg not installed — skipping integration test");
            return;
        };

        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4");
        // 10 s testsrc @ 30 fps with a 30-frame GOP → one keyframe per second.
        let status = Command::new(&support.ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=10:size=640x360:rate=30",
                "-g",
                "30",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(status.success());

        let probe = probe_keyframes(&clip).unwrap();
        assert_eq!(probe.width, 640);
        assert_eq!(probe.height, 360);
        assert_eq!(probe.keyframes.len(), 10);
        assert!(probe.keyframes.windows(2).all(|w| w[0] < w[1]));

        let frames_dir = dir.path().join("frames");
        let produced = extract_keyframes_to_dir(&clip, &frames_dir).unwrap();
        assert_eq!(produced.len(), probe.keyframes.len());
        assert!(produced.iter().all(|p| p.exists()));

        let single = dir.path().join("single.jpg");
        extract_single_frame(&clip, probe.keyframes[3], probe.time_base, &single).unwrap();
        assert!(std::fs::metadata(&single).unwrap().len() > 0);

        assert_eq!(probe_time_base(&clip).unwrap(), probe.time_base);

        let visible = prepare_video_folder(&clip, &dir.path().join("Thumbnails")).unwrap();
        let files: Vec<_> = std::fs::read_dir(&visible)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 10);
        assert!(files.iter().all(|p| p.extension().unwrap() == "jpg"));
        assert_eq!(
            prepare_video_folder(&clip, &dir.path().join("Thumbnails")).unwrap(),
            visible
        );
    }

    #[test]
    fn visible_folder_reuses_manual_extraction_without_running_ffmpeg() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("clip");
        std::fs::create_dir(&output).unwrap();
        std::fs::write(output.join("clip-000000.jpg"), b"existing JPEG").unwrap();
        let folder =
            prepare_video_folder_with(Path::new("/movies/clip.mp4"), root.path(), |_, _| {
                panic!("existing manual extraction must be reused")
            })
            .unwrap();
        assert_eq!(folder, output);
    }

    #[test]
    fn visible_folder_extracts_once_and_regenerates_after_user_deletes_it() {
        let root = tempfile::tempdir().unwrap();
        let video = Path::new("/movies/clip.mp4");
        let extract = |_: &Path, dir: &Path| {
            let frame = dir.join("0.jpg");
            std::fs::write(&frame, b"generated JPEG").unwrap();
            Ok(vec![frame])
        };
        let folder = prepare_video_folder_with(video, root.path(), extract).unwrap();
        assert_eq!(folder, root.path().join("clip"));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        prepare_video_folder_with(video, root.path(), |_, _| panic!("must reuse")).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        prepare_video_folder_with(video, root.path(), extract).unwrap();
        assert!(folder.join("0.jpg").exists());
    }

    #[test]
    fn failed_extraction_does_not_leave_a_reusable_partial_folder() {
        let root = tempfile::tempdir().unwrap();
        let result =
            prepare_video_folder_with(Path::new("/movies/clip.mp4"), root.path(), |_, dir| {
                std::fs::write(dir.join("0.jpg"), b"partial").unwrap();
                Err("decoder failed".to_string())
            });
        assert!(result.unwrap_err().contains("decoder failed"));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn video_extension_matching() {
        for ext in ["mp4", "m4v", "mov", "mkv", "avi", "webm", "wmv"] {
            assert!(is_video_extension(ext));
        }
        assert!(!is_video_extension("jpg"));
        assert!(!is_video_extension("zip"));
    }
}
