import { getPlatform } from "@/context/PlatformContext";
import { isVideoFilePath } from "@/lib/videoUri";
import { useAppStore } from "@/stores/appStore";
import { useSettingsStore } from "@/stores/settingsStore";
import { useViewerStore } from "@/stores/viewerStore";
import type { ScanParams, WImage } from "@/types";

function computeBatchFolderCounts(
  images: { relativePath: string }[],
): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const img of images) {
    const lastSlash = img.relativePath.lastIndexOf("/");
    if (lastSlash < 0) continue;
    let dir = img.relativePath.substring(0, lastSlash);
    while (dir) {
      counts[dir] = (counts[dir] ?? 0) + 1;
      const parentSlash = dir.lastIndexOf("/");
      dir = parentSlash > 0 ? dir.substring(0, parentSlash) : "";
    }
  }
  return counts;
}

export async function startScan(
  paths: string[],
  isRescan = false,
  allowVideoFiles = false,
) {
  const { resetAndScan, setScanning, appendImages, setTotalCount } =
    useViewerStore.getState();
  const appState = useAppStore.getState();
  const {
    setFolders,
    resetDirectoryState,
    setDirectoryTree,
    updateFolderCounts,
  } = appState;
  const { formats, sortMethod, pageSize } = useSettingsStore.getState();

  resetAndScan();

  // Reset directory state fully on new folder selection; preserve expanded folders on re-scan
  if (isRescan) {
    // Keep expandedFolders and isSidebarOpen; reset counts and tree (will be repopulated)
    useAppStore.setState({
      directoryTree: [],
      selectedFolder: appState.selectedFolder,
      folderImageCounts: {},
    });
  } else {
    resetDirectoryState();
  }
  setFolders(paths);
  useAppStore.setState({ videoFilesExplicitlyOpened: allowVideoFiles });

  const platform = getPlatform();

  // Only the native Open With path opts into video files. Folder discovery
  // never expands videos, regardless of the legacy persisted preference.
  const params: ScanParams = {
    paths,
    formats,
    page_size: pageSize,
    sort_method: sortMethod,
    video_keyframes:
      platform.capabilities.canScanVideos &&
      allowVideoFiles &&
      paths.some(isVideoFilePath),
  };

  // Fetch directory tree in parallel with image scan
  platform
    .listDirectoryTree(paths)
    .then((tree) => setDirectoryTree(tree))
    .catch((e) => console.error("Failed to list directory tree:", e));

  try {
    await platform.scanImages(
      params,
      (batch) => {
        if (batch.images.length > 0) {
          appendImages(batch.images);
          const counts = computeBatchFolderCounts(batch.images);
          if (Object.keys(counts).length > 0) {
            updateFolderCounts(counts);
          }
        }
      },
      () => {
        setScanning(false);
      },
      (total) => {
        setTotalCount(total);
      },
    );
  } catch (e) {
    console.error("Scan failed:", e);
    setScanning(false);
  }
}

export async function openFolderAndScan() {
  const platform = getPlatform();
  const paths = await platform.pickFolders();
  if (paths && paths.length > 0) {
    await startScan(paths);
  }
}

export async function refresh() {
  const { folders, videoFilesExplicitlyOpened } = useAppStore.getState();
  if (folders.length > 0) {
    await startScan(folders, true, videoFilesExplicitlyOpened);
  }
}

export async function incrementalRefresh() {
  await refresh();
}

export async function startArchiveScan(archivePath: string, password?: string) {
  const { resetAndScan, setScanning } = useViewerStore.getState();
  const { setFolders, resetDirectoryState } = useAppStore.getState();

  resetAndScan();
  resetDirectoryState();
  setFolders([archivePath]);
  useAppStore.setState({ archivePath });

  const platform = getPlatform();
  if (!platform.scanArchive) {
    console.error("Archive scanning not supported on this platform");
    setScanning(false);
    return;
  }

  // Check for migration candidate before scanning
  if (platform.checkMigration) {
    try {
      const candidate = await platform.checkMigration(archivePath);
      if (candidate) {
        useAppStore.setState({
          archiveMigrationCandidate: {
            archiveId: candidate.sourceId,
            oldPath: candidate.oldPath,
            newPath: archivePath,
          },
        });
        setScanning(false);
        return; // Wait for user to confirm migration or scan fresh
      }
    } catch {
      // Migration check failed, proceed normally
    }
  }

  await executeArchiveScan(archivePath, password);
}

export async function executeArchiveScan(
  archivePath: string,
  password?: string,
) {
  const { resetAndScan, setScanning, appendImages, setTotalCount } =
    useViewerStore.getState();
  const { formats, sortMethod, pageSize } = useSettingsStore.getState();

  const platform = getPlatform();
  if (!platform.scanArchive) return;

  // Check if solid and warn
  if (platform.getArchiveInfo) {
    try {
      const info = await platform.getArchiveInfo(archivePath);
      if (info.isSolid) {
        useAppStore.setState({
          archiveSolidWarning: archivePath,
        });
        setScanning(false);
        return; // Wait for user confirmation
      }
    } catch {
      // Info check failed, proceed anyway
    }
  }

  resetAndScan();

  try {
    await platform.scanArchive(
      {
        path: archivePath,
        formats,
        pageSize,
        sortMethod,
        password,
      },
      (batch) => {
        if (batch.images.length > 0) {
          appendImages(batch.images);
        }
      },
      () => {
        setScanning(false);
      },
      (total) => {
        setTotalCount(total);
      },
    );
  } catch (e) {
    const errorMsg = String(e);
    if (errorMsg.includes("PasswordRequired")) {
      useAppStore.setState({ archivePasswordNeeded: archivePath });
    } else if (errorMsg.includes("WrongPassword")) {
      useAppStore.setState({ archivePasswordNeeded: archivePath });
    } else {
      console.error("Archive scan failed:", e);
    }
    setScanning(false);
  }
}

export function resetToDropZone() {
  useViewerStore.getState().reset();
  useAppStore.getState().setFolders([]);
}

/**
 * Unlock an encrypted archive that is currently rendered as a locked
 * placeholder inside a folder view, then stream its entries into that
 * placeholder's position without resetting the rest of the grid.
 */
export async function expandLockedArchive(
  archivePath: string,
  password?: string,
): Promise<void> {
  const { replaceLockedArchive } = useViewerStore.getState();
  const { formats, sortMethod, pageSize } = useSettingsStore.getState();
  const platform = getPlatform();
  if (!platform.scanArchive) return;

  const collected: WImage[] = [];
  try {
    await platform.scanArchive(
      {
        path: archivePath,
        formats,
        pageSize,
        sortMethod,
        password,
      },
      (batch) => {
        if (batch.images.length > 0) {
          collected.push(...batch.images);
        }
      },
      () => {
        if (collected.length > 0) {
          replaceLockedArchive(archivePath, collected);
        }
      },
    );
  } catch (e) {
    const errorMsg = String(e);
    if (
      errorMsg.includes("PasswordRequired") ||
      errorMsg.includes("WrongPassword")
    ) {
      useAppStore.setState({ archivePasswordNeeded: archivePath });
    } else {
      console.error("Archive expand failed:", e);
    }
    throw e;
  }
}
