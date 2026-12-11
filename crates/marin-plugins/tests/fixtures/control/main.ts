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
Marin.openUrl("https://example.com/");
attempt(() => Marin.openUrl("file:///etc/passwd"));
Marin.openPanel("side");
attempt(() => Marin.openPanel("nope"));
const state = Marin.state();
const image = await Marin.captureImage();
Marin.notify(
  JSON.stringify({
    title: state.title,
    paused: state.paused,
    services: Marin.services().map((s) => s.name),
    programs: Marin.programs(32391, 23608)[0]?.name,
    commands: Marin.commands().map((c) => c.id),
    format: (Marin.appSettings() as any).format,
    image: image && `${image.name} ${image.width}x${image.height}`,
    bad,
  }),
);
