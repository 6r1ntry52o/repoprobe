import assert from "node:assert/strict";
import { appendFileSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { FIRST_READ_LIMIT, FollowedJob, LogDecoder, LogFollower, terminalText } from "../src/logview";

test("a terminal gets CR LF line ends", () => {
  assert.equal(terminalText("a\nb\r\nc"), "a\r\nb\r\nc");
});

test("the decoder joins UTF-8 split across reads and turns to CP932 at the first byte that is not UTF-8", () => {
  const decoder = new LogDecoder();
  const bytes = Buffer.from("ビルド開始\n", "utf8");
  assert.equal(decoder.decode(bytes.subarray(0, 4)) + decoder.decode(bytes.subarray(4)), "ビルド開始\n");
  // "エラー" in CP932.
  assert.equal(decoder.decode(Uint8Array.from([0x83, 0x47, 0x83, 0x89, 0x81, 0x5b])), "エラー");
});

function until(condition: () => boolean, timeoutMs = 5_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    const check = (): void => {
      if (condition()) resolve();
      else if (Date.now() > deadline) reject(new Error("timed out"));
      else setTimeout(check, 50);
    };
    check();
  });
}

test("the follower waits for the log, shows what is written as it comes, and stops when the job ends", async () => {
  const folder = mkdtempSync(join(tmpdir(), "repoprobe-logview-"));
  try {
    const log = join(folder, "build.log");
    let job: FollowedJob = { path: undefined, done: false };
    let closed = false;
    const follower = new LogFollower(() => job, () => { closed = true; });
    let shown = "";
    const subscription = follower.onDidWrite((text) => { shown += text; });
    follower.open();
    await until(() => shown.includes("待っています"));
    writeFileSync(log, "1>Build started\n");
    job = { path: log, done: false };
    await until(() => shown.includes("1>Build started\r\n"));
    appendFileSync(log, "1>main.cpp\n");
    await until(() => shown.includes("1>main.cpp\r\n"));
    appendFileSync(log, "Build succeeded.\n");
    job = { path: log, done: true, outcome: "✓ 成功" };
    await until(() => shown.includes("✓ 成功"));
    assert.ok(shown.indexOf("Build succeeded.") < shown.indexOf("✓ 成功"), "the last lines come before the end");
    const length = shown.length;
    appendFileSync(log, "after the end\n");
    await new Promise((resolve) => setTimeout(resolve, 700));
    assert.equal(shown.length, length, "an ended follower reads no more");
    follower.close();
    assert.equal(closed, true);
    subscription.dispose();
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

test("a long log shows only its end", async () => {
  const folder = mkdtempSync(join(tmpdir(), "repoprobe-logview-"));
  try {
    const log = join(folder, "long.log");
    writeFileSync(log, `${"x".repeat(FIRST_READ_LIMIT + 100)}\nlast line\n`);
    const follower = new LogFollower(() => ({ path: log, done: true, outcome: "done" }), () => undefined);
    let shown = "";
    follower.onDidWrite((text) => { shown += text; });
    follower.open();
    await until(() => shown.includes("done"));
    assert.match(shown, /前の 0\.0 MB は省いた/);
    assert.ok(shown.includes("last line"));
    assert.ok(shown.length < FIRST_READ_LIMIT + 1_000);
    follower.close();
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});
