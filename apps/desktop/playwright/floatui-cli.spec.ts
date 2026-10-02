import { execFile } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { expect, test } from "@playwright/test";

const execute = promisify(execFile);
const cli = fileURLToPath(new URL("../scripts/floatui.mjs", import.meta.url));

test("floatui opens detached sessions and exits cleanly before reconnecting and closing", async () => {
  test.setTimeout(60_000);
  const project = await mkdtemp(join(tmpdir(), "floatui-cli-"));
  const call = (command: string) => execute(process.execPath, [cli, "--mock", "--project", project, command], { timeout: 20_000 });
  try {
    await expect(call("--not-a-floatui-option")).rejects.toMatchObject({ code: 1 });
    // Each fresh open starts detached processes, the path that used to abort libuv on Windows.
    for (let attempt = 0; attempt < 2; attempt += 1) {
      expect((await call("open")).stdout).toContain("Float DAW UI ready");
      const session = JSON.parse(await readFile(join(project, ".floatdaw/floatui.json"), "utf8"));
      const snapshot = JSON.parse((await call("snapshot")).stdout);
      expect(snapshot.tracks).toEqual([]);
      expect((await call("close")).stdout).toContain("Closed Float DAW UI session");
      for (const pid of [session.vitePid, session.daemonPid]) {
        await expect.poll(() => {
          try { process.kill(pid, 0); return true; } catch { return false; }
        }).toBe(false);
      }
    }
  } finally {
    await call("close");
    await rm(project, { recursive: true, force: true });
  }
});
