import { mkdtemp, mkdir, readlink, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createServer, loadConfigFromFile, mergeConfig } from "vite";
import { describe, expect, it } from "vitest";

const configFile = fileURLToPath(new URL("../vite.config.ts", import.meta.url));

describe("Vite file watcher", () => {
  it("watches frontend files without following the Tauri Cargo target symlink", async () => {
    const tempRoot = await mkdtemp(path.join(os.tmpdir(), "float-vite-watcher-"));
    const appRoot = path.join(tempRoot, "app");
    const cargoTarget = path.join(tempRoot, "cargo-target");
    const normalFile = path.join(appRoot, "src", "normalfile.txt");
    const targetFile = path.join(cargoTarget, "build-output.txt");
    let server: Awaited<ReturnType<typeof createServer>> | undefined;

    try {
      await mkdir(path.dirname(normalFile), { recursive: true });
      await mkdir(path.join(appRoot, "src-tauri"), { recursive: true });
      await mkdir(cargoTarget, { recursive: true });
      await writeFile(normalFile, "before");
      await writeFile(targetFile, "before");
      await symlink(cargoTarget, path.join(appRoot, "src-tauri", "target"), "dir");

      const loaded = await loadConfigFromFile({ command: "serve", mode: "development" }, configFile);
      expect(loaded).not.toBeNull();
      expect(await readlink(path.join(appRoot, "src-tauri", "target"))).toBe(cargoTarget);

      server = await createServer(
        mergeConfig(loaded!.config, {
          root: appRoot,
          configFile: false,
          server: { host: "127.0.0.1", port: 0, strictPort: false },
        }),
      );

      await new Promise<void>((resolve, reject) => {
        const timeout = setTimeout(() => reject(new Error("Vite watcher did not become ready")), 5_000);
        server!.watcher.once("ready", () => {
          clearTimeout(timeout);
          resolve();
        });
      });

      const changedPaths: string[] = [];
      server.watcher.on("change", (filePath) => changedPaths.push(filePath));
      await writeFile(normalFile, "after");
      await writeFile(targetFile, "after");
      await new Promise((resolve) => setTimeout(resolve, 300));

      expect(changedPaths).toContain(normalFile);
      expect(changedPaths.some((filePath) => filePath.includes(`${path.sep}src-tauri${path.sep}target${path.sep}`))).toBe(
        false,
      );
    } finally {
      await server?.close();
      await rm(tempRoot, { recursive: true, force: true });
    }
  });
});
