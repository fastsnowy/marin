// Standalone type definitions for marin JavaScript and TypeScript plugins (apiVersion 1).
//
// Usage in a TypeScript (.ts) plugin (marin strips type-only imports on load):
//   import type { PluginDefinition } from "./marin-plugin";
//   export default {
//     overlays: { badge: { render: (ctx) => [] } },
//   } satisfies PluginDefinition;
//
// Usage in a JavaScript (.js) plugin:
//   /// <reference path="./marin-plugin.d.ts" />
//   /** @type {import("./marin-plugin").PluginDefinition} */
//   export default {
//     overlays: { badge: { render: (ctx) => [] } },
//   };

export type MaybePromise<T> = T | Promise<T>;

export type World =
  | "processor"
  | "enricher"
  | "sink"
  | "overlay"
  | "panel"
  | "command"
  | "hook"
  | "chapter";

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
  /** `yuv420p` has 3 planes (Y, U, V); `rgb8` has 1 packed plane. */
  planes: Plane[];
}

export interface ProgramInfo {
  /** EPG program title. */
  name: string | null;
  service: string | null;
  /** RFC 3339 timestamp in JST from the stream TOT. */
  broadcastTime: string | null;
  /** EPG program description. */
  description: string | null;
  /** EPG extended descriptor items, keyed by section heading. */
  extended: Record<string, string>;
  /** Genre names, most specific last. */
  genres: string[];
  /** RFC 3339 start timestamp of the program. */
  startAt: string | null;
  durationMs: number | null;
  serviceId: number | null;
  networkId: number | null;
  eventId: number | null;
  /** `"GR"`, `"BS"`, `"CS"`, or `"SKY"`. */
  channelType: string | null;
}

export interface Enrichment {
  work?: string | null;
  episode?: string | null;
  /** Episode subtitle. */
  subtitle?: string | null;
  tags?: string[];
  /** Free-form string metadata keyed by plugin-chosen names. */
  extra?: Record<string, string>;
}

export interface CaptureMeta {
  work: string | null;
  episode: string | null;
  subtitle: string | null;
  tags: string[];
  extra: Record<string, string>;
  program: string | null;
  service: string | null;
  /** Local file path or Mirakurun stream URL. Blanked without `permissions.program`. */
  source: string;
  pts90k: number;
  /** RFC 3339 timestamp in JST from the stream TOT. */
  broadcastTime: string | null;
  /** RFC 3339 timestamp in JST when the capture was saved. */
  capturedAt: string;
  width: number;
  height: number;
}

export interface Capture {
  /** Absolute path of the saved image file on disk. */
  path: string;
  mime: "image/png" | "image/jpeg" | (string & {});
  /** Encoded image file bytes. */
  data: Uint8Array;
  meta: CaptureMeta;
}

export interface ServiceInfo {
  /** Mirakurun service item ID (`networkId * 100000 + serviceId`). */
  id: number;
  serviceId: number;
  networkId: number;
  name: string;
  channelType: string | null;
  remoteControlKeyId: number | null;
}

export interface GuideEntry {
  /** `ServiceInfo.id` of the service airing this program. */
  serviceItemId: number;
  /** Start time in Unix milliseconds. */
  startMs: number;
  durationMs: number;
  program: ProgramInfo;
}

export interface NowNext {
  service: ServiceInfo;
  now: GuideEntry | null;
  next: GuideEntry | null;
}

export type PlaybackMode = "idle" | "live" | "file" | "recorded";

export interface PlaybackState {
  mode: PlaybackMode;
  paused: boolean;
  /** Playback position from the start of the source in milliseconds. */
  positionMs: number | null;
  durationMs: number | null;
  /** `ServiceInfo.id` when watching a live service. */
  serviceItemId: number | null;
  recording: boolean;
  /**
   * What is playing: a local file path or a Mirakurun stream URL, the same string as
   * `MediaInfo.source` and `CaptureMeta.source`. `null` while idle; blanked to `null` without
   * `permissions.program`.
   */
  source: string | null;
}

