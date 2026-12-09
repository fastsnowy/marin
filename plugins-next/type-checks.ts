// Not a plugin: `tsc -p plugins-next` fails if any line marked @ts-expect-error stops being an error,
// so this file pins that the declarations catch misuse of @marin/host.
import { Marin } from "@marin/host";

// @ts-expect-error an event marin never emits
Marin.on("plyer", () => {});
// @ts-expect-error `player` brings a PlayerState, not a number
Marin.on("player", (state: number) => state);
// @ts-expect-error `tune` has no `title`
Marin.on("tune", (tune) => tune.title);
// @ts-expect-error not a notification level
Marin.notify("x", "debug");
// @ts-expect-error an enricher returns an Enrichment, not a string
Marin.provideEnricher(() => "work");
// @ts-expect-error a chapter needs `startMs`
Marin.provideChapters(() => [{ kind: "main" }]);
// @ts-expect-error a chapter kind is main, commercial or marker
Marin.provideChapters(() => [{ startMs: 0, kind: "intro" }]);
// @ts-expect-error a command needs a label
Marin.registerCommand({ id: "x" }, () => {});
// @ts-expect-error a filter needs a name
Marin.setFilters([{ region: { x: 0, y: 0, width: 1, height: 1 } }]);

Marin.on("recording", (recording) => recording.state === "stopped" && recording.durationMs);
Marin.provideSink(async (file) => void file.data?.byteLength);
// @ts-expect-error delogo needs the `.lgd` path
Marin.setFilters([{ name: "delogo", params: { strength: 50 } }]);
// @ts-expect-error delogo has no `opacity`
Marin.setFilters([{ name: "delogo", params: { lgd: "a.lgd", opacity: 1 } }]);
