// A folder plugin (manifest.json beside this file) combining an overlay, a panel, a command and
// player event callbacks. Check it with `marin-plugin validate sdk/examples/program-toolkit`.

import {
  type Corner,
  type GuideEntry,
  type OverlayItem,
  type PanelAction,
  type PanelBadge,
  type PanelInputPayload,
  type PanelItem,
  type PanelLink,
  type PanelProgress,
  type PanelRow,
  type PanelView,
  type PlayerContext,
  Plugin,
  type PluginEvent,
} from "marin";

interface ToolkitSettings {
  overlay_corner: Corner;
  max_recent_captures: number;
  notify_on_program_change: boolean;
}

interface RecentCaptureEntry {
  path: string;
  capturedAt: string;
  title: string;
  service: string | null;
}

const CAPTURES_STORAGE_KEY = "recent-captures";
const NOTE_PREFIX = "note-";
const VALID_CORNERS: ReadonlySet<string> = new Set([
  "top-left",
  "top-right",
  "bottom-left",
  "bottom-right",
]);

let settings: ToolkitSettings = {
  overlay_corner: "top-right",
  max_recent_captures: 10,
  notify_on_program_change: false,
};

let lastSearchQuery = "";
let lastSearchHits: GuideEntry[] = [];

function isCorner(value: unknown): value is Corner {
  return typeof value === "string" && VALID_CORNERS.has(value);
}

function configure(raw: Partial<ToolkitSettings>): void {
  const corner = isCorner(raw.overlay_corner) ? raw.overlay_corner : "top-right";
  const maxRecent =
    typeof raw.max_recent_captures === "number" && Number.isFinite(raw.max_recent_captures)
      ? Math.max(1, Math.min(50, Math.trunc(raw.max_recent_captures)))
      : 10;
  const notifyOnChange =
    typeof raw.notify_on_program_change === "boolean" ? raw.notify_on_program_change : false;

  settings = {
    overlay_corner: corner,
    max_recent_captures: maxRecent,
    notify_on_program_change: notifyOnChange,
  };
}

function formatDurationMs(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  const mm = String(minutes).padStart(2, "0");
  const ss = String(seconds).padStart(2, "0");
  return hours > 0 ? `${hours}:${mm}:${ss}` : `${mm}:${ss}`;
}

function activeTitle(ctx: PlayerContext): string {
  return ctx.enrichment?.work ?? ctx.program?.name ?? `Playback (${ctx.playback.mode})`;
}

