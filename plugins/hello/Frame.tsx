import { host, mount, signal, View, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);
const info = signal("まだ読んでいません");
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
    info.set(image ? `${image.name}: ${image.width}x${image.height} (${image.data.length} bytes)` : "キャプチャウインドウが開いていません");
  } catch (e: any) {
    info.set(`失敗: ${e.message ?? e}`);
  }
}

function Frame() {
  return (
    <View class="flex-1 gap-3 p-4 bg-background">
      <Text class="text-lg font-semibold text-foreground">選択中のフレーム</Text>
      <Text class="text-foreground">{describe}</Text>
      <Text class="text-muted-foreground">{() => info()}</Text>
      <View role="button" onPress={read} class="rounded-lg bg-primary px-4 py-2">
        <Text class="text-primary-foreground">読む</Text>
      </View>
      <View role="button" onPress={() => Marin.openWindow("tone")} class="rounded-lg bg-muted px-4 py-2">
        <Text class="text-foreground">色調補正を開く</Text>
      </View>
    </View>
  );
}

mount(() => <Frame />);
