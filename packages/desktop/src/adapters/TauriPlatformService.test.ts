import { expect, it, vi } from "vitest";

const { handlers, invokeMock } = vi.hoisted(() => ({
  handlers: new Map<string, (event: { payload: unknown }) => void>(),
  invokeMock: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name, handler) => {
    handlers.set(name, handler);
    return () => handlers.delete(name);
  }),
}));
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("@tauri-apps/plugin-store", () => ({ load: vi.fn() }));

it("keeps count updates active throughout video expansion and cleans up after failure", async () => {
  const { tauriPlatformService } = await import("./TauriPlatformService");
  invokeMock.mockImplementation(async (command) => {
    if (command === "get_image_server_port")
      return { port: 1234, token: "fixture" };
    handlers.get("images:count")?.({ payload: { total: 1 } });
    handlers.get("images:count")?.({ payload: { total: 1062 } });
    throw new Error("decoder failed");
  });
  const counts: number[] = [];
  await expect(
    tauriPlatformService.scanImages(
      {
        paths: ["/clip.mp4"],
        formats: ["jpg"],
        page_size: 50,
        sort_method: "name-asc",
        video_keyframes: true,
      },
      () => {},
      () => {},
      (count) => counts.push(count),
    ),
  ).rejects.toThrow("decoder failed");
  expect(counts).toEqual([1, 1062]);
  expect(handlers.size).toBe(0);
});

it("isolates full-screen originals from the grid while keeping viewer URLs stable", async () => {
  const { tauriPlatformService: platform } = await import(
    "./TauriPlatformService"
  );
  invokeMock.mockImplementation(async (command) =>
    command === "get_image_server_port"
      ? { port: 1234, token: "fixture" }
      : undefined,
  );
  await platform.scanImages(
    {
      paths: ["/photos"],
      formats: ["jpg"],
      page_size: 50,
      sort_method: "name-asc",
      video_keyframes: false,
    },
    () => {},
    () => {},
  );
  const source = "/photos/a & b#1.jpg";
  const grid = platform.getImageUrl(source);
  const viewer = platform.getImageUrl(source, 0);
  expect(viewer).not.toBe(grid);
  expect(platform.getImageUrl(source, 1)).not.toBe(viewer);
  expect(platform.getImageUrl(source, 0)).toBe(viewer);
  for (const url of [grid, viewer]) {
    const parsed = new URL(url);
    expect(parsed.pathname).toBe("/image");
    expect(parsed.searchParams.get("path")).toBe(source);
    expect(parsed.searchParams.get("t")).toBe("fixture");
  }
});