export type ChapterKind = "main" | "commercial" | "marker";

export interface ChapterInfo {
  startMs: number;
  endMs?: number | null;
  kind: ChapterKind;
  title?: string | null;
}

export interface MarinAppInfo {
  readonly version: string;
  readonly platform: "macos" | "windows" | "linux" | (string & {});
  readonly pid: number;
}

export interface MarinPluginInfo {
  readonly id: string;
  readonly name: string;
  readonly version: string;
}

export interface PluginContext {
  extensionId: string;
  plugin: Readonly<MarinPluginInfo>;
  app: Readonly<MarinAppInfo>;
}

export interface ProcessorContext extends PluginContext {
  /** Current program when `permissions.program = true`, otherwise `null`. */
  program: ProgramInfo | null;
}

export interface PlayerContext extends PluginContext {
  /** Blanked to `null` without `permissions.program`. */
  program: ProgramInfo | null;
  /** Blanked to `null` without `permissions.program`. */
  nextProgram: ProgramInfo | null;
  /** Blanked to `null` without `permissions.program`. */
  enrichment: Enrichment | null;
  playback: PlaybackState;
  /** Blanked to `null` without `permissions.program`. */
  captionText: string | null;
  chapters: ChapterInfo[];
}

export interface MediaInfo {
  /** Local file path or stream URL. */
  source: string;
  title: string | null;
  durationMs: number | null;
  /** Blanked to `null` without `permissions.program`. */
  program: ProgramInfo | null;
}

export type Corner = "top-left" | "top-right" | "bottom-left" | "bottom-right";

export interface OverlayItem {
  corner: Corner;
  text: string;
  subtext?: string | null;
  /** RGBA color integer (`0xRRGGBBAA`), e.g. `0x3db2ffff`. */
  accentRgba?: number | null;
}

export interface PanelRow {
  label: string;
  value: string;
}

export interface PanelProgress {
  /** Progress ratio from `0.0` to `1.0`. */
  value: number;
  label?: string | null;
}

export interface PanelBadge {
  text: string;
  /** RGBA color integer (`0xRRGGBBAA`). */
  accentRgba?: number | null;
}

export interface PanelAction {
  id: string;
  label: string;
  primary?: boolean;
  payload?: unknown;
}

export interface PanelInput {
  id: string;
  label?: string | null;
  placeholder?: string | null;
  initialValue?: string | null;
  submitLabel?: string | null;
  /** Action ID passed to `onAction(actionId, { id, value }, ctx)` on submit. */
  actionId: string;
}

export interface PanelInputPayload {
  id: string;
  value: string;
}

export interface PanelItemAction {
  id: string;
  payload?: unknown;
}

export interface PanelItem {
  title: string;
  subtitle?: string | null;
  badge?: string | null;
  /** Runs when the row is clicked. */
  action?: PanelItemAction | null;
  /** A small button at the right end of the row; clicking it does not run `action`. */
  secondaryAction?: PanelAction | null;
}

export interface PanelLink {
  label: string;
  /** `http://` or `https://` URL opened in the default browser. */
  url: string;
}

export interface PanelView {
  title: string;
  badges?: PanelBadge[];
  progress?: PanelProgress | null;
  rows?: PanelRow[];
  inputs?: PanelInput[];
  items?: PanelItem[];
  body?: string | null;
  actions?: PanelAction[];
  links?: PanelLink[];
}

export type HookEventKind =
  | "program-changed"
  | "enrichment-changed"
  | "playback-changed"
  | "recording-started"
  | "recording-finished"
  | "capture-saved"
  | "caption"
  | "chapter-changed"
  | "tick";

