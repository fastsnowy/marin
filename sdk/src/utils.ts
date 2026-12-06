// Runtime-agnostic helpers usable in both marin's QuickJS host and Node.js.

const MAX_STORAGE_BYTES = 1_048_576;
const MAX_STORAGE_KEY_LEN = 128;

export interface JsonCache<T> {
  /** Builds the underlying `marin.storage` key for `rawKey`. */
  key(rawKey: string): string;
  /** Reads a cached entry if present and younger than `ttlSeconds`. */
  get(rawKey: string, nowSeconds?: number): T | null;
  /** Writes a cached entry if serialized UTF-8 size is at most 1 MiB. Returns `true` when stored. */
  set(rawKey: string, value: T, nowSeconds?: number): boolean;
  /** Deletes a single cached entry. */
  delete(rawKey: string): boolean;
  /** Deletes all cached entries under this cache's prefix and returns the count removed. */
  clear(): number;
}

interface CacheEnvelope<T> {
  fetchedAt: number;
  value: T;
}

function sanitizeKeySegment(segment: string): string {
  const cleaned = segment.replace(/[^A-Za-z0-9._-]/g, "_").replace(/^\.+/, "");
  return cleaned.length > 0 ? cleaned : "_";
}

/**
 * Wraps `marin.storage.getJson` and `marin.storage.setJson` with a TTL in seconds
 * and a 1 MiB UTF-8 byte-length guard.
 */
export function createJsonCache<T>(prefix: string, ttlSeconds: number): JsonCache<T> {
  const cleanPrefix = prefix.length > 0 ? sanitizeKeySegment(prefix) : "";
  const listPrefix =
    cleanPrefix.length === 0 ? "" : /[._-]$/.test(cleanPrefix) ? cleanPrefix : `${cleanPrefix}-`;

  const buildKey = (rawKey: string): string => {
    const cleanKey = sanitizeKeySegment(rawKey);
    const full = `${listPrefix}${cleanKey}`;
    return full.length <= MAX_STORAGE_KEY_LEN ? full : full.slice(0, MAX_STORAGE_KEY_LEN);
  };

  return {
    key: buildKey,
    get(rawKey: string, nowSeconds = Math.floor(Date.now() / 1000)): T | null {
      if (!(ttlSeconds > 0)) return null;
      const stored = marin.storage.getJson<CacheEnvelope<T>>(buildKey(rawKey));
      if (
        stored === null ||
        typeof stored !== "object" ||
        typeof stored.fetchedAt !== "number" ||
        !Number.isFinite(stored.fetchedAt) ||
        !("value" in stored)
      ) {
        return null;
      }
      if (nowSeconds < stored.fetchedAt || nowSeconds - stored.fetchedAt >= ttlSeconds) {
        return null;
      }
      return stored.value;
    },
    set(rawKey: string, value: T, nowSeconds = Math.floor(Date.now() / 1000)): boolean {
      if (!(ttlSeconds > 0)) return false;
      const envelope: CacheEnvelope<T> = { fetchedAt: nowSeconds, value };
      const json = JSON.stringify(envelope);
      if (json === undefined) return false;
      if (new TextEncoder().encode(json).byteLength > MAX_STORAGE_BYTES) {
        return false;
      }
      marin.storage.setJson(buildKey(rawKey), envelope);
      return true;
    },
    delete(rawKey: string): boolean {
      return marin.storage.delete(buildKey(rawKey));
    },
    clear(): number {
      const keys = marin.storage.list(listPrefix);
      let removed = 0;
      for (const k of keys) {
        if (marin.storage.delete(k)) {
          removed += 1;
        }
      }
      return removed;
    },
  };
}

function collapseWhitespace(input: string): string {
  return input.trim().replace(/\s+/g, " ");
}

function stripShortAndEnclosedMarkersRaw(input: string): string {
  const chars = Array.from(input);
  let out = "";
  let i = 0;
  while (i < chars.length) {
    const ch = chars[i] ?? "";
    const cp = ch.codePointAt(0) ?? 0;
    if ((cp >= 0x1f130 && cp <= 0x1f18f) || (cp >= 0x1f200 && cp <= 0x1f25f)) {
      out += " ";
      i += 1;
      continue;
    }
    const close = ch === "[" ? "]" : ch === "［" ? "］" : null;
    if (close !== null) {
      let end = -1;
      for (let j = i + 1; j < chars.length && j <= i + 5; j++) {
        const inner = chars[j];
        if (inner === "[" || inner === "［") break;
        if (inner === close) {
          end = j;
          break;
        }
      }
      if (end > i + 1) {
        out += " ";
        i = end + 1;
        continue;
      }
    }
    out += ch;
    i += 1;
  }
  return out;
}

