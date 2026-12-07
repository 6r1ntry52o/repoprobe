import assert from "node:assert/strict";
import test from "node:test";
import { runProcess } from "../src/run";

const node = process.execPath;

/** A process that starts a grandchild which keeps the output pipes for `seconds`, prints, and exits. */
const leaveHolder = (seconds: number): string =>
  `const { spawn } = require("node:child_process");` +
  `const holder = spawn(process.execPath, ["-e", "setTimeout(() => {}, ${seconds * 1000})"], { stdio: "inherit", detached: true });` +
  `holder.unref(); console.log("pid " + holder.pid); console.log("done");`;

test("a call settles when the process exits, even if a process it started holds the output", async () => {
  const started = Date.now();
  const result = await runProcess(node, ["-e", leaveHolder(8)], { timeoutMs: 30_000, drainMs: 500 });
  const took = Date.now() - started;
  assert.equal(result.code, 0);
  assert.equal(result.timedOut, false);
  assert.match(result.stdout, /done/);
  assert.ok(took < 5_000, `took ${took} ms: it waited for the grandchild`);
  const pid = Number(/pid (\d+)/.exec(result.stdout)?.[1]);
  try { process.kill(pid); } catch { /* gone */ }
});

test("a timeout ends the whole process tree and says so", async () => {
  const script =
    `const { spawn } = require("node:child_process");` +
    `const child = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "inherit" });` +
    `console.log("pid " + child.pid); setTimeout(() => {}, 60000);`;
  const started = Date.now();
  const result = await runProcess(node, ["-e", script], { timeoutMs: 1_500 });
  const took = Date.now() - started;
  assert.equal(result.timedOut, true);
  assert.ok(took < 8_000, `took ${took} ms`);
  const pid = Number(/pid (\d+)/.exec(result.stdout)?.[1]);
  assert.ok(pid > 0, result.stdout);
  // taskkill /T runs on its own: give it a moment, then the grandchild must be gone.
  await new Promise((resolve) => setTimeout(resolve, 1_500));
  assert.throws(() => process.kill(pid, 0), "the grandchild still runs");
});

test("an ordinary call returns its output and exit code", async () => {
  const result = await runProcess(node, ["-e", "process.stdout.write('x'.repeat(200000)); process.exitCode = 3;"], { timeoutMs: 30_000 });
  assert.equal(result.code, 3);
  assert.equal(result.stdout.length, 200_000);
});