export type PluginEvent =
  | { type: "program-changed"; program: ProgramInfo | null }
  | { type: "enrichment-changed"; enrichment: Enrichment }
  | { type: "playback-changed"; playback: PlaybackState }
  | { type: "recording-started"; path: string }
  | { type: "recording-finished"; path: string; durationMs: number | null }
  | { type: "capture-saved"; path: string; meta: CaptureMeta }
  | {
      type: "caption";
      /** Blanked to `""` without `permissions.program`. */
      text: string;
      /** PTS (90 kHz) of the audio being heard while the caption showed, when known. */
      pts90k: number | null;
    }
  | { type: "chapter-changed"; chapter: ChapterInfo | null }
  | { type: "tick"; nowMs: number };

export type LogLevel = "debug" | "info" | "warn" | "error";
export type NotifyLevel = "info" | "warn" | "error";
export type HttpMethod = "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE";

export type BinaryInput = string | Uint8Array | ArrayBuffer | ArrayBufferView;
export type HeadersInit = Record<string, string> | ReadonlyArray<readonly [string, string]>;
export type HttpQueryValue = string | number | boolean | null | undefined;
export type HttpQuery = Record<string, HttpQueryValue | ReadonlyArray<string | number | boolean>>;

export interface HttpRequestOptions {
  query?: HttpQuery | null;
  headers?: HeadersInit | null;
  body?: BinaryInput | null;
  json?: unknown;
  timeoutMs?: number | null;
}

export interface HttpRequest extends HttpRequestOptions {
  method?: HttpMethod;
  url: string;
}

export interface HttpResponse {
  status: number;
  /** `true` when `status` is in `200..299`. */
  ok: boolean;
  /** Lowercased header names; duplicate headers are joined with `", "`. */
  headers: Record<string, string>;
  rawHeaders: Array<[string, string]>;
  body: Uint8Array;
  text(): string;
  json<T = unknown>(): T;
}

export interface WsConnectOptions {
  headers?: HeadersInit | null;
  timeoutMs?: number | null;
}

export type WsMessage =
  | { type: "text"; data: string }
  | { type: "binary"; data: Uint8Array }
  | { type: "close"; code: number | null; reason: string };

export interface IpcConnectOptions {
  timeoutMs?: number | null;
}

export interface GuideQueryOptions {
  /** Maximum entries returned (default `50`, capped at `1000`). */
  limit?: number | null;
}

export interface SaveFileRequest {
  /** Plain file name (1-255 characters, no path separators). */
  suggestedName: string;
  content: BinaryInput;
  mime?: string | null;
}

export interface MarinStorageApi {
  /** Requires `permissions.storage = true`. Returns `null` when missing. */
  get(key: string): Uint8Array | null;
  /** Requires `permissions.storage = true`. Decodes stored bytes as UTF-8. */
  getText(key: string): string | null;
  /** Requires `permissions.storage = true`. Parses stored UTF-8 text as JSON. */
  getJson<T = unknown>(key: string): T | null;
  /** Requires `permissions.storage = true`. Keys: 1-128 of `[A-Za-z0-9._-]`, max 1 MiB. */
  set(key: string, value: BinaryInput): void;
  /** Requires `permissions.storage = true`. Serializes `value` as JSON (max 1 MiB). */
  setJson(key: string, value: unknown): void;
  /** Requires `permissions.storage = true`. Returns `true` if the key existed. */
  delete(key: string): boolean;
  /** Requires `permissions.storage = true`. Returns sorted keys matching `prefix`. */
  list(prefix?: string | null): string[];
  /** Requires `permissions.storage = true`. Removes all keys and returns count removed. */
  clear(): number;
}

export interface MarinHttpApi {
  /** Requires matching host in `permissions.hosts`. Synchronous; max 16 MiB response. */
  request(req: HttpRequest): HttpResponse;
  get(url: string, opts?: HttpRequestOptions): HttpResponse;
  head(url: string, opts?: HttpRequestOptions): HttpResponse;
  post(url: string, opts?: HttpRequestOptions): HttpResponse;
  put(url: string, opts?: HttpRequestOptions): HttpResponse;
  patch(url: string, opts?: HttpRequestOptions): HttpResponse;
  delete(url: string, opts?: HttpRequestOptions): HttpResponse;
}

