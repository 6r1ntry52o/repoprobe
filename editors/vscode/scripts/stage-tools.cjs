const { execFileSync } = require("node:child_process");
const { copyFileSync, mkdirSync, rmSync } = require("node:fs");
const { join, resolve } = require("node:path");

const extensionRoot = resolve(__dirname, "..");
const repositoryRoot = resolve(extensionRoot, "..", "..");
const workspaceRoot = resolve(repositoryRoot, "..");
const output = join(extensionRoot, "bin");

const tools = [
  {
    name: "repoprobe.exe",
    source: process.env.REPOPROBE_EXE || join(repositoryRoot, "target", "release", "repoprobe.exe")
  },
  {
    name: "lazymsbuild.exe",
    source: process.env.LAZYMSBUILD_EXE
      || join(workspaceRoot, "lazymsbuild", "target", "release", "lazymsbuild.exe")
  },
  {
    name: "LazyMsBuild.Logger.dll",
    source: process.env.LAZYMSBUILD_LOGGER
      || join(workspaceRoot, "lazymsbuild", "logger", "bin", "Release", "net472", "LazyMsBuild.Logger.dll")
  },
  {
    name: "mixenc.exe",
    source: process.env.MIXENC_EXE || join(workspaceRoot, "mixenc", "target", "release", "mixenc.exe")
  }
];

function copyDirectoryFiles(name, sourceRoot, files) {
  const destination = join(output, "licenses", name);
  mkdirSync(destination, { recursive: true });
  for (const file of files) copyFileSync(join(sourceRoot, file), join(destination, file));
}

function generateThirdPartyLicenses(name, sourceRoot, manifest = join(sourceRoot, "Cargo.toml")) {
  const destination = join(output, "licenses", name, "THIRD_PARTY_LICENSES.html");
  try {
    execFileSync(
      process.env.CARGO || "cargo",
      [
        "about", "generate", "--locked", "--fail",
        "--manifest-path", manifest,
        "--config", join(sourceRoot, "about.toml"),
        "about.hbs",
        "-o", destination
      ],
      { cwd: sourceRoot, stdio: "inherit", windowsHide: true }
    );
  } catch (error) {
    throw new Error(`Cannot generate third-party license notices for ${name}: ${error.message}`);
  }
}

rmSync(output, { recursive: true, force: true });
mkdirSync(output, { recursive: true });
for (const tool of tools) {
  try {
    copyFileSync(tool.source, join(output, tool.name));
  } catch (error) {
    throw new Error(`Cannot package ${tool.name} from ${tool.source}: ${error.message}`);
  }
}

copyDirectoryFiles("repoprobe", repositoryRoot, ["LICENSE-MIT", "LICENSE-APACHE"]);
copyDirectoryFiles("lazymsbuild", join(workspaceRoot, "lazymsbuild"), [
  "LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY.md"
]);
copyDirectoryFiles("mixenc", join(workspaceRoot, "mixenc"), [
  "LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY.md"
]);

generateThirdPartyLicenses("repoprobe", repositoryRoot);
generateThirdPartyLicenses(
  "lazymsbuild",
  join(workspaceRoot, "lazymsbuild"),
  join(workspaceRoot, "lazymsbuild", "crates", "lazymsbuild", "Cargo.toml")
);
generateThirdPartyLicenses("mixenc", join(workspaceRoot, "mixenc"));

for (const executable of ["repoprobe.exe", "lazymsbuild.exe", "mixenc.exe"]) {
  execFileSync(join(output, executable), ["--version"], { stdio: "ignore", windowsHide: true });
}
console.log(`Staged repoprobe, lazymsbuild, mixenc and their license notices in ${output}`);
