import type {
  Capture,
  ChapterInfo,
  Enrichment,
  Frame,
  HookEventKind,
  MarinHostApi,
  MarinPluginInfo,
  MaybePromise,
  MediaInfo,
  OverlayItem,
  PanelView,
  PixelFormat,
  PlayerContext,
  PluginContext,
  PluginEvent,
  ProcessorContext,
  ProgramInfo,
} from "./types.ts";

/** What every registration takes: an id unique within its kind, and the name shown in marin. */
export interface RegistrationSpec {
  /** 1-64 of `a-z 0-9 . _ -`. */
  id: string;
  /** Shown in menus, settings and shortcuts. */
  name: string;
  description?: string;
}

export interface CommandSpec extends RegistrationSpec {
  /** Default shortcuts such as `"mod+shift+c"`; the user can change them. */
  hotkeys?: string[];
  callback(ctx: PlayerContext): MaybePromise<void>;
}

export interface PanelSpec extends RegistrationSpec {
  render(ctx: PlayerContext): MaybePromise<PanelView>;
  onAction?(actionId: string, payload: unknown, ctx: PlayerContext): MaybePromise<void>;
}

export interface OverlaySpec extends RegistrationSpec {
  // biome-ignore lint/suspicious/noConfusingVoidType: overlays with nothing to draw may return nothing
  render(ctx: PlayerContext): MaybePromise<OverlayItem[] | null | undefined | void>;
}

export interface ProcessorSpec extends RegistrationSpec {
  /** The frames it edits: `yuv420p` runs before RGB conversion, `rgb8` after. */
  format: PixelFormat;
  /** Synchronous, without side effects. Edit `frame` in place or return one of the same shape. */
  // biome-ignore lint/suspicious/noConfusingVoidType: processors editing in place omit a return statement
  process(frame: Frame, ctx: ProcessorContext): Frame | null | undefined | void;
}

export interface EnricherSpec extends RegistrationSpec {
  enrich(
    program: ProgramInfo,
    ctx: PluginContext,
    // biome-ignore lint/suspicious/noConfusingVoidType: enrichers with no result may return nothing
  ): MaybePromise<Enrichment | null | undefined | void>;
}

export interface SinkSpec extends RegistrationSpec {
  send(capture: Capture, ctx: PluginContext): MaybePromise<void>;
}

export interface ChapterProviderSpec extends RegistrationSpec {
  provide(
    media: MediaInfo,
    ctx: PluginContext,
    // biome-ignore lint/suspicious/noConfusingVoidType: chapter providers with no chapters may return nothing
  ): MaybePromise<ChapterInfo[] | null | undefined | void>;
}

/** Returned by every `add*`. */
export interface Registration {
  readonly id: string;
  /** Removes it from marin now (also done when the plugin unloads). */
  unregister(): void;
}

/** Returned by `registerEvent`. */
export interface EventRef {
  off(): void;
}

/** The event of one kind, such as `PluginEventOf<"caption">`. */
export type PluginEventOf<K extends HookEventKind> = Extract<PluginEvent, { type: K }>;

/**
 * The base class every plugin's default export extends. marin constructs it, sets `settings`
 * and awaits `onload()`, where the plugin registers what it offers. Everything registered,
 * every interval and event callback is cleaned up after `onunload()`.
 */
export interface Plugin<TSettings extends object = Record<string, unknown>> {
  /** marin's host API (the same object as the global `marin`). */
  readonly app: MarinHostApi;
  /** The plugin's id, name and version. */
  readonly manifest: Readonly<MarinPluginInfo>;
  /** The saved settings, validated against the manifest's `settingsSchema`. */
  settings: TSettings;
  onload(): MaybePromise<void>;
  onunload(): MaybePromise<void>;
  /** Called after the user saves new settings; `settings` already holds them. */
  onSettingsChange?(settings: TSettings): MaybePromise<void>;
  /** Runs `cleanup` when the plugin unloads. */
  register(cleanup: () => void): void;
  /** Clears the interval when the plugin unloads; returns `id`. */
  registerInterval<T>(id: T): T;
  /** Calls `callback` for each player event of `type` until the plugin unloads. */
  registerEvent<K extends HookEventKind>(
    type: K,
    callback: (event: PluginEventOf<K>, ctx: PlayerContext) => MaybePromise<void>,
  ): EventRef;
  addCommand(spec: CommandSpec): Registration;
  addPanel(spec: PanelSpec): Registration;
  addOverlay(spec: OverlaySpec): Registration;
  addProcessor(spec: ProcessorSpec): Registration;
  addEnricher(spec: EnricherSpec): Registration;
  addSink(spec: SinkSpec): Registration;
  addChapterProvider(spec: ChapterProviderSpec): Registration;
  /** What `saveData` saved last (the plugin's data.json), or null. */
  loadData<T = unknown>(): Promise<T | null>;
  /** Saves anything JSON can hold to the plugin's data.json (4 MiB at most). */
  saveData(data: unknown): Promise<void>;
}

export interface PluginConstructor {
  new <TSettings extends object = Record<string, unknown>>(
    app: MarinHostApi,
    manifest: MarinPluginInfo,
  ): Plugin<TSettings>;
  readonly prototype: Plugin;
}

class Unavailable {
  constructor() {
    throw new Error('Plugin is provided by the marin app; import it from "marin" in a plugin');
  }
}

/** The base class, provided by the marin app at run time. */
export const Plugin: PluginConstructor = ((globalThis as { __marin_Plugin?: unknown })
  .__marin_Plugin ?? Unavailable) as PluginConstructor;