export interface MarinWsApi {
  /** Requires matching host in `permissions.hosts`. Max 8 open connections per instance. */
  connect(url: string, opts?: WsConnectOptions): number;
  /** Sends a text frame for `string` input, or a binary frame for byte views. */
  send(handle: number, data: BinaryInput): void;
  /** Waits up to `timeoutMs` (default `0`) and returns the next message, or `null` on timeout. */
  recv(handle: number, timeoutMs?: number | null): WsMessage | null;
  close(handle: number): boolean;
  isOpen(handle: number): boolean;
}

export interface MarinIpcApi {
  /** Requires matching target in `permissions.ipc` (e.g. `"discord-ipc"`). Max 8 open connections. */
  connect(target: string, opts?: IpcConnectOptions): number;
  /** Writes all bytes and returns the byte count written. */
  write(handle: number, data: BinaryInput): number;
  /** Reads up to `maxBytes` (default `65536`, max `1 MiB`) within `timeoutMs` (default `0`). */
  read(handle: number, maxBytes?: number | null, timeoutMs?: number | null): Uint8Array | null;
  close(handle: number): boolean;
  isOpen(handle: number): boolean;
}

export interface MarinGuideApi {
  /** Requires `permissions.program = true`. */
  services(): ServiceInfo[];
  /** Requires `permissions.program = true`. */
  nowNext(): NowNext[];
  /** Requires `permissions.program = true`. */
  programs(serviceId: number, opts?: GuideQueryOptions): GuideEntry[];
  /** Requires `permissions.program = true`. */
  search(query: string, opts?: GuideQueryOptions): GuideEntry[];
}

export interface MarinUiApi {
  /** Requires `permissions.notify = true`. Truncated at 1024 bytes. */
  notify(message: string, level?: NotifyLevel): void;
  /** Requires `permissions.export = true`. Max 16 MiB content. */
  saveFile(opts: SaveFileRequest): void;
}

export interface MarinClipboardApi {
  /** Requires `permissions.clipboard = true`. Max 1 MiB text. */
  writeText(value: string): void;
}

export interface MarinPlayerApi {
  /** Requires `permissions.control = true`. */
  pause(): void;
  resume(): void;
  togglePause(): void;
  seekMs(value: number): void;
  seekRelativeMs(delta: number): void;
  nextChapter(): void;
  prevChapter(): void;
  nextChannel(): void;
  prevChannel(): void;
  tune(serviceId: number): void;
  capture(): void;
  toggleRecording(): void;
  refreshChapters(): void;
  refreshEnrichment(): void;
  /** Requires `permissions.control = true`. Only `http://` and `https://` URLs are accepted. */
  openUrl(url: string): void;
}

/** Pure hashing, available in every world (processors included) without permissions. */
export interface MarinCryptoApi {
  /** SHA-256 of `input` (strings are hashed as UTF-8) as 32 raw bytes. */
  sha256(input: string | Uint8Array): Uint8Array;
  /** SHA-256 of `input` as 64 lowercase hex digits. */
  sha256Hex(input: string | Uint8Array): string;
  /** SHA-256 of `input` as padded standard base64. */
  sha256Base64(input: string | Uint8Array): string;
}

export interface MarinHostApi {
  readonly apiVersion: 1;
  readonly app: Readonly<MarinAppInfo>;
  readonly plugin: Readonly<MarinPluginInfo>;
  log(level: LogLevel, ...args: unknown[]): void;
  readonly crypto: MarinCryptoApi;
  readonly storage: MarinStorageApi;
  readonly http: MarinHttpApi;
  readonly ws: MarinWsApi;
  readonly ipc: MarinIpcApi;
  readonly guide: MarinGuideApi;
  readonly ui: MarinUiApi;
  readonly clipboard: MarinClipboardApi;
  readonly player: MarinPlayerApi;
}

