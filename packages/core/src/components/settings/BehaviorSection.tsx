import ClearIcon from "@mui/icons-material/Clear";
import {
  Box,
  Button,
  FormControlLabel,
  IconButton,
  Switch,
  Typography,
} from "@mui/material";
import { useEffect, useState } from "react";
import { usePlatform } from "@/context/PlatformContext";
import { useI18n } from "@/i18n";
import { useSettingsStore } from "@/stores/settingsStore";

export default function BehaviorSection() {
  const t = useI18n();
  const platform = usePlatform();
  const showGridPosition = useSettingsStore((s) => s.showGridPosition);
  const setShowGridPosition = useSettingsStore((s) => s.setShowGridPosition);
  const confirmDelete = useSettingsStore((s) => s.confirmDelete);
  const setConfirmDelete = useSettingsStore((s) => s.setConfirmDelete);
  const showDeleteToast = useSettingsStore((s) => s.showDeleteToast);
  const setShowDeleteToast = useSettingsStore((s) => s.setShowDeleteToast);
  const vibrancy = useSettingsStore((s) => s.vibrancy);
  const setVibrancy = useSettingsStore((s) => s.setVibrancy);
  const saveFolder = useSettingsStore((s) => s.saveFolder);
  const setSaveFolder = useSettingsStore((s) => s.setSaveFolder);
  const videoKeyframes = useSettingsStore((s) => s.videoKeyframes);
  const setVideoKeyframes = useSettingsStore((s) => s.setVideoKeyframes);

  // null = probe pending; the toggle is disabled (with an install hint) when
  // ffmpeg isn't found, since the backend would skip videos anyway.
  const [ffmpegAvailable, setFfmpegAvailable] = useState<boolean | null>(null);
  const canScanVideos = platform.capabilities.canScanVideos;
  useEffect(() => {
    if (!canScanVideos || !platform.checkVideoSupport) return;
    platform
      .checkVideoSupport()
      .then((info) => setFfmpegAvailable(info.available))
      .catch(() => setFfmpegAvailable(false));
  }, [canScanVideos, platform]);

  const chooseSaveFolder = async () => {
    const picked = await platform.pickFolders();
    if (picked?.[0]) setSaveFolder(picked[0]);
  };

  return (
    <>
      {/* Show Grid Position */}
      <FormControlLabel
        control={
          <Switch
            checked={showGridPosition}
            onChange={(e) => setShowGridPosition(e.target.checked)}
          />
        }
        label={t.settings.showGridPosition}
        sx={{ mb: 1 }}
      />

      {/* Confirm before delete */}
      <FormControlLabel
        control={
          <Switch
            checked={confirmDelete}
            onChange={(e) => setConfirmDelete(e.target.checked)}
          />
        }
        label={t.settings.confirmDelete}
        sx={{ mb: 1 }}
      />

      {/* Show delete toast */}
      <FormControlLabel
        control={
          <Switch
            checked={showDeleteToast}
            onChange={(e) => setShowDeleteToast(e.target.checked)}
          />
        }
        label={t.settings.showDeleteToast}
        sx={{ mb: platform.capabilities.canUseVibrancy ? 1 : 2 }}
      />

      {/* Window vibrancy — frosted glass (macOS desktop only) */}
      {platform.capabilities.canUseVibrancy && (
        <FormControlLabel
          control={
            <Switch
              checked={vibrancy}
              onChange={(e) => setVibrancy(e.target.checked)}
            />
          }
          label={t.settings.vibrancy}
          sx={{ mb: 2 }}
        />
      )}

      {/* Video keyframes — inline-expand videos into their I-frames during
          folder scans (desktop only; needs ffmpeg on the machine). */}
      {canScanVideos && (
        <Box sx={{ mb: 2 }}>
          <FormControlLabel
            control={
              <Switch
                checked={videoKeyframes === "on"}
                disabled={ffmpegAvailable === false}
                onChange={(e) =>
                  setVideoKeyframes(e.target.checked ? "on" : "off")
                }
              />
            }
            label={t.settings.videoKeyframes}
          />
          <Typography
            variant="caption"
            display="block"
            color={
              ffmpegAvailable === false ? "warning.main" : "text.secondary"
            }
            sx={{ ml: 4 }}
          >
            {ffmpegAvailable === false
              ? t.settings.videoKeyframesMissing
              : t.settings.videoKeyframesHint}
          </Typography>
        </Box>
      )}

      {/* Save-to folder — destination for the context menu's "Save to Folder"
          action (desktop only; the menu item appears once a folder is set). */}
      {platform.saveImageToFolder && (
        <Box sx={{ mb: 2 }}>
          <Typography variant="subtitle2" sx={{ mb: 1 }}>
            {t.settings.saveFolder}
          </Typography>
          <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
            <Button size="small" variant="outlined" onClick={chooseSaveFolder}>
              {t.settings.saveFolderChoose}
            </Button>
            <Typography
              variant="caption"
              color={saveFolder ? "text.secondary" : "text.disabled"}
              sx={{ flex: 1, wordBreak: "break-all" }}
            >
              {saveFolder || t.settings.saveFolderNone}
            </Typography>
            {saveFolder && (
              <IconButton
                size="small"
                aria-label={t.settings.saveFolderClear}
                onClick={() => setSaveFolder("")}
              >
                <ClearIcon fontSize="small" />
              </IconButton>
            )}
          </Box>
        </Box>
      )}
    </>
  );
}
