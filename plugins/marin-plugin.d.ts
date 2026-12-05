// Type definitions for marin JavaScript and TypeScript plugins.
// In a .js plugin, reference this file:
//   /// <reference path="./marin-plugin.d.ts" />
// In a .ts plugin, import the types (marin removes type-only imports when it loads the file):
//   import type { Frame, ProgramInfo } from "./marin-plugin";

export type PixelFormat = "yuv420p" | "rgb8";

export interface Plane {
  data: Uint8Array;
  /** Bytes from the start of one row to the start of the next. */
  stride: number;
}

export interface Frame {
  width: number;
  height: number;
  format: PixelFormat;
  /** yuv420p has 3 planes (Y, U, V); rgb8 has 1 packed plane. */
  planes: Plane[];
}

export interface ProgramInfo {
  name: string | null;
  service: string | null;
  /** RFC 3339 timestamp in JST (from the stream's TOT). */
  broadcastTime: string | null;
}

export interface Enrichment {
  work?: string | null;
  episode?: string | null;
  tags?: string[];
}

export interface CaptureMeta {
  work: string | null;
  episode: string | null;
  tags: string[];
  program: string | null;
  service: string | null;
  source: string;
  pts90k: number;
  broadcastTime: string | null;
  capturedAt: string;
  width: number;
  height: number;
}

export interface Capture {
  path: string;
  mime: "image/png" | "image/jpeg" | string;
  data: Uint8Array;
  meta: CaptureMeta;
}

export type Corner = "top-left" | "top-right" | "bottom-left" | "bottom-right";

export interface OverlayItem {
  corner: Corner;
  text: string;
  subtext?: string | null;
  /** 0xRRGGBBAA color integer, e.g. 0x3DB2FFFF. */
  accentRgba?: number | null;
}

export interface PanelRow {
  label: string;
  value: string;
}

export interface PanelView {
  title: string;
  rows?: PanelRow[];
  body?: string | null;
}

export type LogLevel = "debug" | "info" | "warn" | "error";
export type HttpMethod = "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE";

export interface HttpRequest {
  method?: HttpMethod;
  url: string;
  headers?: Record<string, string> | Array<[string, string]>;
  body?: Uint8Array | string | null;
}

export interface HttpResponse {
  status: number;
  headers: Record<string, string>;
  body: Uint8Array;
  text(): string;
  json(): unknown;
}

export interface MarinHostApi {
  log(level: LogLevel, message: string): void;
  storage: {
    get(key: string): Uint8Array | null;
    getText(key: string): string | null;
    set(key: string, value: Uint8Array | string): void;
  };
  http: {
    request(req: HttpRequest): HttpResponse;
  };
}

declare global {
  /** Available to sink, enricher, overlay, and panel plugins (not processor plugins). */
  const marin: MarinHostApi;
}

// Optional lifecycle export (called once per instance with the user's settings object).
export declare function configure(settings: Record<string, unknown>): void;

// Processor world exports:
export declare function accepts(id: string): PixelFormat[];
export declare function process(id: string, frame: Frame): Frame | void;

// Enricher world export:
export declare function enrich(id: string, program: ProgramInfo): Enrichment | null | void;

// Sink world export:
export declare function send(id: string, capture: Capture): void;

// Overlay world export:
export declare function render(id: string, program: ProgramInfo, elapsedMs: number): OverlayItem[];

// Panel world export:
// export declare function render(id: string, program: ProgramInfo): PanelView;
