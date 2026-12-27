import type {
  ArchiveInfo,
  CacheCleanupStrategy,
  CachePolicy,
  CacheStats,
  ContextMenuEntry,
  FolderThumbnailsMode,
  ImageBatch,
  MigrationCandidate,
  PasswordStorageMode,
  PlatformService,
  ScanArchiveParams,
  ScanParams,
  Settings,
  SourceOverride,
  Thumbnail,
  VideoKeyframesMode,
  VideoSupportInfo,
} from "@mason-gallery/core";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { open } from "@tauri-apps/plugin-dialog";
import { load } from "@tauri-apps/plugin-store";

const STORE_FILE = "settings.json";

// Window vibrancy uses the macOS-only hudWindow effect; the toggle is hidden
// elsewhere.
const isMac =
  typeof navigator !== "undefined" &&
  navigator.platform.toLowerCase().includes("mac");

let cachedServerPort: number | null = null;
let cachedServerToken = "";

async function getServerPort(): Promise<number> {
  if (cachedServerPort !== null) return cachedServerPort;
  const info = await invoke<{ port: number; token: string }>(
    "get_image_server_port",
  );
  cachedServerPort = info.port;
  cachedServerToken = info.token;
  return cachedServerPort;
}

function parseThumbUri(
  thumbId: string,
): { source: string; entry: string; w: string } | null {
  // Expected: mg-thumb:///<sourceHash>/<entryHash>?w=<width>
  const m = thumbId.match(/^mg-thumb:\/\/\/([^/]+)\/([^?]+)\?w=(\d+)/);
  if (!m?.[1] || !m[2] || !m[3]) return null;
  return { source: m[1], entry: m[2], w: m[3] };
}

