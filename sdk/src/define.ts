import type {
  ChapterHandler,
  CommandHandler,
  EnricherHandler,
  HookHandler,
  OverlayHandler,
  PanelHandler,
  PluginDefinition,
  ProcessorHandler,
  SinkHandler,
} from "./types.ts";

/** Returns a typed plugin definition object with zero runtime overhead. */
export function definePlugin<TSettings = Record<string, unknown>>(
  plugin: PluginDefinition<TSettings>,
): PluginDefinition<TSettings> {
  return plugin;
}

/** Returns a typed processor extension handler. */
export function defineProcessor(handler: ProcessorHandler): ProcessorHandler {
  return handler;
}

/** Returns a typed enricher extension handler. */
export function defineEnricher(handler: EnricherHandler): EnricherHandler {
  return handler;
}

/** Returns a typed sink extension handler. */
export function defineSink(handler: SinkHandler): SinkHandler {
  return handler;
}

/** Returns a typed overlay extension handler. */
export function defineOverlay(handler: OverlayHandler): OverlayHandler {
  return handler;
}

/** Returns a typed panel extension handler. */
export function definePanel(handler: PanelHandler): PanelHandler {
  return handler;
}

/** Returns a typed command extension handler. */
export function defineCommand(handler: CommandHandler): CommandHandler {
  return handler;
}

/** Returns a typed hook extension handler. */
export function defineHook(handler: HookHandler): HookHandler {
  return handler;
}

/** Returns a typed chapter provider extension handler. */
export function defineChapterProvider(handler: ChapterHandler): ChapterHandler {
  return handler;
}
