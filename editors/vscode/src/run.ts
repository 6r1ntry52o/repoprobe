import { spawn } from "node:child_process";

export interface ProcessResult {
  stdout: string;
  stderr: string;
  /** The exit code; null when the process was ended (timeout). */
  code: number | null;
  timedOut: boolean;
}

export interface RunOptions {
  env?: NodeJS.ProcessEnv;
  cwd?: string;
  timeoutMs: number;
  /** How long the output is still read after the process exits (default 1.5 s). */
  drainMs?: number;
}

/** Ends `pid` and every process it started (taskkill /T on Windows). */
export function killTree(pid: number | undefined): void {
  if (!pid) return;
  if (process.platform === "win32") {
    spawn("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true, stdio: "ignore" }).on("error", () => undefined);
    return;
  }
  try {
    process.kill(pid, "SIGKILL");
  } catch {
    // Already gone.
  }
}

/**
 * Runs a program and collects its output. It settles when the program exits: a process it started
 * that still holds the output pipes (an MSBuild node, a language server) does not keep the caller
 * waiting — the output is read for a moment longer, then the pipes are let go. At the timeout the
 * whole process tree is ended, and the result says so.
 */
export function runProcess(path: string, args: string[], options: RunOptions): Promise<ProcessResult> {
  return new Promise((resolve, reject) => {
    const child = spawn(path, args, { env: options.env, cwd: options.cwd, windowsHide: true });
    let stdout = "";
    let stderr = "";
    let code: number | null = null;
    let timedOut = false;
    let settled = false;
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => { stdout += chunk; });
    child.stderr.on("data", (chunk: string) => { stderr += chunk; });
    const letGo = (): void => {
      child.stdout.destroy();
      child.stderr.destroy();
      finish();
    };
    const finish = (): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ stdout, stderr, code, timedOut });
    };
    const timer = setTimeout(() => {
      timedOut = true;
      killTree(child.pid);
      setTimeout(letGo, 1_000);
    }, options.timeoutMs);
    child.on("error", (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(error);
    });
    child.on("exit", (exitCode) => {
      code = exitCode;
      setTimeout(letGo, options.drainMs ?? 1_500);
    });
    child.on("close", (exitCode) => {
      if (exitCode !== null) code = exitCode;
      finish();
    });
  });
}
