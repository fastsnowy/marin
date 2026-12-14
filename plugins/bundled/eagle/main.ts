import { Marin, type CaptureImage, type Enrichment, type Program, type SettingValues } from "@marin/host";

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
  /** The file name marin gave it. */
  file: string;
  program?: Program | null;
  enrichment?: Enrichment | null;
  broadcastTimeMs?: number | null;
  /** Whether a caption is burned in; `null` when unknown (a saved file). */
  captioned: boolean | null;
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

const workOf = (c: Capture) => c.enrichment?.work || (c.program ? Marin.normalizeTitle(c.program.name).series : "");
const episodeOf = (c: Capture) => c.enrichment?.episode || (c.program ? (Marin.normalizeTitle(c.program.name).episode ?? "") : "");

/** The work's own folder when there is one, else the folder the settings name, else none (未分類). */
async function folderId(c: Capture, settings: SettingValues): Promise<string | undefined> {
  const work = workOf(c);
  const name = String(settings.folder ?? "").trim();
  const byWork = Boolean(settings.folder_by_work && work);
  if (!byWork && !name) return undefined;
  const list = await allFolders();
  if (byWork) {
    const key = Marin.normalizeTitle(work).key;
    const own = list.find((f) => f.key === key);
    if (own) return own.folder.id;
  }
  if (!name) return undefined;
  const named = list.find((f) => f.folder.name === name);
  if (!named) throw new Error(`Eagle にフォルダ「${name}」がありません`);
  return named.folder.id;
}

/** When the frame went on air: its TOT time, else the programme's start, else now. */
function airDate(c: Capture): Date {
  if (c.broadcastTimeMs != null) return new Date(c.broadcastTimeMs);
  const start = c.program?.startAt ? Date.parse(c.program.startAt) : NaN;
  return new Date(Number.isNaN(start) ? Date.now() : start);
}

const pad = (n: number) => String(n).padStart(2, "0");
const ymd = (d: Date) => `${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}`;
const hms = (d: Date) => `${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`;
const SEASONS = ["冬", "冬", "冬", "春", "春", "春", "夏", "夏", "夏", "秋", "秋", "秋"];

function nameOf(c: Capture, settings: SettingValues): string {
  const template = String(settings.name ?? "").trim() || "{file}";
  const d = airDate(c);
  const values: Record<string, string> = {
    file: c.file.replace(/\.[^.]+$/, ""),
    work: workOf(c),
    episode: episodeOf(c),
    subtitle: c.enrichment?.subtitle ?? "",
    program: c.program?.name ?? "",
    service: c.program?.service ?? "",
    date: ymd(d),
    time: hms(d),
    caption: c.captioned ? "字幕" : "",
  };
  // An empty value takes the separator before it along, so "{work}_{episode}" stays clean without an episode.
  const name = template
    .replace(/([ _-]*)\{(\w+)\}/g, (all, sep: string, key: string) => {
      const value = values[key];
      return value === undefined ? all : value ? sep + value : "";
    })
    .replace(/^[ _-]+/, "")
    .trim();
  return name || values.file;
}

function tagsOf(c: Capture, settings: SettingValues): string[] {
  const tags = String(settings.tags ?? "")
    .split(/[,、]/)
    .map((t) => t.trim());
  const program = c.program;
  if (settings.tag_work) tags.push(workOf(c));
  if (settings.tag_service && program) tags.push(program.service);
  if (settings.tag_episode) tags.push(episodeOf(c));
  if (settings.tag_subtitle) tags.push(c.enrichment?.subtitle ?? "");
  if (settings.tag_season) {
    const d = airDate(c);
    tags.push(`${d.getFullYear()}${SEASONS[d.getMonth()]}`);
  }
  if (settings.tag_genre && program) tags.push(program.genres[program.genres.length - 1] ?? "");
  if (settings.tag_band && program) tags.push(program.channelType ?? "");
  if (settings.tag_caption && c.captioned != null) tags.push(c.captioned ? "字幕あり" : "字幕なし");
  if (settings.tag_enrichment) tags.push(...(c.enrichment?.tags ?? []));
  return [...new Set(tags.map((t) => t.trim()).filter((t) => t))];
}

function annotationOf(c: Capture): string {
  const { program, enrichment } = c;
  const episode = [enrichment?.episode, enrichment?.subtitle].filter((s) => s).join(" ");
  const d = airDate(c);
  const aired = c.broadcastTimeMs == null ? null : `放送 ${ymd(d)} ${hms(d)}`;
  return [program?.name, episode, program?.service, aired].filter((s) => s).join("\n");
}

async function send(captures: Capture[]) {
  const settings = Marin.settings();
  const names = captures.map((c) => nameOf(c, settings));
  // The clean and the captioned frame of one press share a name unless the template has {caption}.
  if (names.length > 1 && new Set(names).size < names.length) {
    captures.forEach((c, i) => {
      if (c.captioned) names[i] = `${names[i]} (字幕)`;
    });
  }
  for (const [i, c] of captures.entries()) {
    await call("/item/addFromPath", {
      path: c.path,
      name: names[i],
      tags: tagsOf(c, settings),
      annotation: annotationOf(c),
      folderId: await folderId(c, settings),
    });
  }
}

const fromImage = (image: CaptureImage): Capture => ({ ...image, file: image.name, captioned: image.captioned });

// The capture window's caption setting decides: with 両方, both the clean and the captioned frame
// go. An error thrown here shows in the capture window; it shows "Eagle: 完了" otherwise.
Marin.addButton({ id: "eagle.send", label: "Eagle", place: "capture", shortcuts: ["e"] }, async (image) => {
  const images = await Marin.captureImages();
  const all = images.length ? images : image ? [image] : [];
  await send(all.map(fromImage));
});

Marin.provideSink(async (file) => {
  if (file.kind !== "capture" || !Marin.settings().auto) return;
  try {
    const name = file.path.split(/[\\/]/).pop() ?? file.path;
    await send([{ path: file.path, file: name, program: file.program, enrichment: file.enrichment, captioned: null }]);
  } catch (e) {
    Marin.notify(e instanceof Error ? e.message : String(e), "error");
  }
});
