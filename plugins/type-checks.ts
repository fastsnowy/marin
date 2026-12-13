// Not a plugin: `tsc -p plugins` fails if any line marked @ts-expect-error stops being an error,
// so this file pins that the declarations catch misuse of @marin/host.
import { Marin } from "@marin/host";

// State and events.
Marin.on("state", (state) => state.broadcastTimeMs ?? state.positionMs ?? state.timeshift?.atMs);
Marin.on("tuned", (service) => service.networkId + service.serviceId);
Marin.on("caption", (caption) => caption.text.length);
Marin.on("recordingStopped", (recording) => recording.durationMs);
// @ts-expect-error an event marin never emits
Marin.on("plyer", () => {});
// @ts-expect-error v1's `player` event is `state`
Marin.on("player", () => {});
// @ts-expect-error `state` brings a State, not a number
Marin.on("state", (state: number) => state);
// @ts-expect-error `tuned` brings a Service, which has no `title`
Marin.on("tuned", (service) => service.title);
// @ts-expect-error not a notification level
Marin.notify("x", "debug");

// Actions.
Marin.run({ type: "command", command: "toggle-pause" });
Marin.run({ type: "seekBy", ms: -10_000 });
Marin.run({ type: "tune", networkId: 32391, serviceId: 23608 });
Marin.run({ type: "selectTracks", captionPid: null });
Marin.run({ type: "setAppSetting", key: "copy_on_save", value: true });
// @ts-expect-error not a built-in command
Marin.run({ type: "command", command: "jump" });
// @ts-expect-error seekTo takes positionMs
Marin.run({ type: "seekTo", ms: 0 });
// @ts-expect-error not an action
Marin.run({ type: "explode" });
Marin.run({ type: "playRecording", source: "epgstation", id: "12" });
// @ts-expect-error not a recording source
Marin.run({ type: "playRecording", source: "nas", id: "12" });
// @ts-expect-error selectCaptureFrame takes an index
Marin.run({ type: "selectCaptureFrame" });
Marin.run({ type: "seekCapture", positionMs: 1000 });
// @ts-expect-error seekCapture takes positionMs
Marin.run({ type: "seekCapture", ms: 0 });

// Data.
Marin.services().map((s) => Marin.programs(s.networkId, s.serviceId));
Marin.commands().filter((c) => c.plugin == null);
Marin.recordings("local").then((list) => list.filter((r) => r.playable).map((r) => r.startAtMs));
Marin.reservations().then((list) => list.map((r) => Marin.cancelReservation(r.id)));
// @ts-expect-error reserve takes the programme's three ids
Marin.reserve(32391, 23608);
Marin.checkUpdate().then((u) => (u.available ? Marin.openUrl(u.url) : u.current));
// @ts-expect-error `available` is a boolean
Marin.checkUpdate().then((u): string => u.available);

// Extension points.
// @ts-expect-error an enricher returns an Enrichment, not a string
Marin.provideEnricher(() => "work");
Marin.provideTitleNormalizer((title) => (title.startsWith("x") ? { series: Marin.normalizeTitle(title).key } : null));
Marin.provideTitleNormalizer(async () => ({ episode: "#1" }));
// @ts-expect-error a title normalizer returns TitleParts, not a string
Marin.provideTitleNormalizer((title) => title);
// @ts-expect-error normalizeTitle's episode may be null
const episode: string = Marin.normalizeTitle("作品 #1").episode;
// @ts-expect-error a chapter needs `startMs`
Marin.provideChapters(() => [{ kind: "main" }]);
// @ts-expect-error a chapter kind is main, commercial or marker
Marin.provideChapters(() => [{ startMs: 0, kind: "intro" }]);
// @ts-expect-error a command needs a label
Marin.registerCommand({ id: "x" }, () => {});
Marin.provideSink(async (file) => void file.data?.byteLength);
Marin.addButton({ id: "send", label: "送信", place: "capture" }, async (image) => void image?.path);
// @ts-expect-error a button needs a place
Marin.addButton({ id: "send", label: "送信" }, () => {});
// @ts-expect-error a capture image has no `kind`
Marin.addButton({ id: "send", label: "送信", place: "capture" }, (image) => image?.kind);
// @ts-expect-error a filter needs a name
Marin.setFilters([{ region: { x: 0, y: 0, width: 1, height: 1 } }]);
// @ts-expect-error delogo needs the `.lgd` path
Marin.setFilters([{ name: "delogo", params: { strength: 50 } }]);
Marin.setFilters([{ name: "color", params: { saturation: 120 }, scope: "capture" }]);
// @ts-expect-error color has no `hue`
Marin.setFilters([{ name: "color", params: { hue: 10 } }]);
// @ts-expect-error a scope is all, playback or capture
Marin.setFilters([{ name: "color", params: {}, scope: "preview" }]);

// Views and system.
Marin.openWindow("tone");
// @ts-expect-error a window id is a string
Marin.openWindow(1);
Marin.openPanel("frame");
Marin.setFilters([{ name: "color", params: { saturation: 0 } }]);
Marin.postMessage({ any: ["json"] });
Marin.on("message", (data) => data);
Marin.on("appSettings", (settings) => settings);
Marin.setSettings({ greeting: "hi" });
Marin.run({ type: "command", plugin: "dev.example.other", command: "other.go" });
Marin.run({ type: "setVolume", volume: 0.5 });
Marin.run({ type: "openSettings", page: "fileName" });
// @ts-expect-error the settings pages are appearance, connection, playback, capture, fileName, keyboard and plugins
Marin.run({ type: "openSettings", page: "general" });
// @ts-expect-error a built-in command needs no plugin, and a plugin's needs its plugin
Marin.run({ type: "command", command: "other.go" });
const sel = Marin.state().capture;
if (sel) sel.offsetMs satisfies number;
if (sel) sel.positionMs satisfies number | null | undefined;
Marin.closePanel("frame");
Marin.captureImage().then((image) => image?.width satisfies number | undefined);
Marin.captureImage({ caption: "none" }).then((image) => image && (image.captioned satisfies boolean));
Marin.captureImage({ caption: "burned" }).then((image) => image?.path satisfies string | undefined);
Marin.captureImages({ caption: "both" }).then((images) => images[0] && (images[0].captioned satisfies boolean));
// @ts-expect-error captureImage takes "none" or "burned", not "both" (use captureImages)
Marin.captureImage({ caption: "both" });
Marin.sampleFrames({ x: 0, y: 0, width: 64, height: 32 }, { count: 10, everyMs: 100 }).then((frames) => frames[0].data satisfies Uint8Array);
// @ts-expect-error a region has x, y, width and height
Marin.sampleFrames({ width: 64 });
// @ts-expect-error captureImage resolves to an image or null, not bytes
Marin.captureImage().then((image) => image.byteLength);
Marin.openUrl("https://example.com/");
const pipe = Marin.ipcConnect("discord-ipc-0", (data) => data.byteLength, () => {});
Marin.ipcWrite(pipe, new Uint8Array([0]));
Marin.ipcClose(pipe);
// @ts-expect-error ipcWrite takes bytes
Marin.ipcWrite(pipe, "hello");
