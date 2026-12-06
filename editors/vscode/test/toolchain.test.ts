import assert from "node:assert/strict";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { delimiter, join } from "node:path";
import { tmpdir } from "node:os";
import test from "node:test";
import { cliEnvironment, resolveCli } from "../src/toolchain";

const root = join(tmpdir(), `repoprobe-toolchain-${process.pid}`);

function setup(): void {
  rmSync(root, { recursive: true, force: true });
  mkdirSync(join(root, "bin"), { recursive: true });
  writeFileSync(join(root, "bin", "repoprobe.exe"), "");
  writeFileSync(join(root, "bin", "lazymsbuild.exe"), "");
  writeFileSync(join(root, "bin", "mixenc.exe"), "");
}

test.beforeEach(setup);
test.after(() => rmSync(root, { recursive: true, force: true }));

test("an empty setting selects the executable bundled in the extension", () => {
  assert.deepEqual(resolveCli("  ", root, "win32"), {
    path: join(root, "bin", "repoprobe.exe"),
    bundled: true
  });
});

test("a configured executable keeps precedence over bundled tools", () => {
  assert.deepEqual(resolveCli(" D:\\tools\\repoprobe.exe ", root, "win32"), {
    path: "D:\\tools\\repoprobe.exe",
    bundled: false
  });
  assert.equal(cliEnvironment(root, false, { PATH: "C:\\Windows" }, "win32").PATH, "C:\\Windows");
});

test("bundled runs expose all sibling tools without overriding an explicit lazymsbuild", () => {
  const environment = cliEnvironment(
    root,
    true,
    { Path: `C:\\Windows${delimiter}C:\\Tools` },
    "win32"
  );
  assert.equal(
    environment.Path,
    `${join(root, "bin")}${delimiter}C:\\Windows${delimiter}C:\\Tools`
  );
  assert.equal(environment.REPOPROBE_LAZYMSBUILD, join(root, "bin", "lazymsbuild.exe"));

  const explicit = cliEnvironment(
    root,
    true,
    { PATH: "C:\\Windows", REPOPROBE_LAZYMSBUILD: "D:\\lazymsbuild.exe" },
    "win32"
  );
  assert.equal(explicit.REPOPROBE_LAZYMSBUILD, "D:\\lazymsbuild.exe");
});

test("PATH falls back when the package has no bundled executable", () => {
  rmSync(join(root, "bin", "repoprobe.exe"));
  assert.deepEqual(resolveCli("", root, "win32"), { path: "repoprobe", bundled: false });
});
