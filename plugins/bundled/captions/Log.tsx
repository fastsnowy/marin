import { Clipboard, host, List, mount, signal, Text, View, type ListRef } from "nsh";
import { Input } from "nsh/base";
import { Marin, type State } from "@marin/host";
import { isMessage, type Line, type ToMain, type ToPanel } from "./protocol";

Marin.attach(host.params.marin as string);

const lines = signal<Line[]>([]);
const query = signal("");
/** Scroll to each new line while the user has not scrolled away. */
const follow = signal(true);
let list: ListRef | undefined;

const send = (message: ToMain) => Marin.postMessage(message);

Marin.on("message", (data) => {
  if (!isMessage<ToPanel>(data)) return;
  if (data.type === "captions/lines") {
    lines.set(data.lines);
  } else {
    const all = [...lines(), data.line];
    lines.set(all.length > data.limit ? all.slice(all.length - data.limit) : all);
  }
  if (follow() && !query()) list?.scrollToEnd({ animated: false });
});
send({ type: "captions/sync" });

const shown = () => {
  const q = query().trim();
  return q ? lines().filter((l) => l.text.includes(q)) : lines();
};

const pad = (n: number) => String(n).padStart(2, "0");
function clock(ms: number | null): string {
  if (ms == null) return "--:--:--";
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** A little before the line went on air, so its caption is on screen after the seek. */
const LEAD_MS = 500;

/** Where `seekTo` finds the moment `line` went on air: the frame on screen's air time against its position. */
function seekTarget(line: Line, s: State): number | null {
  if (line.broadcastTimeMs == null || s.broadcastTimeMs == null) return null;
  const delta = line.broadcastTimeMs - s.broadcastTimeMs - LEAD_MS;
  if (s.mode === "live") {
    const t = s.timeshift;
    return t ? Math.min(Math.max(t.atMs + delta, t.oldestMs), t.liveMs) : null;
  }
  return s.positionMs == null ? null : Math.max(0, s.positionMs + delta);
}

function seek(line: Line) {
  const target = seekTarget(line, Marin.state());
  if (target == null) {
    Marin.notify("この行の時刻には移動できません", "warn");
    return;
  }
  Marin.run({ type: "seekTo", positionMs: target });
}

async function copy() {
  const text = shown()
    .map((l) => `${clock(l.broadcastTimeMs)}\t${l.text.replace(/\n/g, " ")}`)
    .join("\n");
  const result = await Clipboard.writeText(text);
  Marin.notify(result === "failed" ? "コピーできませんでした" : `${shown().length} 行をコピーしました`);
}

function ToolButton(props: { label: string; onPress: () => void; on?: () => boolean }) {
  return (
    <View role="button" onPress={props.onPress} class={() => `rounded-md px-2 py-1 ${props.on?.() ? "bg-primary" : "bg-muted"}`}>
      <Text class={() => `text-xs ${props.on?.() ? "text-primary-foreground" : "text-foreground"}`}>{props.label}</Text>
    </View>
  );
}

function Log() {
  return (
    <View class="flex-1 gap-2 p-3 bg-background">
      <View class="flex-row items-center gap-2">
        <Input class="flex-1 rounded-md bg-muted px-2 py-1 text-sm text-foreground" placeholder="検索" value={query()} onChange={(e) => query.set(e.value)} />
        <ToolButton label="追従" on={follow} onPress={() => follow.set(!follow())} />
        <ToolButton label="コピー" onPress={() => void copy()} />
        <ToolButton label="消去" onPress={() => send({ type: "captions/clear" })} />
      </View>
      <Text class="text-xs text-muted-foreground">{() => (query() ? `${shown().length} / ${lines().length} 行` : `${lines().length} 行`)}</Text>
      <List
        each={shown()}
        ref={(r) => (list = r)}
        class="flex-1"
        contentClass="gap-1"
        initialScrollAtEnd
        keyExtractor={(l) => String(l.id)}
        empty={<Text class="py-4 text-sm text-muted-foreground">字幕はまだありません</Text>}
      >
        {(line) => (
          <View role="button" onPress={() => seek(line())} class="flex-row gap-2 rounded-md px-1 py-1">
            <Text class="w-16 text-xs text-muted-foreground">{() => clock(line().broadcastTimeMs)}</Text>
            <Text class="flex-1 text-sm text-foreground">{() => line().text}</Text>
          </View>
        )}
      </List>
    </View>
  );
}

mount(() => <Log />);
