import { Marin, type SettingValues } from "@marin/host";

const LOGO = { x: 0, y: 0, width: 320, height: 120 };

Marin.registerCommand({ id: "hello.greet", label: "あいさつする", shortcuts: ["secondary-shift-h"] }, () => {
  Marin.notify(String(Marin.settings().greeting));
});

Marin.on("tuned", (service) => Marin.notify(`hello: ${service.name} を選局しました`));

Marin.on("recordingStopped", (recording) => Marin.notify(`録画を保存しました: ${recording.path}`));

function applySettings(settings: SettingValues) {
  Marin.setFilters(settings.mono_logo ? [{ name: "color", params: { saturation: 0, brightness: 50 }, region: LOGO }] : []);
}
applySettings(Marin.settings());
Marin.on("settings", applySettings);

Marin.provideEnricher((program) => ({
  work: program.name.replace(/【.*?】/g, "").trim(),
  tags: ["hello"],
}));

Marin.provideChapters((media) =>
  media.durationMs == null
    ? []
    : [
        { startMs: 0, endMs: media.durationMs / 2, kind: "main", title: "前半" },
        { startMs: media.durationMs / 2, kind: "main", title: "後半" },
      ],
);

Marin.provideSink(async (file) => {
  Marin.notify(`${file.kind}: ${file.path} (${file.data?.length ?? 0} bytes)`);
});

Marin.addButton({ id: "hello.inspect", label: "サイズを表示", place: "capture" }, async (image) => {
  if (image) Marin.notify(`${image.name}: ${image.width}x${image.height} ${image.mime} (${image.data.length} bytes)`);
});
Marin.addButton({ id: "hello.tone", label: "色調補正", place: "capture" }, () => Marin.openWindow("tone"));
Marin.addButton({ id: "hello.frame", label: "フレーム情報", place: "capture" }, () => Marin.openPanel("frame"));
Marin.addButton({ id: "hello.live", label: "ライブへ", place: "player" }, () => Marin.run({ type: "goLive" }));

Marin.provideRegionProcessor({ x: 16, y: 16, width: 64, height: 32 }, (frame, width, height) => {
  const luma = width * height;
  for (let i = 0; i < luma; i++) frame[i] = 255 - frame[i];
  return frame;
});
