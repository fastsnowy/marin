import { Marin } from "@marin/host";
import { isMessage, type Line, type ToMain, type ToPanel } from "./protocol";

let lines: Line[] = [];
let next = 0;
/** `broadcastTimeMs|text` of each line: seeking back in a file or the timeshift shows the same captions again. */
const seen = new Set<string>();

const send = (message: ToPanel) => Marin.postMessage(message);
const keyOf = (line: Line) => `${line.broadcastTimeMs}|${line.text}`;
const limit = () => Number(Marin.settings().limit ?? 3000);

function clear() {
  lines = [];
  seen.clear();
  send({ type: "captions/lines", lines });
}

Marin.on("caption", (caption) => {
  const text = caption.text.trim();
  if (!text) return;
  const line: Line = { id: next++, text, broadcastTimeMs: caption.broadcastTimeMs ?? null };
  const key = keyOf(line);
  if (seen.has(key)) return;
  seen.add(key);
  // Lines after a seek back go in their place by air time, so the log reads in broadcast order.
  const time = line.broadcastTimeMs;
  const at = time == null ? -1 : lines.findIndex((l) => l.broadcastTimeMs != null && l.broadcastTimeMs > time);
  if (at < 0) lines.push(line);
  else lines.splice(at, 0, line);
  const max = limit();
  while (lines.length > max) seen.delete(keyOf(lines.shift()!));
  send(at < 0 ? { type: "captions/line", line, limit: max } : { type: "captions/lines", lines });
});

// A new service or file starts a new log.
Marin.on("tuned", clear);
Marin.on("opened", clear);

Marin.on("message", (data) => {
  if (!isMessage<ToMain>(data)) return;
  if (data.type === "captions/sync") send({ type: "captions/lines", lines });
  if (data.type === "captions/clear") clear();
});

Marin.registerCommand({ id: "captions.open", label: "字幕ログを開く" }, () => Marin.openPanel("log"));
