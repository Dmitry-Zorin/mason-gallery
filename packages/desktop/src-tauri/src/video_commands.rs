use crate::services::video_service;
use serde::Serialize;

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
