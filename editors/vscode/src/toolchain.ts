import { existsSync } from "node:fs";
import { delimiter, join } from "node:path";

export interface ResolvedCli {
  path: string;
  bundled: boolean;
}

export function bundledBin(extensionPath: string): string {
  return join(extensionPath, "bin");
}

export function bundledExecutable(
  extensionPath: string,
  name: string,
  platform: NodeJS.Platform = process.platform
): string | undefined {
  const file = join(bundledBin(extensionPath), platform === "win32" ? `${name}.exe` : name);
  return existsSync(file) ? file : undefined;
}

export function resolveCli(
  configured: string,
  extensionPath: string,
  platform: NodeJS.Platform = process.platform
): ResolvedCli {
  const explicit = configured.trim();
  if (explicit) return { path: explicit, bundled: false };
  const bundled = bundledExecutable(extensionPath, "repoprobe", platform);
  return bundled
    ? { path: bundled, bundled: true }
    : { path: "repoprobe", bundled: false };
}

export function cliEnvironment(
  extensionPath: string,
  useBundledTools: boolean,
  base: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform
): NodeJS.ProcessEnv {
  const environment = { ...base };
  if (!useBundledTools) return environment;

  const bin = bundledBin(extensionPath);
  const pathKey = Object.keys(environment).find((key) => key.toLowerCase() === "path") ?? "PATH";
  const paths = (environment[pathKey] ?? "").split(delimiter).filter(Boolean);
  if (!paths.some((entry) => entry.toLowerCase() === bin.toLowerCase())) {
    environment[pathKey] = [bin, ...paths].join(delimiter);
  }

  if (!environment.REPOPROBE_LAZYMSBUILD) {
    const lazymsbuild = bundledExecutable(extensionPath, "lazymsbuild", platform);
    if (lazymsbuild) environment.REPOPROBE_LAZYMSBUILD = lazymsbuild;
  }
  return environment;
}
