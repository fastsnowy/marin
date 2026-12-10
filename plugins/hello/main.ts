import { Marin, type SettingValues } from "@marin/host";

const LOGO = { x: 0, y: 0, width: 320, height: 120 };

Marin.registerCommand({ id: "hello.greet", label: "あいさつする", shortcuts: ["secondary-shift-h"] }, () => {
  Marin.notify(String(Marin.settings().greeting));
});

Marin.on("tune", (tune) => Marin.notify(`hello: ${tune.service} を選局しました`));

Marin.on("recording", (recording) => {
  if (recording.state === "stopped") Marin.notify(`録画を保存しました: ${recording.path}`);
});

function applySettings(settings: SettingValues) {
  Marin.setFilters(settings.invert_logo ? [{ name: "invert", params: null, region: LOGO }] : []);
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

Marin.registerCaptureAction({ id: "hello.inspect", label: "サイズを表示" }, async (image) => {
  Marin.notify(`${image.name}: ${image.width}x${image.height} ${image.mime} (${image.data.length} bytes)`);
});
Marin.registerCaptureAction({ id: "hello.tone", label: "色調補正" }, () => Marin.openWindow("tone"));

Marin.provideRegionProcessor({ x: 16, y: 16, width: 64, height: 32 }, (frame, width, height) => {
  const luma = width * height;
  for (let i = 0; i < luma; i++) frame[i] = 255 - frame[i];
  return frame;
});