/**
 * Strips ARIB enclosed broadcast symbols (`🈟`, `🈑`, `🅍`, etc.) and short bracketed
 * EPG markers (`[新]`, `［字］`, `[SS]`, `[無料]`), collapsing whitespace.
 */
export function stripAribMarkers(input: string): string {
  return collapseWhitespace(stripShortAndEnclosedMarkersRaw(input));
}

/** Folds fullwidth ASCII characters (`！`..`～`) and ideographic spaces (`　`) to ASCII. */
export function foldFullwidth(input: string): string {
  let out = "";
  for (const ch of input) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp >= 0xff01 && cp <= 0xff5e) {
      out += String.fromCodePoint(cp - 0xff01 + 0x21);
    } else if (cp === 0x3000) {
      out += " ";
    } else {
      out += ch;
    }
  }
  return out;
}

function isDigitChar(ch: string): boolean {
  const cp = ch.codePointAt(0) ?? 0;
  return (cp >= 0x30 && cp <= 0x39) || (cp >= 0xff10 && cp <= 0xff19);
}

function isAsciiAlphanumeric(ch: string): boolean {
  const cp = ch.codePointAt(0) ?? 0;
  return (cp >= 0x30 && cp <= 0x39) || (cp >= 0x41 && cp <= 0x5a) || (cp >= 0x61 && cp <= 0x7a);
}

const KANJI_NUMERALS = "〇一二三四五六七八九十百千";
const EPISODE_COUNTERS = "話回夜章部弾幕巻集";

function findEpisodeStart(s: string): number | null {
  for (let i = 0; i < s.length; ) {
    const cp = s.codePointAt(i) ?? 0;
    const ch = String.fromCodePoint(cp);
    const nextIdx = i + ch.length;

    if (s.slice(0, i).trim().length > 0 && startsEpisodeAt(s, i, ch, nextIdx)) {
      return i;
    }
    i = nextIdx;
  }
  return null;
}

