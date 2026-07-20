import { getPlatform } from "@/context/PlatformContext";
import { useAppStore } from "@/stores/appStore";
import { useSettingsStore } from "@/stores/settingsStore";
import { useViewerStore } from "@/stores/viewerStore";

/**
 * Move the image at the given viewer-store index to trash and drop it from the
 * store. Returns false (and no-ops) when deletion isn't supported or the index
 * is stale. Usable outside React — the grid context menu and the shared
 * confirmation dialog both call it.
 */
export async function deleteImageAt(index: number): Promise<boolean> {
  const platform = getPlatform();
  if (!platform.capabilities.canDeleteFiles) return false;
  const img = useViewerStore.getState().images[index];
  if (!img) return false;
  try {
    await platform.deleteFile(img.source);
    useViewerStore.getState().removeImage(index);
    return true;
  } catch (err) {
    console.error("Failed to delete image:", err);
    return false;
  }
}

/**
 * Copy an image to the system clipboard by source URI. Usable outside React —
 * both the grid-tile and viewer context menus call it.
 *
 * Desktop routes through the native `platform.copyImage` (NSPasteboard via
 * Rust): the webview Clipboard API is unreliable there — WKWebView only allows
 * `navigator.clipboard.write` inside a live user gesture, which has expired by
 * the time a native context-menu action arrives over IPC. Web falls back to
 * the browser Clipboard API, re-encoding to PNG via a canvas since that's the
 * only image type `ClipboardItem` accepts.
 */
export async function copyImageToClipboard(source: string): Promise<void> {
  const platform = getPlatform();
  try {
    if (platform.copyImage) {
      await platform.copyImage(source);
      return;
    }
    const res = await fetch(platform.getImageUrl(source));
    const blob = await res.blob();
    const bitmap = await createImageBitmap(blob);
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    canvas.getContext("2d")?.drawImage(bitmap, 0, 0);
    bitmap.close();
    const png = await new Promise<Blob | null>((resolve) =>
      canvas.toBlob(resolve, "image/png"),
    );
    if (png) {
      await navigator.clipboard.write([
        new ClipboardItem({ "image/png": png }),
      ]);
    }
  } catch (err) {
    console.error("Failed to copy image:", err);
  }
}

/**
 * Save an image's original file into the folder chosen in settings
 * (`saveFolder`). No-op when the platform can't save or no folder is
 * configured — callers hide the menu item in both cases, this guard is just
 * belt-and-braces. Usable outside React — both context menus call it.
 */
export async function saveImageToFolder(source: string): Promise<void> {
  const platform = getPlatform();
  const folder = useSettingsStore.getState().saveFolder;
  if (!platform.saveImageToFolder || !folder) return;
  try {
    await platform.saveImageToFolder(source, folder);
  } catch (err) {
    console.error("Failed to save image to folder:", err);
  }
}

/**
 * Grid-tile delete entry point. Honours the `confirmDelete` setting: when on it
 * routes through the shared confirmation dialog (mounted in HomePage) by
 * stashing the index in the app store; otherwise it deletes immediately.
 */
export function requestDeleteImageAt(index: number): void {
  if (useSettingsStore.getState().confirmDelete) {
    useAppStore.setState({ pendingDeleteIndex: index });
  } else {
    void deleteImageAt(index);
  }
}
