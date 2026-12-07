import { promises as fs } from "node:fs";
import { TextDecoder } from "node:util";
import type * as vscode from "vscode";

/** What a follower needs to know of its job each time it reads. */
export interface FollowedJob {
  /** The log to read now. It may appear late: a build's lazymsbuild log exists once the run starts. */
  path: string | undefined;
  /** The job ended: the follower reads the last lines, says `outcome` and stops. */
  done: boolean;
  outcome?: string;
}

const POLL_MS = 500;
/** A log that is already long shows only its end (the file stays whole on disk). */
export const FIRST_READ_LIMIT = 2 * 1024 * 1024;

/**
 * Decodes a log in pieces: UTF-8, and from the first byte that is not UTF-8 on, CP932 (an MSBuild
 * in a Japanese console writes it).
 */
export class LogDecoder {
  private readonly utf8 = new TextDecoder("utf-8", { fatal: true });
  private fallback: TextDecoder | undefined;

  decode(bytes: Uint8Array): string {
    if (!this.fallback) {
      try {
        return this.utf8.decode(bytes, { stream: true });
      } catch {
        this.fallback = new TextDecoder("shift_jis");
      }
    }
    return this.fallback.decode(bytes, { stream: true });
  }
}

/** A terminal's line ends: the terminal needs CR LF. */
export function terminalText(text: string): string {
  return text.replace(/\r?\n/g, "\r\n");
}

/**
 * Shows a job's log in a terminal while it is written: what is there, then each new piece every
 * half second (the terminal scrolls with it), until the job ends.
 */
export class LogFollower implements vscode.Pseudoterminal {
  private readonly listeners = new Set<(text: string) => unknown>();
  /** vscode.Event<string>, without the vscode module (so that the tests run in plain Node). */
  readonly onDidWrite: vscode.Event<string> = (listener, thisArgs?, disposables?) => {
    const bound = (text: string): unknown => listener.call(thisArgs, text);
    this.listeners.add(bound);
    const disposable = { dispose: () => { this.listeners.delete(bound); } };
    disposables?.push(disposable);
    return disposable;
  };
  private timer: ReturnType<typeof setInterval> | undefined;
  private path: string | undefined;
  private offset = 0;
  private decoder = new LogDecoder();
  private busy = false;
  private finished = false;
  private waitingSaid = false;

  constructor(private readonly look: () => FollowedJob, private readonly onClosed: () => void) {}

  open(): void {
    void this.tick();
    this.timer = setInterval(() => { void this.tick(); }, POLL_MS);
  }

  close(): void {
    this.stop();
    this.onClosed();
  }

  private stop(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = undefined;
  }

  private write(text: string): void {
    if (!text) return;
    const converted = terminalText(text);
    for (const listener of this.listeners) listener(converted);
  }

  private async tick(): Promise<void> {
    if (this.busy || this.finished) return;
    this.busy = true;
    try {
      const job = this.look();
      if (job.path && job.path !== this.path) {
        if (this.path) this.write(`\n── ${job.path} ──\n`);
        this.path = job.path;
        this.offset = 0;
        this.decoder = new LogDecoder();
      }
      if (this.path) {
        await this.readMore();
      } else if (!this.waitingSaid && !job.done) {
        this.write("（ログが書かれ始めるのを待っています…）\n");
        this.waitingSaid = true;
      }
      if (job.done) {
        this.write(`\n── ${job.outcome ?? "終わり"} ──\n`);
        this.finished = true;
        this.stop();
      }
    } finally {
      this.busy = false;
    }
  }

  private async readMore(): Promise<void> {
    let handle: fs.FileHandle;
    try {
      handle = await fs.open(this.path!, "r");
    } catch {
      return;
    }
    try {
      const { size } = await handle.stat();
      if (size < this.offset) {
        this.write("\n── ログが短くなったので頭から読み直す ──\n");
        this.offset = 0;
        this.decoder = new LogDecoder();
      }
      if (this.offset === 0 && size > FIRST_READ_LIMIT) {
        this.offset = size - FIRST_READ_LIMIT;
        this.write(`（前の ${((size - FIRST_READ_LIMIT) / 1024 / 1024).toFixed(1)} MB は省いた。全体は ${this.path}）\n`);
      }
      while (this.offset < size) {
        const length = Math.min(size - this.offset, 1024 * 1024);
        const buffer = Buffer.alloc(length);
        const { bytesRead } = await handle.read(buffer, 0, length, this.offset);
        if (bytesRead <= 0) break;
        this.offset += bytesRead;
        this.write(this.decoder.decode(buffer.subarray(0, bytesRead)));
      }
    } finally {
      await handle.close();
    }
  }
}