function startsEpisodeAt(s: string, index: number, ch: string, afterIdx: number): boolean {
  const after = s.slice(afterIdx);
  if (ch === "#" || ch === "＃") {
    const trimmed = after.trimStart();
    const first = Array.from(trimmed)[0];
    return first !== undefined && isDigitChar(first);
  }
  if (ch === "第") {
    const chars = Array.from(after);
    let n = 0;
    while (n < chars.length) {
      const c = chars[n] ?? "";
      if (isDigitChar(c) || KANJI_NUMERALS.includes(c)) {
        n += 1;
      } else {
        break;
      }
    }
    const counter = chars[n];
    return n > 0 && counter !== undefined && EPISODE_COUNTERS.includes(counter);
  }
  if (ch === "「" || ch === "『" || ch === "▽" || ch === "▼") {
    return true;
  }
  if (ch === "(" || ch === "（") {
    const chars = Array.from(after);
    let n = 0;
    while (n < chars.length && isDigitChar(chars[n] ?? "")) {
      n += 1;
    }
    const close = chars[n];
    return n > 0 && (close === ")" || close === "）");
  }
  if (ch === "E" || ch === "e") {
    const beforeChars = Array.from(s.slice(0, index));
    const prev = beforeChars[beforeChars.length - 1];
    if (prev !== undefined && isAsciiAlphanumeric(prev)) {
      return false;
    }
    const word = s.slice(index);
    let rest: string;
    if (word.length >= 7 && word.slice(0, 7).toLowerCase() === "episode") {
      rest = word.slice(7);
    } else if (word.length >= 2 && word.slice(0, 2).toLowerCase() === "ep") {
      rest = word.slice(2);
    } else {
      return false;
    }
    const trimmed = rest.replace(/^[ .#]+/, "");
    const first = Array.from(trimmed)[0];
    return first !== undefined && isDigitChar(first);
  }
  return false;
}

function stripLenticular(input: string): string {
  let s = input.trim();
  for (;;) {
    if (s.startsWith("【")) {
      const end = s.indexOf("】", 1);
      if (end !== -1) {
        const after = s.slice(end + 1).trim();
        if (after.length > 0) {
          s = after;
          continue;
        }
      }
    }
    if (s.endsWith("】")) {
      const open = s.lastIndexOf("【", s.length - 2);
      if (open !== -1) {
        const before = s.slice(0, open).trim();
        if (before.length > 0) {
          s = before;
          continue;
        }
      }
    }
    return s;
  }
}

/**
 * Extracts the series title from a raw EPG program title by removing ARIB markers,
 * outer `【...】` tags (unless the tag is the entire title), and trailing episode/subtitle suffixes.
 */
export function extractSeriesTitle(raw: string): string {
  const stripped = stripShortAndEnclosedMarkersRaw(raw);
  const cut = findEpisodeStart(stripped);
  const slice = cut !== null ? stripped.slice(0, cut) : stripped;
  const withoutLenticular = stripLenticular(slice);
  const trimmed = withoutLenticular.replace(/[\s\-－:：/／・]+$/u, "");
  const title = collapseWhitespace(trimmed);
  return title.length > 0 ? title : collapseWhitespace(raw);
}

/**
 * Extracts the episode and subtitle portion from a raw EPG program title
 * (e.g. `"#01「はじまりの光」"` or `"第12話"`), or returns `null` if none is found.
 */
export function extractEpisode(raw: string): string | null {
  const stripped = stripShortAndEnclosedMarkersRaw(raw);
  const cut = findEpisodeStart(stripped);
  if (cut === null) return null;
  const episode = collapseWhitespace(stripped.slice(cut));
  return episode.length > 0 ? episode : null;
}

/** Normalizes broadcast service and station names for cross-source matching. */
export function normalizeChannelName(raw: string): string {
  const compact = foldFullwidth(raw)
    .replace(/[\s\-・_/]/g, "")
    .toLowerCase();

  if (compact.startsWith("tokyomx")) return "tokyomx";
  if (compact.startsWith("bs11")) return "bs11";
  if (compact.startsWith("nhk総合")) return "nhk総合";
  if (compact.startsWith("nhkeテレ") || compact.startsWith("eテレ")) return "nhkeテレ";
  if (compact.startsWith("テレビ東京") || compact.startsWith("テレ東")) return "テレビ東京";
  if (compact.startsWith("日本テレビ") || compact.startsWith("日テレ")) return "日本テレビ";
  if (compact.startsWith("テレビ朝日") || compact.startsWith("テレ朝")) return "テレビ朝日";
  if (compact.startsWith("フジテレビ")) return "フジテレビ";
  if (compact === "tbs" || compact.startsWith("tbs1") || compact.startsWith("tbsテレビ")) {
    return "tbs";
  }
  if (compact.startsWith("atx")) return "atx";
  if (compact.startsWith("bs日テレ") || compact.startsWith("bs日本")) return "bs日テレ";
  if (compact.startsWith("bs朝日")) return "bs朝日";
  if (compact.startsWith("bstbs")) return "bstbs";
  if (compact.startsWith("bsテレ東") || compact.startsWith("bsジャパン")) return "bsテレ東";
  if (compact.startsWith("bsフジ")) return "bsフジ";
  if (compact.startsWith("mbs") || compact.includes("毎日放送")) return "mbs";
  if (compact.startsWith("abc") || compact.startsWith("朝日放送")) return "abc";
  if (compact.startsWith("関西テレビ") || compact.startsWith("カンテレ")) return "関西テレビ";
  if (compact.startsWith("読売テレビ") || compact === "ytv") return "読売テレビ";
  return compact;
}

/**
 * Formats a Unix timestamp in seconds as `"YYYY-MM-DD"` in JST (`UTC+09:00`).
 * When `dayBoundaryHour` (e.g. `5` for late-night TV schedules) is greater than `0`,
 * times before that hour in JST count toward the previous calendar date.
 */
export function formatJstDate(unixSecs: number, dayBoundaryHour = 0): string {
  if (!Number.isFinite(unixSecs)) {
    throw new RangeError("formatJstDate: unixSecs must be a finite number");
  }
  const jstSeconds = Math.floor(unixSecs) + 9 * 3600;
  let jstMs = jstSeconds * 1000;
  const d = new Date(jstMs);
  if (dayBoundaryHour > 0 && d.getUTCHours() < dayBoundaryHour) {
    jstMs -= 86_400_000;
  }
  const adj = new Date(jstMs);
  const year = String(adj.getUTCFullYear()).padStart(4, "0");
  const month = String(adj.getUTCMonth() + 1).padStart(2, "0");
  const day = String(adj.getUTCDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

const RFC3339_RE =
  /^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?(Z|([+-])(\d{2}):(\d{2}))$/i;

function daysInMonth(year: number, month: number): number {
  if (month === 2) {
    const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
    return leap ? 29 : 28;
  }
  if (month === 4 || month === 6 || month === 9 || month === 11) {
    return 30;
  }
  return 31;
}

/** Parses an RFC 3339 timestamp string into Unix seconds, or returns `null` if invalid. */
export function parseRfc3339Unix(iso: string): number | null {
  const m = RFC3339_RE.exec(iso.trim());
  if (!m) return null;

  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const hour = Number(m[4]);
  const minute = Number(m[5]);
  const second = Number(m[6]);
  const frac = m[7] ?? "";
  const tz = m[8] ?? "Z";
  const tzSign = m[9];
  const tzHour = m[10] !== undefined ? Number(m[10]) : 0;
  const tzMin = m[11] !== undefined ? Number(m[11]) : 0;

  if (month < 1 || month > 12) return null;
  if (day < 1 || day > daysInMonth(year, month)) return null;
  if (hour > 23 || minute > 59 || second > 60) return null;
  if (tzHour > 23 || tzMin > 59) return null;

  const msPart = frac.length > 0 ? Number(frac.slice(0, 3).padEnd(3, "0")) : 0;
  const utcMs = Date.UTC(year, month - 1, day, hour, minute, Math.min(second, 59), msPart);
  let offsetMs = 0;
  if (tz.toUpperCase() !== "Z") {
    const sign = tzSign === "-" ? -1 : 1;
    offsetMs = sign * (tzHour * 60 + tzMin) * 60_000;
  }
  return Math.floor((utcMs - offsetMs) / 1000);
}

/**
 * Strips Windows extended-length path prefixes (`\\?\`, `\\?\UNC\`) and normalizes
 * Windows drive paths (`C:\...`) to forward slashes while keeping UNC paths intact.
 */
export function normalizeHostPath(path: string, platform?: string): string {
  let p = String(path);
  if (p.startsWith("\\\\?\\UNC\\")) {
    p = `\\\\${p.slice(8)}`;
  } else if (p.startsWith("\\\\?\\")) {
    p = p.slice(4);
  }
  const effectivePlatform =
    platform ?? (typeof marin !== "undefined" && marin !== null ? marin.app?.platform : undefined);
  if (effectivePlatform === "windows" && /^[A-Za-z]:\\/.test(p)) {
    p = p.replace(/\\/g, "/");
  }
  return p;
}

const BASE64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/** Encodes a `Uint8Array` to standard Base64 (`RFC 4648`). */
export function bytesToBase64(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i += 3) {
    const b0 = bytes[i] ?? 0;
    const has1 = i + 1 < bytes.length;
    const has2 = i + 2 < bytes.length;
    const b1 = has1 ? (bytes[i + 1] ?? 0) : 0;
    const b2 = has2 ? (bytes[i + 2] ?? 0) : 0;
    const triple = (b0 << 16) | (b1 << 8) | b2;

    out += BASE64_ALPHABET[(triple >> 18) & 0x3f];
    out += BASE64_ALPHABET[(triple >> 12) & 0x3f];
    out += has1 ? BASE64_ALPHABET[(triple >> 6) & 0x3f] : "=";
    out += has2 ? BASE64_ALPHABET[triple & 0x3f] : "=";
  }
  return out;
}

/** Decodes a Base64 or Base64URL string into a `Uint8Array`. */
export function base64ToBytes(b64: string): Uint8Array {
  const out: number[] = [];
  let buffer = 0;
  let bits = 0;
  let paddingCount = 0;

  for (let i = 0; i < b64.length; i++) {
    const code = b64.charCodeAt(i);
    if (code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d) {
      continue;
    }
    if (code === 0x3d) {
      paddingCount += 1;
      if (paddingCount > 2) {
        throw new Error("base64ToBytes: invalid Base64 padding");
      }
      continue;
    }
    if (paddingCount > 0) {
      throw new Error("base64ToBytes: unexpected character after '=' padding");
    }
    let val: number;
    if (code >= 0x41 && code <= 0x5a) {
      val = code - 0x41;
    } else if (code >= 0x61 && code <= 0x7a) {
      val = code - 0x61 + 26;
    } else if (code >= 0x30 && code <= 0x39) {
      val = code - 0x30 + 52;
    } else if (code === 0x2b || code === 0x2d) {
      val = 62;
    } else if (code === 0x2f || code === 0x5f) {
      val = 63;
    } else {
      throw new Error(`base64ToBytes: invalid Base64 character at index ${i}`);
    }
    buffer = (buffer << 6) | val;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out.push((buffer >> bits) & 0xff);
    }
  }

  if (bits === 6) {
    throw new Error("base64ToBytes: invalid Base64 length");
  }

  return Uint8Array.from(out);
}

export interface MultipartPart {
  name: string;
  value: string | Uint8Array;
  filename?: string;
  contentType?: string;
}

function escapeMultipartParam(value: string): string {
  return value
    .replace(/[\r\n]/g, " ")
    .replace(/\\/g, "\\\\")
    .replace(/"/g, '\\"');
}

/**
 * Encodes text and binary file parts as `multipart/form-data` for HTTP uploads
 * (e.g. Discord webhooks or Misskey drive uploads).
 */
export function buildMultipartFormData(
  parts: MultipartPart[],
  boundary = "----marinPluginBoundary7MA4YWxkTrZu0gW",
): { contentType: string; body: Uint8Array } {
  if (boundary.length === 0 || /[\r\n]/.test(boundary)) {
    throw new Error("buildMultipartFormData: boundary must be non-empty and single-line");
  }
  const encoder = new TextEncoder();
  const crlf = encoder.encode("\r\n");
  const chunks: Uint8Array[] = [];
  let totalBytes = 0;

  const push = (chunk: Uint8Array): void => {
    chunks.push(chunk);
    totalBytes += chunk.byteLength;
  };

  for (const part of parts) {
    let header = `--${boundary}\r\nContent-Disposition: form-data; name="${escapeMultipartParam(part.name)}"`;
    if (part.filename !== undefined) {
      header += `; filename="${escapeMultipartParam(part.filename)}"`;
    }
    const contentType =
      part.contentType ??
      (part.filename !== undefined
        ? typeof part.value === "string"
          ? "text/plain; charset=utf-8"
          : "application/octet-stream"
        : undefined);
    if (contentType !== undefined) {
      header += `\r\nContent-Type: ${contentType.replace(/[\r\n]/g, " ")}`;
    }
    header += "\r\n\r\n";

    push(encoder.encode(header));
    push(typeof part.value === "string" ? encoder.encode(part.value) : part.value);
    push(crlf);
  }

  push(encoder.encode(`--${boundary}--\r\n`));

  const body = new Uint8Array(totalBytes);
  let offset = 0;
  for (const chunk of chunks) {
    body.set(chunk, offset);
    offset += chunk.byteLength;
  }

  return {
    contentType: `multipart/form-data; boundary=${boundary}`,
    body,
  };
}

export const DiscordIpcOpcode = {
  HANDSHAKE: 0,
  FRAME: 1,
  CLOSE: 2,
  PING: 3,
  PONG: 4,
} as const;

export interface DecodedDiscordIpcFrame {
  opcode: number;
  payload: unknown;
  bytesConsumed: number;
}

/**
 * Encodes a Discord local IPC message frame: `[opcode: u32 LE][byteLength: u32 LE][UTF-8 JSON]`.
 */
export function encodeDiscordIpcFrame(opcode: number, payload: unknown): Uint8Array {
  const json = JSON.stringify(payload);
  if (json === undefined) {
    throw new TypeError("encodeDiscordIpcFrame: payload is not JSON-serializable");
  }
  const body = new TextEncoder().encode(json);
  const frame = new Uint8Array(8 + body.byteLength);
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  view.setUint32(0, opcode >>> 0, true);
  view.setUint32(4, body.byteLength, true);
  frame.set(body, 8);
  return frame;
}

/**
 * Decodes one Discord local IPC message frame from `bytes`.
 * Returns `null` when `bytes` does not yet contain a complete header or payload.
 */
export function decodeDiscordIpcFrame(bytes: Uint8Array): DecodedDiscordIpcFrame | null {
  if (bytes.byteLength < 8) {
    return null;
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const opcode = view.getUint32(0, true);
  const length = view.getUint32(4, true);
  const total = 8 + length;
  if (bytes.byteLength < total) {
    return null;
  }
  const jsonText = new TextDecoder().decode(bytes.subarray(8, total));
  const payload: unknown = length === 0 ? null : JSON.parse(jsonText);
  return {
    opcode,
    payload,
    bytesConsumed: total,
  };
}
