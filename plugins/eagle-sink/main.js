// Sends each capture to Eagle (https://eagle.cool) via `/api/item/addFromPath`.

import { Plugin } from "marin";

const DEFAULT_URL = "http://localhost:41595/api/item/addFromPath";

let settings = {
  url: DEFAULT_URL,
  token: null,
  folder_id: null,
};

function configure(raw) {
  const allowed = new Set(["url", "token", "folder_id"]);
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) {
      throw new Error(`settings: unknown field \`${key}\``);
    }
  }
  settings = {
    url: typeof raw.url === "string" ? raw.url : DEFAULT_URL,
    token: typeof raw.token === "string" && raw.token.length > 0 ? raw.token : null,
    folder_id: typeof raw.folder_id === "string" && raw.folder_id.length > 0 ? raw.folder_id : null,
  };
}

async function send(capture) {
  const body = buildItem(capture, settings.folder_id);
  const url = buildUrl(settings.url, settings.token);
  const response = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json; charset=utf-8" },
    body: JSON.stringify(body),
  });
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`Eagle answered ${response.status}: ${text}`);
  }
  if (text.trim().length > 0) {
    let parsed;
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = null;
    }
    if (parsed && typeof parsed === "object" && parsed.status === "error") {
      const detail = parsed.message || parsed.data || text;
      throw new Error(`Eagle error: ${typeof detail === "string" ? detail : JSON.stringify(detail)}`);
    }
  }
  marin.log("info", `sent ${body.path}`);
}

function buildUrl(baseUrl, token) {
  if (!token) return baseUrl;
  const url = new URL(baseUrl);
  url.searchParams.set("token", token);
  return url.href;
}

function normalizePath(rawPath) {
  let p = String(rawPath);
  if (p.startsWith("\\\\?\\UNC\\")) {
    p = "\\\\" + p.slice(8);
  } else if (p.startsWith("\\\\?\\")) {
    p = p.slice(4);
  }
  // Eagle's HTTP API on Windows works cleanly with forward slashes on drive paths (`C:/...`),
  // avoiding backslash interpretation issues while keeping UNC (`\\server\share`) intact.
  if (marin.app.platform === "windows" && /^[A-Za-z]:\\/.test(p)) {
    p = p.replace(/\\/g, "/");
  }
  return p;
}

function buildItem(capture, folderId) {
  const m = capture.meta;
  const normalizedPath = normalizePath(capture.path);
  const base = normalizedPath.split(/[\\/]/).pop() || normalizedPath;
  const dot = base.lastIndexOf(".");
  const name = dot > 0 ? base.slice(0, dot) : base;

  const tags = [...m.tags];
  if (m.work) tags.push(m.work);

  const annotation = [
    m.program,
    m.episode ? `episode ${m.episode}` : null,
    m.service,
    m.broadcastTime,
  ]
    .filter((v) => v != null && v.length > 0)
    .join("\n");

  const payload = {
    path: normalizedPath,
    name,
    annotation,
    tags,
  };
  if (folderId != null) {
    payload.folderId = folderId;
  }
  return payload;
}

export default class EagleSink extends Plugin {
  onload() {
    configure(this.settings);
    this.addSink({
      id: "add-from-path",
      name: "Eagleに送信",
      description: "保存したキャプチャをEagleに追加します",
      send,
    });
  }

  onSettingsChange(raw) {
    configure(raw);
  }
}
