import { host, mount, signal, View, Text } from "nsh";
import { Slider } from "nsh/base";
import { Marin } from "@marin/host";
import { NEUTRAL, toneOf, type Tone } from "./tone";

Marin.attach(host.params.marin as string);

const tone = signal(toneOf(Marin.settings()));
Marin.on("settings", (settings) => tone.set(toneOf(settings)));

function set(values: Partial<Tone>) {
  tone.set({ ...tone(), ...values });
  Marin.setSettings({ ...values });
}

interface RowProps {
  label: string;
  field: keyof Tone;
  min: number;
  max: number;
  step?: number;
  format?: (v: number) => string;
}

function Row(props: RowProps) {
  const shown = () => (props.format ?? String)(tone()[props.field]);
  return (
    <View class="gap-1">
      <View class="flex-row justify-between">
        <Text class="text-sm text-foreground">{props.label}</Text>
        <View role="button" onPress={() => set({ [props.field]: NEUTRAL[props.field] })}>
          <Text class="text-sm text-muted-foreground">{shown}</Text>
        </View>
      </View>
      <Slider
        min={props.min}
        max={props.max}
        step={props.step ?? 1}
        value={tone()[props.field]}
        class="h-5 w-full justify-center"
        indicatorClass="h-1.5 rounded-full bg-muted"
        rangeClass="rounded-full bg-primary"
        thumbClass="size-4 rounded-full bg-foreground"
        onChange={(e) => set({ [props.field]: e.value as number })}
      />
    </View>
  );
}

function Panel() {
  return (
    <View class="flex-1 gap-4 p-4 bg-background">
      <Text class="text-sm text-muted-foreground">プレビューと保存するキャプチャに反映します。再生中の映像は変わりません。値を押すと既定に戻ります。</Text>
      <Row label="明るさ" field="brightness" min={-100} max={100} />
      <Row label="コントラスト" field="contrast" min={0} max={200} format={(v) => `${v}%`} />
      <Row label="彩度" field="saturation" min={0} max={200} format={(v) => `${v}%`} />
      <Row label="ガンマ" field="gamma" min={0.5} max={2} step={0.05} format={(v) => v.toFixed(2)} />
      <Row label="シャープネス" field="sharpness" min={0} max={300} format={(v) => `${v}%`} />
      <View role="button" onPress={() => set(NEUTRAL)} class="rounded-lg bg-muted px-4 py-2 items-center">
        <Text class="text-foreground">すべて既定に戻す</Text>
      </View>
    </View>
  );
}

mount(() => <Panel />);
