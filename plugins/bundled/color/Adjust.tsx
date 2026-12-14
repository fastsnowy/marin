import { host, mount, signal, Text, View } from "nsh";
import { Slider, Switch } from "nsh/base";
import { Marin, type SettingValues } from "@marin/host";
import { NEUTRAL, type Field } from "./tone";

Marin.attach(host.params.marin as string);

const values = signal<SettingValues>(Marin.settings());
Marin.on("settings", (s) => values.set(s));

/** A drag reports every step; settings are written at most this often, the last value always. */
const WRITE_MS = 80;
let pending: SettingValues = {};
let timer: ReturnType<typeof setTimeout> | undefined;

function change(patch: SettingValues) {
  values.set({ ...values(), ...patch });
  pending = { ...pending, ...patch };
  timer ??= setTimeout(() => {
    timer = undefined;
    const out = pending;
    pending = {};
    Marin.setSettings(out);
  }, WRITE_MS);
}

const SCOPES = [
  { value: "all", label: "再生とキャプチャ" },
  { value: "playback", label: "再生のみ" },
  { value: "capture", label: "キャプチャのみ" },
];

function Chip(props: { label: string; on: () => boolean; onPress: () => void }) {
  return (
    <View role="button" onPress={props.onPress} class={() => `rounded-md px-2 py-1 ${props.on() ? "bg-primary" : "bg-muted"}`}>
      <Text class={() => `text-xs ${props.on() ? "text-primary-foreground" : "text-foreground"}`}>{props.label}</Text>
    </View>
  );
}

function Row(props: { label: string; field: Field; min: number; max: number; step: number; digits: number }) {
  const value = () => Number(values()[props.field] ?? NEUTRAL[props.field]);
  return (
    <View class="gap-1">
      <View class="flex-row items-center justify-between">
        <Text class="text-sm text-muted-foreground">{props.label}</Text>
        <View role="button" onPress={() => change({ [props.field]: NEUTRAL[props.field] })}>
          <Text class="text-xs text-foreground">{() => value().toFixed(props.digits)}</Text>
        </View>
      </View>
      <Slider
        min={props.min}
        max={props.max}
        step={props.step}
        value={value()}
        class="h-5 w-full justify-center"
        indicatorClass="h-1.5 rounded-full bg-muted"
        rangeClass="rounded-full bg-primary"
        thumbClass="size-4 rounded-full bg-foreground"
        onChange={(e) => change({ [props.field]: e.value as number })}
      />
    </View>
  );
}

function Adjust() {
  return (
    <View class="flex-1 gap-4 p-3 bg-background">
      <View class="flex-row items-center justify-between">
        <Text class="text-sm text-foreground">補正する</Text>
        <Switch checked={Boolean(values().active)} onChange={(e) => change({ active: e.checked })} />
      </View>
      <Row label="明るさ" field="brightness" min={-100} max={100} step={1} digits={0} />
      <Row label="コントラスト" field="contrast" min={0} max={200} step={1} digits={0} />
      <Row label="彩度" field="saturation" min={0} max={200} step={1} digits={0} />
      <Row label="ガンマ" field="gamma" min={0.1} max={3} step={0.05} digits={2} />
      <View class="gap-1">
        <Text class="text-sm text-muted-foreground">適用先</Text>
        <View class="flex-row gap-1">
          {SCOPES.map((s) => (
            <Chip label={s.label} on={() => (values().scope ?? "all") === s.value} onPress={() => change({ scope: s.value })} />
          ))}
        </View>
      </View>
      <View role="button" onPress={() => change({ ...NEUTRAL })} class="self-start rounded-md bg-muted px-3 py-1.5">
        <Text class="text-xs text-foreground">標準に戻す</Text>
      </View>
      <Text class="text-xs text-muted-foreground">数値を押すとその項目だけ標準に戻ります。</Text>
    </View>
  );
}

mount(() => <Adjust />);