function noteStorageKey(title: string): string {
  let hash = 2166136261;
  for (let i = 0; i < title.length; i++) {
    hash ^= title.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return `${NOTE_PREFIX}${(hash >>> 0).toString(16)}`;
}

function computeProgress(ctx: PlayerContext): PanelProgress | null {
  const { positionMs, durationMs } = ctx.playback;
  if (positionMs !== null && durationMs !== null && durationMs > 0) {
    const ratio = Math.max(0, Math.min(1, positionMs / durationMs));
    return {
      value: ratio,
      label: `${formatDurationMs(positionMs)} / ${formatDurationMs(durationMs)}`,
    };
  }
  if (ctx.program?.startAt && ctx.program.durationMs && ctx.program.durationMs > 0) {
    const startMs = Date.parse(ctx.program.startAt);
    if (!Number.isNaN(startMs)) {
      const elapsed = Date.now() - startMs;
      const ratio = Math.max(0, Math.min(1, elapsed / ctx.program.durationMs));
      return {
        value: ratio,
        label: `${Math.round(ratio * 100)}%`,
      };
    }
  }
  return null;
}

function loadRecentCaptures(): RecentCaptureEntry[] {
  const stored = marin.storage.getJson<RecentCaptureEntry[]>(CAPTURES_STORAGE_KEY);
  return Array.isArray(stored) ? stored : [];
}

function buildSummary(ctx: PlayerContext): string {
  const parts: string[] = [activeTitle(ctx)];
  if (ctx.enrichment?.episode) {
    parts.push(`#${ctx.enrichment.episode}`);
  }
  if (ctx.program?.service) {
    parts.push(`[${ctx.program.service}]`);
  }
  if (ctx.playback.positionMs !== null) {
    parts.push(`@ ${formatDurationMs(ctx.playback.positionMs)}`);
  }
  return parts.join(" ");
}

function renderOverlay(ctx: PlayerContext): OverlayItem[] {
  if (ctx.playback.mode === "idle") {
    return [];
  }
  const subParts: string[] = [];
  if (ctx.program?.service) subParts.push(ctx.program.service);
  if (ctx.playback.positionMs !== null) subParts.push(formatDurationMs(ctx.playback.positionMs));
  if (ctx.playback.recording) subParts.push("REC");

  const accentRgba = ctx.playback.recording
    ? 0xe04f5fff
    : ctx.playback.mode === "live"
      ? 0x3db2ffff
      : 0x8c9ba5ff;

  return [
    {
      corner: settings.overlay_corner,
      text: activeTitle(ctx),
      subtext: subParts.length > 0 ? subParts.join(" · ") : null,
      accentRgba,
    },
  ];
}

function renderPanel(ctx: PlayerContext): PanelView {
  const title = activeTitle(ctx);
  const badges: PanelBadge[] = [
    {
      text: ctx.playback.mode.toUpperCase(),
      accentRgba: ctx.playback.mode === "live" ? 0x3db2ffff : 0x64748bff,
    },
  ];
  if (ctx.playback.recording) {
    badges.push({ text: "REC", accentRgba: 0xe04f5fff });
  }
  if (ctx.program?.channelType) {
    badges.push({ text: ctx.program.channelType });
  }

  const rows: PanelRow[] = [
    { label: "Service", value: ctx.program?.service ?? "-" },
    {
      label: "Episode",
      value: [ctx.enrichment?.episode, ctx.enrichment?.subtitle].filter(Boolean).join(" ") || "-",
    },
    { label: "Chapters", value: String(ctx.chapters.length) },
  ];

  const savedNote =
    ctx.program?.name != null ? marin.storage.getText(noteStorageKey(ctx.program.name)) : null;
  if (savedNote) {
    rows.push({ label: "Note", value: savedNote });
  }

  const recent = loadRecentCaptures();
  const items: PanelItem[] = [];

  for (const hit of lastSearchHits) {
    items.push({
      title: hit.program.name ?? "(Untitled)",
      subtitle: hit.program.service ?? `Service ${hit.serviceItemId}`,
      badge: "GUIDE",
      action: {
        id: "tune-service",
        payload: { serviceItemId: hit.serviceItemId },
      },
    });
  }

  for (const entry of recent) {
    items.push({
      title: entry.title,
      subtitle: entry.path,
      badge: entry.service ?? "CAPTURE",
      action: {
        id: "copy-path",
        payload: { path: entry.path },
      },
    });
  }

  const actions: PanelAction[] = [
    { id: "capture-now", label: "Capture frame", primary: true },
    { id: "copy-summary", label: "Copy summary" },
    { id: "export-history", label: "Export history JSON" },
  ];
  if (recent.length > 0) {
    actions.push({ id: "clear-history", label: "Clear history" });
  }

  const links: PanelLink[] = [];
  const lookupTitle = ctx.enrichment?.work ?? ctx.program?.name;
  if (lookupTitle) {
    const url = new URL("https://cal.syoboi.jp/find");
    url.searchParams.set("kw", lookupTitle);
    links.push({ label: "Search Syoboi Calendar", url: url.href });
  }

  return {
    title,
    badges,
    progress: computeProgress(ctx),
    rows,
    inputs: [
      {
        id: "query",
        label: "Guide search",
        placeholder: "Program keyword",
        initialValue: lastSearchQuery || null,
        submitLabel: "Search",
        actionId: "search-guide",
      },
      {
        id: "note",
        label: "Program note",
        placeholder: "Memo for current program",
        initialValue: savedNote,
        submitLabel: "Save",
        actionId: "save-note",
      },
    ],
    items,
    body: ctx.captionText ?? ctx.program?.description ?? null,
    actions,
    links,
  };
}

function isInputPayload(payload: unknown): payload is PanelInputPayload {
  return (
    typeof payload === "object" &&
    payload !== null &&
    "id" in payload &&
    "value" in payload &&
    typeof (payload as PanelInputPayload).value === "string"
  );
}

function onPanelAction(actionId: string, payload: unknown, ctx: PlayerContext): void {
  if (actionId === "search-guide" && isInputPayload(payload)) {
    lastSearchQuery = payload.value.trim();
    lastSearchHits =
      lastSearchQuery.length > 0 ? marin.guide.search(lastSearchQuery, { limit: 5 }) : [];
    return;
  }
  if (actionId === "save-note" && isInputPayload(payload)) {
    const programName = ctx.program?.name;
    if (!programName) {
      marin.ui.notify("No active program to attach a note to.", "warn");
      return;
    }
    const key = noteStorageKey(programName);
    const trimmed = payload.value.trim();
    if (trimmed.length === 0) {
      marin.storage.delete(key);
    } else {
      marin.storage.set(key, trimmed);
    }
    marin.ui.notify("Saved program note.");
    return;
  }
  if (
    actionId === "tune-service" &&
    typeof payload === "object" &&
    payload !== null &&
    "serviceItemId" in payload
  ) {
    const id = Number((payload as { serviceItemId: unknown }).serviceItemId);
    if (Number.isInteger(id) && id >= 0) {
      marin.player.tune(id);
    }
    return;
  }
  if (
    actionId === "copy-path" &&
    typeof payload === "object" &&
    payload !== null &&
    "path" in payload
  ) {
    const path = String((payload as { path: unknown }).path);
    marin.clipboard.writeText(path);
    marin.ui.notify("Copied capture path.");
    return;
  }
  if (actionId === "capture-now") {
    marin.player.capture();
    return;
  }
  if (actionId === "copy-summary") {
    copySummary(ctx);
    return;
  }
  if (actionId === "export-history") {
    const history = loadRecentCaptures();
    marin.ui.saveFile({
      suggestedName: "capture-history.json",
      content: JSON.stringify(history, null, 2),
      mime: "application/json",
    });
    return;
  }
  if (actionId === "clear-history") {
    marin.storage.delete(CAPTURES_STORAGE_KEY);
    marin.ui.notify("Cleared recent capture history.");
  }
}

function copySummary(ctx: PlayerContext): void {
  const summary = buildSummary(ctx);
  marin.clipboard.writeText(summary);
  marin.ui.notify(`Copied: ${summary}`);
}

function onEvent(event: PluginEvent, _ctx: PlayerContext): void {
  if (event.type === "capture-saved") {
    const list = loadRecentCaptures();
    const next: RecentCaptureEntry[] = [
      {
        path: event.path,
        capturedAt: event.meta.capturedAt,
        title: event.meta.work ?? event.meta.program ?? event.path,
        service: event.meta.service,
      },
      ...list,
    ].slice(0, settings.max_recent_captures);
    marin.storage.setJson(CAPTURES_STORAGE_KEY, next);
    return;
  }
  if (event.type === "program-changed") {
    const name = event.program?.name;
    marin.log("info", "program changed:", name ?? "(none)");
    if (settings.notify_on_program_change && name) {
      marin.ui.notify(`Now airing: ${name}`);
    }
  }
}

/** One plugin offering an overlay, a panel, a command and event callbacks. */
export default class ProgramToolkit extends Plugin<Partial<ToolkitSettings>> {
  onload(): void {
    configure(this.settings);
    this.addOverlay({
      id: "status-badge",
      name: "Program status badge",
      description: "Shows the active program title and playback progress in a video corner.",
      render: renderOverlay,
    });
    this.addPanel({
      id: "inspector",
      name: "Program inspector",
      description: "Displays program metadata, guide search, notes, and recent captures.",
      render: renderPanel,
      onAction: onPanelAction,
    });
    this.addCommand({
      id: "copy-summary",
      name: "Copy program summary",
      description: "Copies the current program title, service, and playback position.",
      callback: copySummary,
    });
    this.registerEvent("program-changed", onEvent);
    this.registerEvent("capture-saved", onEvent);
  }

  onSettingsChange(settings: Partial<ToolkitSettings>): void {
    configure(settings);
  }
}
