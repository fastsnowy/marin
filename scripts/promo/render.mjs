// Renders programmes.js or compose.js in headless Chrome and writes the frames as MJPEG to stdout.
// Usage: node render.mjs <programmes|compose> <out dir> <name> [from] [to] [step]
//        node render.mjs still <out dir> <show> <frame>   (one programme frame as JPEG)
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const CHROME = process.env.CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const [mode, outDir, name, from = "0", to = "Infinity", step = "1"] = process.argv.slice(2);
const out = resolve(outDir);
const takes = join(out, "takes.json");
const stage = {
  script: mode === "compose" ? "compose.js" : "programmes.js",
  out: pathToFileURL(out).href,
  takes:
    mode === "compose" && existsSync(takes) ? JSON.parse(readFileSync(takes, "utf8")) : undefined,
};
const url = `${pathToFileURL(join(import.meta.dirname, "stage.html"))}#${encodeURIComponent(JSON.stringify(stage))}`;

const profile = mkdtempSync(join(tmpdir(), "marin-promo-chrome-"));
const chrome = spawn(
  CHROME,
  [
    "--headless=new",
    "--remote-debugging-port=0",
    "--allow-file-access-from-files",
    "--no-first-run",
    `--user-data-dir=${profile}`,
    url,
  ],
  { stdio: ["ignore", "ignore", "pipe"] },
);
process.on("exit", () => chrome.kill());

const port = await new Promise((done) => {
  let log = "";
  chrome.stderr.on("data", (chunk) => {
    log += chunk;
    const match = log.match(/ws:\/\/127\.0\.0\.1:(\d+)/);
    if (match) done(match[1]);
  });
});
let page;
while (!page) {
  const targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  page = targets.find((t) => t.type === "page" && t.url.includes("stage.html"));
}
const socket = new WebSocket(page.webSocketDebuggerUrl);
await once(socket, "open");
const pending = new Map();
let calls = 0;
socket.onmessage = ({ data }) => {
  const reply = JSON.parse(data);
  pending.get(reply.id)?.(reply);
  pending.delete(reply.id);
};
const evaluate = (expression) =>
  new Promise((done, fail) => {
    pending.set(++calls, ({ error, result }) =>
      error || result.exceptionDetails
        ? fail(new Error(JSON.stringify(error ?? result.exceptionDetails)))
        : done(result.result.value),
    );
    socket.send(
      JSON.stringify({
        id: calls,
        method: "Runtime.evaluate",
        params: { expression, awaitPromise: true },
      }),
    );
  });

// The first document is replaced while the page loads, so early calls can fail.
for (let tries = 0; ; tries++) {
  const ready = "document.readyState === 'complete' && typeof window.frame === 'function'";
  if (await evaluate(ready).catch(() => false)) break;
  if (tries > 100) throw new Error(`${stage.script} did not load`);
  await new Promise((r) => setTimeout(r, 50));
}
await evaluate("document.fonts.ready.then(() => 1)");

const jpeg = async (i) =>
  Buffer.from((await evaluate(`frame(${JSON.stringify(name)}, ${i})`)).split(",")[1], "base64");
if (mode === "still") process.stdout.write(await jpeg(Number(from)));
else {
  const end = Math.min(await evaluate(`count(${JSON.stringify(name)})`), Number(to));
  for (let i = Number(from); i < end; i += Number(step))
    if (!process.stdout.write(await jpeg(i))) await once(process.stdout, "drain");
}
socket.close();
chrome.kill();
await once(chrome, "exit");
// Chrome's updater can outlive it holding this pipe, which would keep node running.
chrome.stderr.destroy();
rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
