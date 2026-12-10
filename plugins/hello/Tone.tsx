import { host, mount, signal, View, Text } from "nsh";
import { Slider } from "nsh/base";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);

const tone = signal({ brightness: 0, contrast: 100, saturation: 100 });

function apply() {
  Marin.setFilters([{ name: "color", params: tone(), scope: "capture" }]);
}

function Row(props: { label: string; field: "brightness" | "contrast" | "saturation"; min: number; max: number }) {
  return (
    <View class="gap-1">
      <Text class="text-sm text-muted-foreground">{() => `${props.label}: ${tone()[props.field]}`}</Text>
      <Slider
        min={props.min}
        max={props.max}
        value={tone()[props.field]}
        class="h-5 w-full justify-center"
        indicatorClass="h-1.5 rounded-full bg-muted"
        rangeClass="rounded-full bg-primary"
        thumbClass="size-4 rounded-full bg-foreground"
        onChange={(e) => {
          tone.set({ ...tone(), [props.field]: e.value as number });
          apply();
        }}
      />
    </View>
  );
}

function Tone() {
  return (
    <View class="flex-1 gap-4 p-4 bg-background">
      <Text class="text-foreground">キャプチャだけに色調補正をかけます。キャプチャウインドウのプレビューに反映されます。</Text>
      <Row label="明るさ" field="brightness" min={-100} max={100} />
      <Row label="コントラスト" field="contrast" min={0} max={200} />
      <Row label="彩度" field="saturation" min={0} max={200} />
    </View>
  );
}

mount(() => <Tone />);