export const tauriPlatformService: PlatformService = {
  capabilities: {
    canDeleteFiles: true,
    canRevealFile: true,
    canSelectFolder: true,
    hasCustomTitlebar: true,
    // macOS shows the native menu + a button-less drag strip, so surface the
    // action buttons inline in the content bar there instead.
    hasTitlebarActions: !isMac,
    canAutoUpdate: false,
    canDragDropFolders: true,
    canBrowseArchives: true,
    canUseVibrancy: isMac,
    canScanVideos: true,
  },

  async scanImages(
    params: ScanParams,
    onBatch: (batch: ImageBatch) => void,
    onComplete: () => void,
    onCount?: (total: number) => void,
  ): Promise<void> {
    await getServerPort();

    let unlistenCount: (() => void) | undefined;
    if (onCount) {
      unlistenCount = await listen<{ total: number }>(
        "images:count",
        (event) => {
          onCount(event.payload.total);
        },
      );
    }

    const unlisten = await listen<ImageBatch>("images:batch", (event) => {
      const batch = event.payload;
      if (batch.images.length > 0) {
        onBatch(batch);
      }
      if (batch.done) {
        onComplete();
      }
    });

    try {
      await invoke("scan_directory", { params });
    } finally {
      unlisten();
      unlistenCount?.();
    }
  },

  getImageUrl(source: string, viewerScanId?: number): string {
    if (cachedServerPort === null) {
      throw new Error(
        "Image server port not initialized. Call scanImages first.",
      );
    }
    // WebKit can reuse the grid's lower-detail decode in the lightbox.
    // Isolate viewer requests per scan so Reload also gets a fresh decode.
    const url = `http://localhost:${cachedServerPort}/image?path=${encodeURIComponent(source)}&t=${cachedServerToken}`;
    return viewerScanId === undefined ? url : `${url}&viewer=${viewerScanId}`;
  },

  getThumbUrl(thumbId: string): string {
    if (cachedServerPort === null) {
      return "";
    }
    const parsed = parseThumbUri(thumbId);
    if (!parsed) return "";
    const { source, entry, w } = parsed;
    return `http://localhost:${cachedServerPort}/thumb?source=${encodeURIComponent(source)}&entry=${encodeURIComponent(entry)}&w=${w}&t=${cachedServerToken}`;
  },

  async showContextMenu(entries: ContextMenuEntry[]): Promise<void> {
    const { Menu, MenuItem, PredefinedMenuItem } = await import(
      "@tauri-apps/api/menu"
    );
    const items = await Promise.all(
      entries.map((entry) =>
        "separator" in entry
          ? PredefinedMenuItem.new({ item: "Separator" })
          : MenuItem.new({
              text: entry.label,
              enabled: entry.enabled ?? true,
              action: () => {
                void entry.action();
              },
            }),
      ),
    );
    const menu = await Menu.new({ items });
    await menu.popup();
  },

  async copyImage(source: string): Promise<void> {
    await invoke("copy_image_to_clipboard", { source });
  },

  async saveImageToFolder(source: string, folder: string): Promise<void> {
    await invoke("save_image_to_folder", { source, folder });
  },

  async checkVideoSupport(): Promise<VideoSupportInfo> {
    return invoke<VideoSupportInfo>("check_video_support");
  },

  async deleteFile(path: string): Promise<void> {
    await invoke("delete_to_trash", { path });
  },

  async revealFile(path: string): Promise<void> {
    const { revealItemInDir } = await import("@tauri-apps/plugin-opener");
    await revealItemInDir(path);
  },

  async pickFolders(): Promise<string[] | null> {
    const selected = await open({ directory: true, multiple: true });
    if (!selected) return null;
    return Array.isArray(selected) ? selected : [selected];
  },

  onDragDrop(callback: (paths: string[]) => void): () => void {
    let unlistenFn: (() => void) | null = null;

    getCurrentWebviewWindow()
      .onDragDropEvent((event) => {
        if (event.payload.type === "drop") {
          const paths = event.payload.paths;
          if (paths.length > 0) {
            callback(paths);
          }
        }
      })
      .then((fn) => {
        unlistenFn = fn;
      });

    return () => {
      unlistenFn?.();
    };
  },

  async loadSettings(): Promise<Partial<Settings>> {
    const store = await load(STORE_FILE, { defaults: {}, autoSave: true });
    const formats = await store.get<string[]>("formats");
    const sortMethod = await store.get<Settings["sortMethod"]>("sortMethod");
    const pageSize = await store.get<number>("pageSize");
    const columnGutter = await store.get<number>("columnGutter");
    const cornerRadius = await store.get<number>("cornerRadius");
    const theme = await store.get<Settings["theme"]>("theme");
    const breakpoints = await store.get<Settings["breakpoints"]>("breakpoints");
    const layoutMode = await store.get<Settings["layoutMode"]>("layoutMode");
    const rowHeight = await store.get<number>("rowHeight");
    const showGridPosition = await store.get<boolean>("showGridPosition");
    const confirmDelete = await store.get<boolean>("confirmDelete");
    const showDeleteToast = await store.get<boolean>("showDeleteToast");
    const cachePolicy = await store.get<CachePolicy>("cachePolicy");
    const thumbnailSizes = await store.get<number[]>("thumbnailSizes");
    const folderThumbnails =
      await store.get<FolderThumbnailsMode>("folderThumbnails");
    const vibrancy = await store.get<boolean>("vibrancy");
    const saveFolder = await store.get<string>("saveFolder");
    const videoKeyframes =
      await store.get<VideoKeyframesMode>("videoKeyframes");

    return {
      ...(formats != null && { formats }),
      ...(sortMethod != null && { sortMethod }),
      ...(pageSize != null && { pageSize }),
      ...(columnGutter != null && { columnGutter }),
      ...(cornerRadius != null && { cornerRadius }),
      ...(theme != null && { theme }),
      ...(breakpoints != null && { breakpoints }),
      ...(layoutMode != null && { layoutMode }),
      ...(rowHeight != null && { rowHeight }),
      ...(showGridPosition != null && { showGridPosition }),
      ...(confirmDelete != null && { confirmDelete }),
      ...(showDeleteToast != null && { showDeleteToast }),
      ...(cachePolicy != null && { cachePolicy }),
      ...(thumbnailSizes != null && { thumbnailSizes }),
      ...(folderThumbnails != null && { folderThumbnails }),
      ...(vibrancy != null && { vibrancy }),
      ...(saveFolder != null && { saveFolder }),
      ...(videoKeyframes != null && { videoKeyframes }),
    };
  },

  async saveSettings(key: string, value: unknown): Promise<void> {
    const store = await load(STORE_FILE, { defaults: {}, autoSave: true });
    await store.set(key, value);
  },

  async listDirectoryTree(paths: string[]): Promise<string[]> {
    const result = await invoke<{ directories: string[] }>(
      "list_directory_tree",
      { paths },
    );
    return result.directories;
  },

  async pickArchive(): Promise<string | null> {
    const selected = await open({
      multiple: false,
      filters: [
        {
          name: "Archives",
          extensions: ["zip", "rar", "7z", "cbz", "cbr"],
        },
      ],
    });
    if (!selected) return null;
    return Array.isArray(selected) ? (selected[0] ?? null) : selected;
  },

  async scanArchive(
    params: ScanArchiveParams,
    onBatch: (batch: ImageBatch) => void,
    onComplete: () => void,
    onCount?: (total: number) => void,
  ): Promise<void> {
    await getServerPort();

    let unlistenCount: (() => void) | undefined;
    if (onCount) {
      unlistenCount = await listen<{ total: number }>(
        "images:count",
        (event) => {
          onCount(event.payload.total);
          unlistenCount?.();
        },
      );
    }

    const unlisten = await listen<ImageBatch>("images:batch", (event) => {
      const batch = event.payload;
      if (batch.images.length > 0) {
        onBatch(batch);
      }
      if (batch.done) {
        onComplete();
        unlisten();
      }
    });

    await invoke("scan_archive", { params });
  },

  async getArchiveInfo(path: string): Promise<ArchiveInfo> {
    return invoke<ArchiveInfo>("get_archive_info", { path });
  },

  async getCacheStats(): Promise<CacheStats[]> {
    return invoke<CacheStats[]>("get_cache_stats");
  },

  async clearThumbnails(sourceId?: number): Promise<void> {
    await invoke("clear_thumbnails", { sourceId: sourceId ?? null });
  },

  async clearExtracted(sourceId?: number): Promise<void> {
    await invoke("clear_extracted", { sourceId: sourceId ?? null });
  },

  async pinCache(sourceId: number, pinned: boolean): Promise<void> {
    await invoke("pin_cache", { sourceId, pinned });
  },

  async unlockArchive(
    path: string,
    password: string,
    remember: boolean,
    storageMode?: PasswordStorageMode,
  ): Promise<void> {
    await invoke("unlock_archive", {
      path,
      password,
      remember,
      storageMode: storageMode ?? null,
    });
  },

  async checkMigration(path: string): Promise<MigrationCandidate | null> {
    return invoke<MigrationCandidate | null>("check_migration", { path });
  },

  async confirmMigration(sourceId: number, newPath: string): Promise<void> {
    await invoke("confirm_migration", { sourceId, newPath });
  },

  async startupCacheCleanup(strategy: CacheCleanupStrategy): Promise<void> {
    await invoke("startup_cache_cleanup", { strategy });
  },

  async setCachePolicy(policy: CachePolicy): Promise<void> {
    await invoke("set_cache_policy", { policy });
  },

  async setSourcePolicy(
    sourceId: number,
    override: SourceOverride | null,
  ): Promise<void> {
    await invoke("set_source_policy", {
      sourceId,
      policyOverride: override,
    });
  },

  async requestThumbnail(
    sourceId: number,
    entryPath: string,
    widths?: number[],
  ): Promise<{ enqueued: boolean; skipped: boolean }> {
    const result = await invoke<{
      enqueued: boolean;
      skipped: boolean;
      reason?: string;
    }>("request_thumbnail", {
      params: { sourceId, entryPath, widths: widths ?? [] },
    });
    return { enqueued: result.enqueued, skipped: result.skipped };
  },

  async cancelThumbnail(sourceId: number, entryPath: string): Promise<void> {
    await invoke("cancel_thumbnail", {
      params: { sourceId, entryPath },
    });
  },

  onThumbnailsReady(
    callback: (event: {
      sourceId: number;
      entryPath: string;
      thumbnails: Thumbnail[];
    }) => void,
  ): () => void {
    let unlistenFn: (() => void) | null = null;
    let unsubscribed = false;

    listen<{
      sourceId: number;
      entryPath: string;
      thumbnails: Thumbnail[];
    }>("images:thumbnails", (event) => {
      callback(event.payload);
    }).then((fn) => {
      if (unsubscribed) {
        fn();
      } else {
        unlistenFn = fn;
      }
    });

    return () => {
      unsubscribed = true;
      unlistenFn?.();
    };
  },
};
