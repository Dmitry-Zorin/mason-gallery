use crate::archive::compute_entry_hash;
use crate::archive_commands::{expand_archive_for_folder_scan, MixedArchiveOutcome};
use crate::database::Database;
use crate::image_orientation;
use crate::server::{ServerState, SharedPolicy};
use crate::services::policy;
use crate::services::source_service::SourceService;
use crate::services::thumbnail_queue::{EnqueueOutcome, Key, ThumbnailQueue};
use crate::services::thumbnail_service::ThumbnailService;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;
use tauri::{AppHandle, Emitter, Manager};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WThumbnail {
    pub source: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WImage {
    pub source: String,
    pub relative_path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnails: Option<Vec<WThumbnail>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageBatch {
    pub images: Vec<WImage>,
    pub done: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageCount {
    pub total: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScanParams {
    pub paths: Vec<String>,
    pub formats: Vec<String>,
    pub page_size: usize,
    pub sort_method: String,
    /// When true (and ffmpeg is available), video files are inline-expanded
    /// into their keyframe entries. Off by default — a Movies folder must not
    /// explode into thousands of tiles unless the user opted in.
    #[serde(default)]
    pub video_keyframes: bool,
}

fn get_image_dimensions(path: &Path) -> (Option<u32>, Option<u32>) {
    match image_orientation::image_dimensions(path) {
        Ok((w, h)) => (Some(w), Some(h)),
        Err(_) => (None, None),
    }
}

struct FileEntry {
    path: String,
    relative_path: String,
    modified: Option<SystemTime>,
    is_archive: bool,
    is_video: bool,
    /// Which input path this entry was discovered under — determines the folder
    /// source row to key the entry against.
    root_path: String,
}

#[tauri::command]
pub async fn scan_directory(app: AppHandle, params: ScanParams) -> Result<(), String> {
    // The body walks the tree, probes loose-image dimensions (rayon), and
    // synchronously expands any nested archives (decode + resize + encode) —
    // all blocking/CPU-bound. Run it off the tokio reactor, mirroring
    // `scan_archive`, so event emission and other commands aren't starved.
    tokio::task::spawn_blocking(move || scan_directory_blocking(app, params))
        .await
        .map_err(|e| format!("scan task panicked: {}", e))?
}

fn scan_directory_blocking(app: AppHandle, params: ScanParams) -> Result<(), String> {
    // Register scanned directories with the image server's allowed roots
    let server_state = app.state::<ServerState>();
    {
        let mut roots = server_state.allowed_roots.write().unwrap();
        for dir_path in &params.paths {
            if let Ok(canonical) = fs::canonicalize(dir_path) {
                roots.insert(canonical);
            } else {
                roots.insert(PathBuf::from(dir_path));
            }
        }
    }

    let formats: Vec<String> = params
        .formats
        .iter()
        .map(|f| f.trim_start_matches('.').to_lowercase())
        .collect();

    // Register a `sources` row per input folder so loose files can be keyed by
    // their folder source id (needed for lazy thumbnail requests), and prefetch
    // any thumbnails already cached for that source. Attaching them up front lets
    // the grid reuse the cache on reopen instead of re-loading full originals.
    let source_svc = app.state::<Arc<SourceService>>().inner().clone();
    let thumbnail_svc = app.state::<Arc<ThumbnailService>>().inner().clone();
    // dir_path -> source_id
    let mut folder_source_ids: std::collections::HashMap<String, i64> =
        std::collections::HashMap::new();
    // source_id -> (relative entry path -> cached thumbnails)
    let mut folder_thumbs: std::collections::HashMap<
        i64,
        std::collections::HashMap<String, Vec<WThumbnail>>,
    > = std::collections::HashMap::new();
    for dir_path in &params.paths {
        // Scan inputs can be files, not just directories (a video or archive
        // opened/dropped directly). Those register their own source rows with
        // the right kind during expansion — a folder row here would collide on
        // origin_path and freeze the wrong kind (upsert never updates `kind`).
        if !Path::new(dir_path).is_dir() {
            continue;
        }
        match source_svc.open_or_create_folder(dir_path, None) {
            Ok(rec) => {
                let mut by_entry: std::collections::HashMap<String, Vec<WThumbnail>> =
                    std::collections::HashMap::new();
                if let Ok(thumbs) = source_svc.db().get_all_thumbnails_for_source(rec.id) {
                    for t in thumbs {
                        let entry_hash = compute_entry_hash(&t.entry_path);
                        if thumbnail_svc
                            .resolve(&rec.content_hash, &entry_hash, t.width)
                            .is_none()
                        {
                            continue;
                        }
                        by_entry.entry(t.entry_path).or_default().push(WThumbnail {
                            source: ThumbnailService::build_uri(
                                &rec.content_hash,
                                &entry_hash,
                                t.width,
                            ),
                            width: t.width,
                            height: t.height,
                        });
                    }
                }
                folder_thumbs.insert(rec.id, by_entry);
                folder_source_ids.insert(dir_path.clone(), rec.id);
            }
            Err(e) => eprintln!("Failed to register folder source {}: {}", dir_path, e),
        }
    }

    // Videos join the scan only when the setting is on AND ffmpeg is present;
    // otherwise they are ignored entirely (no entry, no placeholder).
    let expand_videos = params.video_keyframes
        && crate::services::video_service::video_support().is_some();

    // Collect all matching files
    let mut entries: Vec<FileEntry> = Vec::new();

    for dir_path in &params.paths {
        let root = Path::new(dir_path);
        if !root.exists() {
            return Err(format!("Path does not exist: {}", dir_path));
        }

        for entry in WalkDir::new(root).follow_links(true).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }

            let ext = entry
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
                .unwrap_or_default();

            let is_archive = crate::archive::is_archive_extension(&ext);
            let is_video =
                expand_videos && crate::services::video_service::is_video_extension(&ext);
            if formats.contains(&ext) || is_archive || is_video {
                let modified = fs::metadata(entry.path()).and_then(|m| m.modified()).ok();

                let relative_path = entry
                    .path()
                    .strip_prefix(root)
                    .unwrap_or(entry.path())
                    .to_string_lossy()
                    .replace('\\', "/");

                entries.push(FileEntry {
                    path: entry.path().to_string_lossy().to_string(),
                    relative_path,
                    modified,
                    is_archive,
                    is_video,
                    root_path: dir_path.clone(),
                });
            }
        }
    }

    // Sort
    match params.sort_method.as_str() {
        "name-asc" => entries.sort_by(|a, b| natord::compare(&a.path, &b.path)),
        "name-desc" => entries.sort_by(|a, b| natord::compare(&b.path, &a.path)),
        "time-asc" => entries.sort_by_key(|e| e.modified),
        "time-desc" => entries.sort_by_key(|e| std::cmp::Reverse(e.modified)),
        _ => entries.sort_by(|a, b| natord::compare(&a.path, &b.path)),
    }

    // Loose-file dimensions in parallel (archives are handled sequentially below).
    let loose_dims: std::collections::HashMap<String, (Option<u32>, Option<u32>)> = entries
        .par_iter()
        .filter(|e| !e.is_archive && !e.is_video)
        .map(|e| (e.path.clone(), get_image_dimensions(Path::new(&e.path))))
        .collect();

    // Initial count = discovered items (archives count as 1 until expansion
    // refines the total). Frontend tolerates count updates.
    let _ = app.emit(
        "images:count",
        ImageCount {
            total: entries.len(),
        },
    );

    let mut pending: Vec<WImage> = Vec::with_capacity(params.page_size);
    let mut total_emitted: usize = 0;

    for entry in &entries {
        if entry.is_archive {
            match expand_archive_for_folder_scan(&app, &entry.path, &formats, &params.sort_method) {
                MixedArchiveOutcome::Entries(archive_imgs) => {
                    for img in archive_imgs {
                        pending.push(img);
                        if pending.len() >= params.page_size {
                            total_emitted += pending.len();
                            let _ = app.emit(
                                "images:batch",
                                ImageBatch {
                                    images: std::mem::take(&mut pending),
                                    done: false,
                                },
                            );
                        }
                    }
                }
                MixedArchiveOutcome::Locked(placeholder) => {
                    pending.push(placeholder);
                    if pending.len() >= params.page_size {
                        total_emitted += pending.len();
                        let _ = app.emit(
                            "images:batch",
                            ImageBatch {
                                images: std::mem::take(&mut pending),
                                done: false,
                            },
                        );
                    }
                }
                MixedArchiveOutcome::Skipped(msg) => {
                    eprintln!("Skipping archive {}: {}", entry.path, msg);
                }
            }
        } else if entry.is_video {
            match crate::video_commands::expand_video_for_folder_scan(
                &app,
                &entry.path,
                &entry.relative_path,
            ) {
                crate::video_commands::VideoExpandOutcome::Entries(video_imgs) => {
                    for img in video_imgs {
                        pending.push(img);
                        if pending.len() >= params.page_size {
                            total_emitted += pending.len();
                            let _ = app.emit(
                                "images:batch",
                                ImageBatch {
                                    images: std::mem::take(&mut pending),
                                    done: false,
                                },
                            );
                        }
                    }
                }
                crate::video_commands::VideoExpandOutcome::Skipped(msg) => {
                    eprintln!("Skipping video {}: {}", entry.path, msg);
                }
            }
        } else {
            let (width, height) = loose_dims.get(&entry.path).copied().unwrap_or((None, None));
            let source_id = folder_source_ids.get(&entry.root_path).copied();
            // Reuse cached thumbnails for this entry if present, so the grid can
            // show them immediately instead of loading the full original.
            let thumbnails = source_id
                .and_then(|sid| folder_thumbs.get(&sid))
                .and_then(|by_entry| by_entry.get(&entry.relative_path))
                .cloned();
            pending.push(WImage {
                source: entry.path.clone(),
                relative_path: entry.relative_path.clone(),
                width,
                height,
                thumbnails,
                source_id,
                locked: None,
            });
            if pending.len() >= params.page_size {
                total_emitted += pending.len();
                let _ = app.emit(
                    "images:batch",
                    ImageBatch {
                        images: std::mem::take(&mut pending),
                        done: false,
                    },
                );
            }
        }
    }

    if !pending.is_empty() {
        total_emitted += pending.len();
        let _ = app.emit(
            "images:batch",
            ImageBatch {
                images: std::mem::take(&mut pending),
                done: false,
            },
        );
    }

    // Final count covers archive expansion.
    let _ = app.emit(
        "images:count",
        ImageCount {
            total: total_emitted,
        },
    );

    // Final done signal
    let _ = app.emit(
        "images:batch",
        ImageBatch {
            images: vec![],
            done: true,
        },
    );

    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct DirectoryTree {
    pub directories: Vec<String>,
}

#[tauri::command]
pub async fn list_directory_tree(paths: Vec<String>) -> Result<DirectoryTree, String> {
    let mut directories: Vec<String> = Vec::new();

    for dir_path in &paths {
        let root = Path::new(dir_path);
        if !root.exists() {
            return Err(format!("Path does not exist: {}", dir_path));
        }

        for entry in WalkDir::new(root).follow_links(true).into_iter().flatten() {
            if !entry.file_type().is_dir() {
                continue;
            }
            // Skip the root itself
            if entry.path() == root {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            directories.push(relative);
        }
    }

    directories.sort();
    directories.dedup();

    Ok(DirectoryTree { directories })
}

#[tauri::command]
pub async fn delete_to_trash(path: String) -> Result<(), String> {
    trash::delete(&path).map_err(|e| format!("Failed to delete to trash: {}", e))
}

/// Copy an image to the system clipboard natively. Goes through NSPasteboard
/// (via the clipboard-manager plugin) instead of the webview Clipboard API,
/// which WKWebView restricts to live user gestures — a native context-menu
/// callback arrives over IPC after the gesture has expired, so the web API
/// silently rejects the write.
#[tauri::command]
pub async fn copy_image_to_clipboard(app: AppHandle, source: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;

    let image_svc = app
        .state::<Arc<crate::services::image_service::ImageService>>()
        .inner()
        .clone();
    let cache_policy = app
        .state::<SharedPolicy>()
        .read()
        .map(|p| p.clone())
        .unwrap_or_default();

    // Resolves both bare filesystem paths and archive:///path#entry URIs; the
    // result must stay alive until the read below — the Tempfile variant
    // (no-cache policy) deletes the file on drop.
    let resolved = image_svc.resolve_original(&source, &cache_policy).await?;
    let path = resolved.path().to_path_buf();

    let (rgba, width, height) =
        tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, u32, u32), String> {
            let data = fs::read(&path).map_err(|e| format!("Failed to read image: {}", e))?;
            // load_from_memory applies EXIF orientation, so the copied pixels
            // match what the viewer shows for rotated photos.
            let img = image_orientation::load_from_memory(&data)
                .map_err(|e| format!("Failed to decode image: {}", e))?;
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            Ok((rgba.into_raw(), w, h))
        })
        .await
        .map_err(|e| format!("Decode task panicked: {}", e))??;
    drop(resolved);

    app.clipboard()
        .write_image(&tauri::image::Image::new_owned(rgba, width, height))
        .map_err(|e| format!("Failed to write clipboard: {}", e))
}

/// Copy the resolved original into `folder`, keeping the image's filename and
/// suffixing " (n)" on collision. `source` accepts the same URIs as the image
/// server: bare filesystem paths, `archive:///path#entry`, and
/// `video:///path?ts=<pts>` (saved as `<video-stem>-<pts>.jpg`). Returns the
/// final destination path.
#[tauri::command]
pub async fn save_image_to_folder(
    app: AppHandle,
    source: String,
    folder: String,
) -> Result<String, String> {
    let image_svc = app
        .state::<Arc<crate::services::image_service::ImageService>>()
        .inner()
        .clone();
    let cache_policy = app
        .state::<SharedPolicy>()
        .read()
        .map(|p| p.clone())
        .unwrap_or_default();

    let dest_dir = PathBuf::from(&folder);
    if !dest_dir.is_dir() {
        return Err(format!("Destination folder does not exist: {}", folder));
    }

    // The user-facing filename comes from the URI (entry basename for archive
    // URIs), not from the resolved path — extracted cache files have hashed
    // names. Entry paths are raw in archive URIs (only the archive path part
    // is percent-encoded), so the basename needs no decoding. Video keyframes
    // resolve to JPEGs, so they get `<video-stem>-<pts>.jpg` — the raw URI
    // basename would be garbage like `clip.mp4?ts=123`.
    let file_name = if let Some(rest) = source.strip_prefix("video:///") {
        let (video_path, pts) =
            crate::services::video_service::parse_video_uri_rest(rest)?;
        let stem = Path::new(&video_path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .ok_or_else(|| format!("Cannot determine file name for {}", source))?;
        format!("{}-{}.jpg", stem, pts)
    } else {
        let name_source = match source.strip_prefix("archive:///") {
            Some(rest) => rest
                .split_once('#')
                .map(|(_, entry)| entry)
                .unwrap_or(rest)
                .to_string(),
            None => source.strip_prefix("file://").unwrap_or(&source).to_string(),
        };
        Path::new(&name_source)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .ok_or_else(|| format!("Cannot determine file name for {}", source))?
    };

    // Keep `resolved` alive until the copy completes — the Tempfile variant
    // (no-cache policy) deletes the file on drop.
    let resolved = image_svc.resolve_original(&source, &cache_policy).await?;
    let src_path = resolved.path().to_path_buf();

    let target = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let stem = Path::new(&file_name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| file_name.clone());
        let ext = Path::new(&file_name)
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut target = dest_dir.join(&file_name);
        let mut n = 1;
        while target.exists() {
            target = dest_dir.join(format!("{} ({}){}", stem, n, ext));
            n += 1;
        }
        fs::copy(&src_path, &target).map_err(|e| format!("Failed to copy image: {}", e))?;
        Ok(target.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| format!("Copy task panicked: {}", e))??;
    drop(resolved);

    Ok(target)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageServerInfo {
    pub port: u16,
    pub token: String,
}

#[tauri::command]
pub async fn get_image_server_port(app: AppHandle) -> Result<ImageServerInfo, String> {
    let state = app.state::<ServerState>();
    Ok(ImageServerInfo {
        port: state.port,
        token: state.token.clone(),
    })
}

#[tauri::command]
pub async fn open_devtools(window: tauri::WebviewWindow) {
    window.open_devtools();
}

// ---- Lazy thumbnail pipeline ----

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestThumbnailParams {
    pub source_id: i64,
    pub entry_path: String,
    #[serde(default)]
    pub widths: Vec<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestThumbnailResult {
    pub enqueued: bool,
    pub skipped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThumbnailsReadyPayload {
    pub source_id: i64,
    pub entry_path: String,
    pub thumbnails: Vec<WThumbnail>,
}

/// Resolve a folder-root-relative `entry_path` to its absolute on-disk path by
/// joining it onto the source's `origin_path`. Shared by the `minFileSize` gate
/// and the worker so the two can never disagree on where the bytes live.
fn abs_entry_path(origin_path: &str, entry_path: &str) -> PathBuf {
    Path::new(origin_path).join(entry_path)
}

#[tauri::command]
pub async fn request_thumbnail(
    app: AppHandle,
    params: RequestThumbnailParams,
) -> Result<RequestThumbnailResult, String> {
    let db = app.state::<Arc<Database>>().inner().clone();
    let thumbnail_svc = app.state::<Arc<ThumbnailService>>().inner().clone();
    let policy_state = app.state::<SharedPolicy>().inner().clone();
    let queue = app.state::<Arc<ThumbnailQueue>>().inner().clone();

    // Fetch the source record once: it carries both the per-source policy
    // override (for width resolution) and the `origin_path` we need to resolve
    // the folder-relative `entry_path` to an absolute on-disk path.
    let source = db.get_source_by_id(params.source_id).ok().flatten();

    // Default path uses the policy-resolved widths; a non-empty `params.widths`
    // is an explicit override from the frontend (e.g. for one-off requests).
    let widths = if params.widths.is_empty() {
        let override_json = source.as_ref().and_then(|r| r.policy_override.clone());
        let global = policy_state.read().map(|p| p.clone()).unwrap_or_default();
        policy::resolve_widths(override_json.as_deref(), &global)
    } else {
        params.widths.clone()
    };

    // Early exit: all widths already on disk.
    let existing = db
        .get_thumbnails_by_entry(params.source_id, &params.entry_path)
        .unwrap_or_default();
    let existing_widths: std::collections::HashSet<u32> = existing
        .iter()
        .filter(|t| {
            source.as_ref().is_some_and(|src| {
                let entry_hash = compute_entry_hash(&params.entry_path);
                thumbnail_svc
                    .resolve(&src.content_hash, &entry_hash, t.width)
                    .is_some()
            })
        })
        .map(|t| t.width)
        .collect();
    let all_present = widths.iter().all(|w| existing_widths.contains(w));
    if all_present {
        return Ok(RequestThumbnailResult {
            enqueued: false,
            skipped: false,
            reason: Some("already-cached".to_string()),
        });
    }

    // minFileSize gate (applies to folder files). `entry_path` is folder-root
    // relative, so resolve it against the source's `origin_path` before stat —
    // statting the bare relative path would Err and silently skip the gate.
    let min_size = policy_state
        .read()
        .ok()
        .and_then(|p| p.extracted.min_file_size);
    if let (Some(min), Some(src)) = (min_size, source.as_ref()) {
        let abs = abs_entry_path(&src.origin_path, &params.entry_path);
        if let Ok(meta) = fs::metadata(&abs) {
            if (meta.len() as i64) < min {
                return Ok(RequestThumbnailResult {
                    enqueued: false,
                    skipped: true,
                    reason: Some("below-min-file-size".to_string()),
                });
            }
        }
    }

    let key: Key = (params.source_id, params.entry_path.clone());
    match queue.enqueue(key) {
        EnqueueOutcome::New(_) => Ok(RequestThumbnailResult {
            enqueued: true,
            skipped: false,
            reason: None,
        }),
        EnqueueOutcome::AlreadyPending(_) => Ok(RequestThumbnailResult {
            enqueued: false,
            skipped: false,
            reason: Some("already-queued".to_string()),
        }),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelThumbnailParams {
    pub source_id: i64,
    pub entry_path: String,
}

#[tauri::command]
pub async fn cancel_thumbnail(app: AppHandle, params: CancelThumbnailParams) -> Result<(), String> {
    let queue = app.state::<Arc<ThumbnailQueue>>().inner().clone();
    queue.cancel(&(params.source_id, params.entry_path));
    Ok(())
}

/// Long-running worker: LIFO-pops keys, acquires a permit, runs generation on a
/// blocking thread, and emits `images:thumbnails` on success. Cancellation is
/// checked before dequeue, before the permit, and inside the generator.
pub async fn run_thumbnail_worker(
    app: AppHandle,
    queue: Arc<ThumbnailQueue>,
    thumbnail_svc: Arc<ThumbnailService>,
    source_svc: Arc<SourceService>,
    policy_state: SharedPolicy,
) {
    use std::sync::atomic::Ordering;

    let notify = queue.notify();
    let semaphore = queue.semaphore();

    loop {
        let key = match queue.pop_lifo() {
            Some(k) => k,
            None => {
                notify.notified().await;
                continue;
            }
        };

        let slot = match queue.slot_for(&key) {
            Some(s) => s,
            None => continue,
        };

        if slot.cancel.load(Ordering::Acquire) {
            queue.complete(&key);
            continue;
        }

        // Acquire one of the `concurrency` owned permits, then hand the whole
        // unit of work off to a detached blocking task and loop back to
        // `pop_lifo()` immediately. The permit is *moved into* the task and
        // dropped only when it finishes, so the semaphore bounds the number of
        // generations running in parallel to `concurrency` — earlier this loop
        // `.await`ed the task before dropping the permit, which serialized
        // everything to a single in-flight generation regardless of the
        // semaphore size.
        let permit = match semaphore.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break, // semaphore closed — shut down
        };

        if slot.cancel.load(Ordering::Acquire) {
            drop(permit);
            queue.complete(&key);
            continue;
        }

        let (source_hash, override_json, origin_path) =
            match source_svc.db().get_source_by_id(key.0) {
                Ok(Some(rec)) => (rec.content_hash, rec.policy_override, rec.origin_path),
                _ => {
                    drop(permit);
                    queue.complete(&key);
                    continue;
                }
            };

        let global_policy = policy_state.read().map(|p| p.clone()).unwrap_or_default();
        let widths = policy::resolve_widths(override_json.as_deref(), &global_policy);
        // `key.1` is relative to the folder root; resolve the absolute path on
        // disk to read the source bytes from.
        let read_path = abs_entry_path(&origin_path, &key.1);

        // Hand the whole generation off to a detached blocking task that owns the
        // permit, then loop back to pop_lifo() immediately. The permit is moved
        // into the task and released only when it finishes, so the semaphore
        // bounds concurrent generations to `concurrency` — previously this loop
        // `.await`ed the task before dropping the permit, serializing everything
        // to a single in-flight generation regardless of the semaphore size.
        //
        // Once a generation actually starts we let it run to completion rather
        // than aborting partway: the result is cached for next time regardless,
        // and emitting just patches the store entry in place (no relayout).
        // Cancellation still applies *before* start (pending keys are dropped and
        // the checks above skip keys canceled while waiting for a permit).
        let app = app.clone();
        let queue_t = queue.clone();
        let svc = thumbnail_svc.clone();
        let key_t = key.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit; // released when this task returns
            let result =
                svc.generate_for_file(key_t.0, &source_hash, &key_t.1, &read_path, &widths, None);

            match result {
                Ok(generated) => {
                    let entry_hash = compute_entry_hash(&key_t.1);
                    let thumbnails: Vec<WThumbnail> = generated
                        .into_iter()
                        .map(|g| WThumbnail {
                            source: ThumbnailService::build_uri(&source_hash, &entry_hash, g.width),
                            width: g.width,
                            height: g.height,
                        })
                        .collect();

                    let _ = app.emit(
                        "images:thumbnails",
                        ThumbnailsReadyPayload {
                            source_id: key_t.0,
                            entry_path: key_t.1.clone(),
                            thumbnails,
                        },
                    );
                }
                Err(e) if e == "canceled" => {
                    // Cooperatively aborted — no event.
                }
                Err(e) => {
                    eprintln!("Thumbnail generation failed for {:?}: {}", key_t, e);
                }
            }

            queue_t.complete(&key_t);
        });
    }
}