export interface ProcessorHandler {
  accepts(ctx: PluginContext): MaybePromise<PixelFormat[]>;
  process(frame: Frame, ctx: ProcessorContext): MaybePromise<Frame | null | undefined | void>;
}

export interface EnricherHandler {
  enrich(
    program: ProgramInfo,
    ctx: PluginContext,
  ): MaybePromise<Enrichment | null | undefined | void>;
}

export interface SinkHandler {
  send(capture: Capture, ctx: PluginContext): MaybePromise<void>;
}

export interface OverlayHandler {
  render(ctx: PlayerContext): MaybePromise<OverlayItem[] | null | undefined | void>;
}

export interface PanelHandler {
  render(ctx: PlayerContext): MaybePromise<PanelView>;
  onAction?(actionId: string, payload: unknown, ctx: PlayerContext): MaybePromise<void>;
}

export interface CommandHandler {
  run(ctx: PlayerContext): MaybePromise<void>;
}

export interface HookHandler {
  onEvent(event: PluginEvent, ctx: PlayerContext): MaybePromise<void>;
}

export interface ChapterHandler {
  provide(
    media: MediaInfo,
    ctx: PluginContext,
  ): MaybePromise<ChapterInfo[] | null | undefined | void>;
}

export interface PluginDefinition<TSettings = Record<string, unknown>> {
  configure?(settings: TSettings): MaybePromise<void>;
  dispose?(): MaybePromise<void>;
  processors?: Record<string, ProcessorHandler>;
  enrichers?: Record<string, EnricherHandler>;
  sinks?: Record<string, SinkHandler>;
  overlays?: Record<string, OverlayHandler>;
  panels?: Record<string, PanelHandler>;
  commands?: Record<string, CommandHandler>;
  hooks?: Record<string, HookHandler>;
  chapters?: Record<string, ChapterHandler>;
}

export type SettingsPropertyType =
  | "string"
  | "number"
  | "integer"
  | "boolean"
  | "array"
  | "object"
  | "null";

export type SettingsFormat = "file-base64" | "password" | "textarea" | (string & {});

export interface SettingsProperty {
  type?: SettingsPropertyType | ReadonlyArray<SettingsPropertyType>;
  title?: string;
  description?: string;
  default?: unknown;
  format?: SettingsFormat;
  enum?: ReadonlyArray<unknown>;
  enumNames?: ReadonlyArray<string>;
  minimum?: number;
  maximum?: number;
  minLength?: number;
  maxLength?: number;
  items?: SettingsProperty;
  properties?: Record<string, SettingsProperty>;
  required?: ReadonlyArray<string>;
  additionalProperties?: boolean;
}

export interface SettingsSchema {
  $schema?: string;
  type: "object";
  title?: string;
  description?: string;
  additionalProperties?: boolean;
  required?: ReadonlyArray<string>;
  properties?: Record<string, SettingsProperty>;
}

/** The `TextEncoder` constructor marin provides: UTF-8 only. */
interface MarinTextEncoderConstructor {
  readonly prototype: TextEncoder;
  new (): TextEncoder;
}

/** The `TextDecoder` constructor marin provides: UTF-8 only; invalid bytes become U+FFFD. */
interface MarinTextDecoderConstructor {
  readonly prototype: TextDecoder;
  new (): TextDecoder;
}

interface MarinURLConstructor {
  readonly prototype: URL;
  /** Throws a `TypeError` for an invalid URL. */
  new (url: string | URL, base?: string | URL): URL;
  canParse(url: string | URL, base?: string | URL): boolean;
  parse(url: string | URL, base?: string | URL): URL | null;
}

interface MarinURLSearchParamsConstructor {
  readonly prototype: URLSearchParams;
  new (
    init?: string | URLSearchParams | Record<string, string> | Iterable<readonly [string, string]>,
  ): URLSearchParams;
}

