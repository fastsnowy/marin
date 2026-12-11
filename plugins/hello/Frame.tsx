import { host, mount, signal, Image, View, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);
const info = signal("まだ読んでいません");
const preview = signal<string | null>(null);
const sampled = signal("");
const selected = signal(Marin.state().capture);
Marin.on("state", (state) => selected.set(state.capture));

function describe() {
  const c = selected();
  if (!c) return "キャプチャウインドウが開いていません";
  const at = c.broadcastTimeMs == null ? "" : ` ${new Date(c.broadcastTimeMs).toLocaleTimeString("ja-JP")}`;
  return `${c.index + 1} / ${c.count} (${(c.offsetMs / 1000).toFixed(2)}s)${at}`;
}

async function read() {
  info.set("読み込み中...");
  try {
    const image = await Marin.captureImage();
    if (!image) return info.set("キャプチャウインドウが開いていません");
    info.set(`${image.name}: ${image.width}x${image.height} (${image.data.length} bytes)`);
    const old = preview();
    preview.set(URL.createObjectURL(new Blob([image.data], { type: image.mime })));
    if (old) URL.revokeObjectURL(old);
  } catch (e: any) {
    info.set(`失敗: ${e.message ?? e}`);
  }
}

/** The mean luma of the top-left 320x120 over the next 30 frames shown, a frame each 100 ms. */
async function sample() {
  sampled.set("再生中の映像を読んでいます...");
  const frames = await Marin.sampleFrames({ x: 0, y: 0, width: 320, height: 120 }, { count: 30, everyMs: 100, timeoutMs: 10_000 });
  if (frames.length === 0) return sampled.set("映像が流れていません");
  const luma = frames.map((f) => {
    let sum = 0;
    for (let i = 0; i < f.width * f.height; i++) sum += f.data[i];
    return sum / (f.width * f.height);
  });
  const mean = luma.reduce((a, b) => a + b, 0) / luma.length;
  sampled.set(`${frames.length} フレーム: 左上の平均輝度 ${mean.toFixed(1)}`);
}

function Frame() {
  return (
    <View class="flex-1 gap-3 p-4 bg-background">
      <Text class="text-lg font-semibold text-foreground">選択中のフレーム</Text>
      <Text class="text-foreground">{describe}</Text>
      <Text class="text-muted-foreground">{() => info()}</Text>
      {() => {
        const src = preview();
        return src ? <Image src={src} class="w-full h-40 rounded-lg" /> : null;
      }}
      <View role="button" onPress={read} class="rounded-lg bg-primary px-4 py-2">
        <Text class="text-primary-foreground">読む</Text>
      </View>
      <View role="button" onPress={sample} class="rounded-lg bg-muted px-4 py-2">
        <Text class="text-foreground">再生中の映像を 30 フレーム読む</Text>
      </View>
      <Text class="text-muted-foreground">{() => sampled()}</Text>
      <View role="button" onPress={() => Marin.openWindow("tone")} class="rounded-lg bg-muted px-4 py-2">
        <Text class="text-foreground">色調補正を開く</Text>
      </View>
    </View>
  );
}

mount(() => <Frame />);
