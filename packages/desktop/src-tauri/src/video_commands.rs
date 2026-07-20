use crate::archive::compute_entry_hash;
use crate::commands::{WImage, WThumbnail};
use crate::server::SharedPolicy;
use crate::services::policy;
use crate::services::source_service::SourceService;
use crate::services::thumbnail_service::ThumbnailService;
use crate::services::video_service::{self};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoSupportResponse {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Report whether ffmpeg/ffprobe were found (PATH + Homebrew prefixes). The
/// settings UI uses this to show an install hint when video keyframes can't
/// be enabled.
#[tauri::command]
pub async fn check_video_support() -> VideoSupportResponse {
    match video_service::video_support() {
        Some(s) => VideoSupportResponse {
            available: true,
            version: Some(s.version.clone()),
        },
        None => VideoSupportResponse {
            available: false,
            version: None,
        },
    }
}

/// Outcome of inline-expanding a video encountered during a folder scan.
pub enum VideoExpandOutcome {
    /// Keyframes enumerated; entries to merge into the batch (ascending pts).
    Entries(Vec<WImage>),
    /// Unreadable/corrupt video, or ffmpeg failed. Caller logs and skips —
    /// there is no locked-placeholder analogue for videos.
    Skipped(String),
}

/// Expand a video file discovered inside a folder scan into one entry per
/// keyframe, mirroring `expand_archive_for_folder_scan`: upsert the source,
/// generate any missing thumbnails into the standard cache, and return the
/// entries for the caller to interleave at the video's sort position.
///
/// Thumbnails are produced by a single streaming ffmpeg pass over the video
/// (`-skip_frame nokey`), decoding each keyframe exactly once; the pass is
/// skipped entirely when every keyframe already has all requested widths
/// cached (rescan of an unmodified video).
pub fn expand_video_for_folder_scan(
    app: &AppHandle,
    video_path: &str,
    video_relative_path: &str,
) -> VideoExpandOutcome {
    let source_svc = app.state::<Arc<SourceService>>().inner().clone();
    let thumbnail_svc = app.state::<Arc<ThumbnailService>>().inner().clone();
    let db = source_svc.db().clone();

    let probe = match video_service::probe_keyframes(Path::new(video_path)) {
        Ok(p) => p,
        Err(e) => return VideoExpandOutcome::Skipped(e),
    };
    if probe.keyframes.is_empty() {
        return VideoExpandOutcome::Skipped("no keyframes found".to_string());
    }

    let source_rec =
        match source_svc.open_or_create_video(video_path, Some(probe.keyframes.len() as i64)) {
            Ok(r) => r,
            Err(e) => return VideoExpandOutcome::Skipped(e),
        };
    let source_id = source_rec.id;
    let source_hash = source_rec.content_hash.clone();

    let global_policy = app
        .state::<SharedPolicy>()
        .read()
        .map(|p| p.clone())
        .unwrap_or_default();
    let widths = policy::resolve_widths(source_rec.policy_override.as_deref(), &global_policy);

    // Per keyframe: which requested widths are still missing from the cache?
    // (existing thumbnails whose files are gone don't count.)
    struct FrameState {
        pts: i64,
        entry_path: String,
        entry_hash: String,
        cached: Vec<WThumbnail>,
        missing: Vec<u32>,
    }
    let mut frames: Vec<FrameState> = Vec::with_capacity(probe.keyframes.len());
    for &pts in &probe.keyframes {
        let entry_path = video_service::keyframe_entry_path(pts);
        let entry_hash = compute_entry_hash(&entry_path);
        let existing = db
            .get_thumbnails_by_entry(source_id, &entry_path)
            .unwrap_or_default();
        let cached: Vec<WThumbnail> = existing
            .iter()
            .filter(|t| {
                thumbnail_svc
                    .resolve(&source_hash, &entry_hash, t.width)
                    .is_some()
            })
            .map(|t| WThumbnail {
                source: ThumbnailService::build_uri(&source_hash, &entry_hash, t.width),
                width: t.width,
                height: t.height,
            })
            .collect();
        let cached_widths: std::collections::HashSet<u32> =
            cached.iter().map(|t| t.width).collect();
        let missing: Vec<u32> = widths
            .iter()
            .copied()
            .filter(|w| !cached_widths.contains(w))
            .collect();
        frames.push(FrameState {
            pts,
            entry_path,
            entry_hash,
            cached,
            missing,
        });
    }

    // One streaming decode pass, only when something is missing. Decoded
    // frames map onto the probe's keyframe list by order (both are ascending
    // pts); on a count mismatch the tail frames go without thumbnails rather
    // than risking misattributed images.
    let mut _frames_dir: Option<tempfile::TempDir> = None;
    let mut decoded_by_index: Vec<Option<std::path::PathBuf>> = vec![None; frames.len()];
    if frames.iter().any(|f| !f.missing.is_empty()) {
        let dir = match tempfile::Builder::new().prefix("mg-video-").tempdir() {
            Ok(d) => d,
            Err(e) => return VideoExpandOutcome::Skipped(format!("tempdir: {}", e)),
        };
        let produced =
            match video_service::extract_keyframes_to_dir(Path::new(video_path), dir.path()) {
                Ok(p) => p,
                Err(e) => return VideoExpandOutcome::Skipped(e),
            };
        if produced.len() != frames.len() {
            eprintln!(
                "keyframe count mismatch for {}: probed {}, decoded {}",
                video_path,
                frames.len(),
                produced.len()
            );
        }
        for (i, path) in produced.into_iter().enumerate().take(frames.len()) {
            decoded_by_index[i] = Some(path);
        }
        _frames_dir = Some(dir); // Keep the tempdir alive until thumbnails are done.
    }

    let mut out: Vec<WImage> = Vec::with_capacity(frames.len());
    for (idx, frame) in frames.iter().enumerate() {
        let mut all_thumbs = frame.cached.clone();

        if !frame.missing.is_empty() {
            if let Some(frame_file) = decoded_by_index[idx].as_ref() {
                match std::fs::read(frame_file) {
                    Ok(data) => {
                        match thumbnail_svc.generate_for_entry(
                            source_id,
                            &source_hash,
                            &frame.entry_path,
                            &data,
                            &frame.missing,
                        ) {
                            Ok(generated) => {
                                for g in &generated {
                                    all_thumbs.push(WThumbnail {
                                        source: ThumbnailService::build_uri(
                                            &source_hash,
                                            &frame.entry_hash,
                                            g.width,
                                        ),
                                        width: g.width,
                                        height: g.height,
                                    });
                                }
                            }
                            Err(e) => {
                                eprintln!(
                                    "video thumbnail failed for {} @ {}: {}",
                                    video_path, frame.entry_path, e
                                );
                            }
                        }
                    }
                    Err(e) => {
                        // Decoder produced no file for this keyframe (corrupt
                        // trailing frame etc.) — keep the entry, viewer can
                        // still request it on demand.
                        eprintln!(
                            "missing decoded keyframe {} for {}: {}",
                            frame.pts, video_path, e
                        );
                    }
                }
            }
        }

        all_thumbs.sort_by_key(|t| t.width);
        all_thumbs.dedup_by_key(|t| t.width);

        out.push(WImage {
            source: video_service::build_video_uri(video_path, frame.pts),
            // Nest frames "inside" the video file so the folder sidebar groups
            // them under the video, like archive entries group under paths.
            relative_path: format!("{}/{}.jpg", video_relative_path, frame.pts),
            // The probe's real stream geometry — NOT the largest thumbnail's
            // dimensions. Thumbnail rows are keyed by *requested* width, so a
            // policy width above the video's own (e.g. 2048 for a 720p file)
            // stores a row like 2048×720 whose aspect ratio is a lie; sizing
            // tiles/slides from it crops the grid and misshapes the viewer.
            width: Some(probe.width),
            height: Some(probe.height),
            thumbnails: Some(all_thumbs),
            source_id: Some(source_id),
            locked: None,
        });
    }

    VideoExpandOutcome::Entries(out)
}