// The globals below are declared so a plugin type-checks with `--lib es2022` alone. Projects
// that also load DOM or Node types get those libraries' own declarations instead: a global
// declared twice must have one type, so each constructor picks the library's type when present.
type NodeUtilModule =
  // biome-ignore lint/suspicious/noTsIgnore: @ts-expect-error would fail where @types/node is present
  // @ts-ignore: resolves only with @types/node, the only setup that reads this alias
  typeof import("node:util");
type NodeUrlModule =
  // biome-ignore lint/suspicious/noTsIgnore: @ts-expect-error would fail where @types/node is present
  // @ts-ignore: resolves only with @types/node, the only setup that reads this alias
  typeof import("node:url");
type NodeOrMarin<Node, Marin> = typeof globalThis extends { process: unknown } ? Node : Marin;

declare global {
  /** Host API exposed to marin plugins. Side-effect methods are unavailable while a processor runs. */
  const marin: MarinHostApi;

  /** Lines go to the plugin's log in marin: `debug` at debug, `log` and `info` at info. */
  interface Console {
    debug(...data: unknown[]): void;
    log(...data: unknown[]): void;
    info(...data: unknown[]): void;
    warn(...data: unknown[]): void;
    error(...data: unknown[]): void;
  }
  var console: Console;

  interface TextEncoder {
    readonly encoding: string;
    encode(input?: string): Uint8Array;
  }
  var TextEncoder: typeof globalThis extends { onmessage: unknown; TextEncoder: infer T }
    ? T
    : NodeOrMarin<NodeUtilModule["TextEncoder"], MarinTextEncoderConstructor>;

  interface TextDecoder {
    readonly encoding: string;
    decode(input?: ArrayBuffer | ArrayBufferView | null): string;
  }
  var TextDecoder: typeof globalThis extends { onmessage: unknown; TextDecoder: infer T }
    ? T
    : NodeOrMarin<NodeUtilModule["TextDecoder"], MarinTextDecoderConstructor>;

  /** Decodes base64 to a binary string; throws on invalid input. */
  function atob(data: string): string;
  /** Encodes a binary string (code points up to U+00FF) as base64. */
  function btoa(data: string): string;

  interface URL {
    href: string;
    readonly origin: string;
    protocol: string;
    username: string;
    password: string;
    host: string;
    hostname: string;
    port: string;
    pathname: string;
    search: string;
    hash: string;
    readonly searchParams: URLSearchParams;
    toString(): string;
    toJSON(): string;
  }
  var URL: typeof globalThis extends { onmessage: unknown; URL: infer T }
    ? T
    : NodeOrMarin<NodeUrlModule["URL"], MarinURLConstructor>;

  interface URLSearchParams {
    readonly size: number;
    append(name: string, value: string): void;
    delete(name: string, value?: string): void;
    get(name: string): string | null;
    getAll(name: string): string[];
    has(name: string, value?: string): boolean;
    set(name: string, value: string): void;
    sort(): void;
    forEach(
      callback: (value: string, key: string, parent: URLSearchParams) => void,
      thisArg?: unknown,
    ): void;
    keys(): IterableIterator<string>;
    values(): IterableIterator<string>;
    entries(): IterableIterator<[string, string]>;
    [Symbol.iterator](): IterableIterator<[string, string]>;
    toString(): string;
  }
  var URLSearchParams: typeof globalThis extends { onmessage: unknown; URLSearchParams: infer T }
    ? T
    : NodeOrMarin<NodeUrlModule["URLSearchParams"], MarinURLSearchParamsConstructor>;

  /**
   * Deep-copies plain data, arrays, `Date`, `RegExp`, `Map`, `Set`, `ArrayBuffer`, typed arrays
   * and errors, keeping cycles. Functions and symbols throw a `DataCloneError`.
   */
  function structuredClone<T>(value: T): T;
}
