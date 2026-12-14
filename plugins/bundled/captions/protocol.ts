// What `main` (which keeps the log) and the panel (which shows it) pass with `postMessage`. The
// panel's engine goes when its tab is switched away, so the log lives in `main`.

export interface Line {
  id: number;
  text: string;
  /** When it went on air (TOT, Unix ms); `null` when the stream has no TOT yet. */
  broadcastTimeMs: number | null;
}

/** `captions/line` appends one line; the panel then keeps the last `limit`, as `main` does. */
export type ToPanel = { type: "captions/lines"; lines: Line[] } | { type: "captions/line"; line: Line; limit: number };

export type ToMain = { type: "captions/sync" } | { type: "captions/clear" };

export function isMessage<T extends { type: string }>(data: unknown): data is T {
  return typeof data === "object" && data !== null && typeof (data as { type?: unknown }).type === "string" && (data as { type: string }).type.startsWith("captions/");
}
