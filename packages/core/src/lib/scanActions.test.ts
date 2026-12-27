import { beforeEach, describe, expect, it, vi } from "vitest";
import { setPlatform } from "@/context/PlatformContext";
import { useAppStore } from "@/stores/appStore";
import { useSettingsStore } from "@/stores/settingsStore";
import { useViewerStore } from "@/stores/viewerStore";
import type { ImageBatch, PlatformService, ScanParams } from "@/types";

function platformStub(
  scanImages: PlatformService["scanImages"],
): PlatformService {
  return {
    capabilities: {
      canDeleteFiles: false,
      canRevealFile: false,
      canSelectFolder: true,
      hasCustomTitlebar: false,
      hasTitlebarActions: false,
      canAutoUpdate: false,
      canDragDropFolders: false,
      canBrowseArchives: false,
      canUseVibrancy: false,
    },
    scanImages,
    getImageUrl: (source) => source,
    getThumbUrl: () => "",
    deleteFile: async () => {},
    revealFile: async () => {},
    pickFolders: async () => null,
    onDragDrop: () => () => {},
    loadSettings: async () => ({}),
    saveSettings: async () => {},
    listDirectoryTree: async () => [],
    clearThumbnails: async () => {},
    clearExtracted: async () => {},
  };
}

beforeEach(() => {
  useAppStore.getState().reset();
  useViewerStore.getState().resetAndScan();
  useViewerStore.getState().reset();
  useSettingsStore.setState({
    formats: [".jpg"],
    sortMethod: "name-asc",
    pageSize: 50,
  });
});

describe("scanActions module surface", () => {
  it("exports the expected scan actions", async () => {
    const mod = await import("@/lib/scanActions");
    expect(typeof mod.startScan).toBe("function");
    expect(typeof mod.refresh).toBe("function");
    expect(typeof mod.incrementalRefresh).toBe("function");
    expect(typeof mod.openFolderAndScan).toBe("function");
    expect(typeof mod.startArchiveScan).toBe("function");
    expect(typeof mod.executeArchiveScan).toBe("function");
    expect(typeof mod.resetToDropZone).toBe("function");
    expect(typeof mod.expandLockedArchive).toBe("function");
  });
});

describe("reload semantics", () => {
  it("ignores videos in folders even with the legacy setting enabled", async () => {
    const scanImages = vi.fn<PlatformService["scanImages"]>(async () => {});
    const platform = platformStub(scanImages);
    platform.capabilities.canScanVideos = true;
    setPlatform(platform);
    useSettingsStore.setState({ videoKeyframes: "on" });
    const { startScan } = await import("@/lib/scanActions");
    await startScan(["/photos"]);
    expect(scanImages.mock.calls[0]?.[0].video_keyframes).toBe(false);
  });

  it("expands Finder-opened video files and preserves that choice on refresh", async () => {
    const scanImages = vi.fn<PlatformService["scanImages"]>(async () => {});
    const platform = platformStub(scanImages);
    platform.capabilities.canScanVideos = true;
    setPlatform(platform);
    useSettingsStore.setState({ videoKeyframes: "off" });
    const { startScan, refresh } = await import("@/lib/scanActions");
    await startScan(["/movies/clip.mp4"], false, true);
    await refresh();
    expect(
      scanImages.mock.calls.map((call) => call[0].video_keyframes),
    ).toEqual([true, true]);
    await startScan(["/movies"], false, true);
    expect(scanImages.mock.calls[2]?.[0].video_keyframes).toBe(false);
  });

  it("does not expand a video supplied through ordinary scan or drop paths", async () => {
    const scanImages = vi.fn<PlatformService["scanImages"]>(async () => {});
    const platform = platformStub(scanImages);
    platform.capabilities.canScanVideos = true;
    setPlatform(platform);
    const { startScan } = await import("@/lib/scanActions");
    await startScan(["/movies/clip.mp4"]);
    expect(scanImages.mock.calls[0]?.[0].video_keyframes).toBe(false);
  });

  it("uses a full rescan for toolbar refresh actions", async () => {
    const scanImages = vi.fn(
      async (
        _params: ScanParams,
        onBatch: (batch: ImageBatch) => void,
        onComplete: () => void,
        onCount?: (total: number) => void,
      ) => {
        onCount?.(1);
        onBatch({
          images: [
            {
              source: "/photos/a.jpg",
              relativePath: "a.jpg",
              width: 300,
              height: 200,
            },
          ],
          done: false,
        });
        onComplete();
      },
    );
    setPlatform(platformStub(scanImages));
    useAppStore.getState().setFolders(["/photos"]);
    useViewerStore.getState().appendImages([
      {
        source: "/photos/a.jpg",
        relativePath: "a.jpg",
        width: 100,
        height: 100,
      },
    ]);

    const { incrementalRefresh } = await import("@/lib/scanActions");
    await incrementalRefresh();

    expect(scanImages).toHaveBeenCalledTimes(1);
    expect(scanImages.mock.calls[0]?.[0]).toMatchObject({
      paths: ["/photos"],
      formats: [".jpg"],
      page_size: 50,
      sort_method: "name-asc",
    });
    expect(useViewerStore.getState().images).toEqual([
      {
        source: "/photos/a.jpg",
        relativePath: "a.jpg",
        width: 300,
        height: 200,
      },
    ]);
  });
});
