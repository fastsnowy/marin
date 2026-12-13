import { Marin } from "@marin/host";

const bad: string[] = [];
const attempt = (f: () => void) => {
  try {
    f();
  } catch (e: any) {
    bad.push(String(e.message ?? e));
  }
};

Marin.run({ type: "command", command: "toggle-pause" });
Marin.run({ type: "seekBy", ms: -10000 });
attempt(() => Marin.run({ type: "command", command: "jump" as any }));
Marin.run({ type: "command", plugin: "dev.test.other", command: "other.go" });
Marin.run({ type: "playRecording", source: "epgstation", id: "12" });
Marin.run({ type: "playRecording", source: "konomitv", id: "3", newWindow: true });
Marin.run({ type: "captureNow" });
Marin.run({ type: "selectCaptureFrame", index: 3 });
Marin.run({ type: "seekCapture", positionMs: 1234 });
Marin.run({ type: "selectTracks", videoPid: 0x111 });
attempt(() => Marin.run({ type: "openSettings", page: "general" as any }));
attempt(() => Marin.run({ type: "setVolume", volume: 2 }));
Marin.setFilters([{ name: "color", params: { saturation: 0 } }]);
Marin.setSettings({ greeting: "hi" });
Marin.openUrl("https://example.com/");
attempt(() => Marin.openUrl("file:///etc/passwd"));
Marin.openPanel("side");
attempt(() => Marin.openPanel("nope"));
const state = Marin.state();
const image = await Marin.captureImage();
const imageBurned = await Marin.captureImage({ caption: "burned" });
const images = await Marin.captureImages({ caption: "both" });
const samples = await Marin.sampleFrames({ x: 0, y: 0, width: 64, height: 32 }, { count: 3, everyMs: 100 });
const recordings = await Marin.recordings("epgstation");
const captures = await Marin.captures();
const reserved = await Marin.reserve(32391, 23608, 7);
await Marin.cancelReservation(reserved.id);
const reservations = await Marin.reservations();
const update = await Marin.checkUpdate();
try {
  await Marin.recordings("konomitv");
} catch (e: any) {
  bad.push(String(e.message ?? e));
}
try {
  await Marin.sampleFrames({ x: 0, y: 0, width: 1000, height: 1000 });
} catch (e: any) {
  bad.push(String(e.message ?? e));
}
Marin.notify(
  JSON.stringify({
    title: state.title,
    paused: state.paused,
    services: Marin.services().map((s) => s.name),
    programs: Marin.programs(32391, 23608)[0]?.name,
    commands: Marin.commands().map((c) => c.id),
    format: (Marin.appSettings() as any).format,
    image: image && `${image.name} ${image.width}x${image.height}`,
    samples: `${samples.length} ${samples[0].width}x${samples[0].height} ${samples[2].ptsMs}ms`,
    recordings: recordings.map((r) => `${r.source}:${r.id} ${r.title}`),
    captures: captures.map((c) => c.path),
    reserved: `${reserved.id} ${reserved.eventId}`,
    reservations: reservations.map((r) => r.id),
    update: update.available && update.latest,
    bad,
  }),
);
Marin.notify(JSON.stringify({ imageBurned: imageBurned?.captioned, images: images.map((i) => `${i.name}:${i.captioned ? "sub" : "clean"}`) }));
