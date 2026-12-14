import { Marin, type Enrichment, type Program } from "@marin/host";

// Eagle's local API answers requests from this machine without a token.
const API = "http://localhost:41595/api";
/** How long the folder list is reused: a library can hold hundreds of folders. */
const FOLDERS_TTL_MS = 60_000;

interface Folder {
  id: string;
  name: string;
  children?: Folder[];
}

interface Capture {
  path: string;
  name: string;
  program?: Program | null;
  enrichment?: Enrichment | null;
  broadcastTimeMs?: number | null;
}

async function call<T>(path: string, body?: unknown): Promise<T> {
  let response: Response;
  try {
    response = await fetch(
      `${API}${path}`,
      body === undefined ? undefined : { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) },
    );
  } catch {
    throw new Error("Eagle に接続できません。Eagle を起動してください");
  }
  const reply = (await response.json()) as { status?: string; data?: T; message?: string };
  if (reply.status !== "success") throw new Error(`Eagle: ${reply.message ?? reply.status ?? response.status}`);
  return reply.data as T;
}

/** Every folder, nested ones included, with the key marin groups series names by. */
let folders: { at: number; list: { folder: Folder; key: string }[] } | undefined;
Marin.on("settings", () => (folders = undefined));

async function allFolders() {
  if (folders && Date.now() - folders.at < FOLDERS_TTL_MS) return folders.list;
  const list: { folder: Folder; key: string }[] = [];
  const walk = (items: Folder[]) => {
    for (const folder of items) {
      list.push({ folder, key: Marin.normalizeTitle(folder.name).key });
      walk(folder.children ?? []);
    }
  };
  walk(await call<Folder[]>("/folder/list"));
  folders = { at: Date.now(), list };
  return list;
}

const workOf = (capture: Capture) => capture.enrichment?.work || (capture.program ? Marin.normalizeTitle(capture.program.name).series : "");

/** The work's own folder when there is one, else the folder the settings name, else none (未分類). */
async function folderId(capture: Capture): Promise<string | undefined> {
  const settings = Marin.settings();
  const work = workOf(capture);
  const name = String(settings.folder ?? "").trim();
  if (!(settings.folder_by_work && work) && !name) return undefined;
  const list = await allFolders();
  if (settings.folder_by_work && work) {
    const key = Marin.normalizeTitle(work).key;
    const own = list.find((f) => f.key === key);
    if (own) return own.folder.id;
  }
  if (!name) return undefined;
  const named = list.find((f) => f.folder.name === name);
  if (!named) throw new Error(`Eagle にフォルダ「${name}」がありません`);
  return named.folder.id;
}

const pad = (n: number) => String(n).padStart(2, "0");
function airTime(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function tagsOf(capture: Capture): string[] {
  const settings = Marin.settings();
  const tags = String(settings.tags ?? "")
    .split(/[,、]/)
    .map((t) => t.trim());
  if (settings.program_tags && capture.program) tags.push(workOf(capture), capture.program.service);
  return [...new Set(tags.filter((t) => t))];
}

function annotationOf(capture: Capture): string {
  const { program, enrichment } = capture;
  const episode = [enrichment?.episode, enrichment?.subtitle].filter((s) => s).join(" ");
  return [program?.name, episode, program?.service, capture.broadcastTimeMs == null ? null : `放送 ${airTime(capture.broadcastTimeMs)}`]
    .filter((s) => s)
    .join("\n");
}

async function send(capture: Capture) {
  await call("/item/addFromPath", {
    path: capture.path,
    name: capture.name.replace(/\.[^.]+$/, ""),
    tags: tagsOf(capture),
    annotation: annotationOf(capture),
    folderId: await folderId(capture),
  });
}

// An error thrown here shows in the capture window; it shows "Eagle: 完了" otherwise.
Marin.addButton({ id: "eagle.send", label: "Eagle", place: "capture" }, async (image) => {
  if (image) await send(image);
});

Marin.provideSink(async (file) => {
  if (file.kind !== "capture" || !Marin.settings().auto) return;
  try {
    await send({ path: file.path, name: file.path.split(/[\\/]/).pop() ?? file.path, program: file.program, enrichment: file.enrichment });
  } catch (e) {
    Marin.notify(e instanceof Error ? e.message : String(e), "error");
  }
});
