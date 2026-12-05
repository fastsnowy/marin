// Sends each capture to Eagle (https://eagle.cool) via `/api/item/addFromPath`.

const DEFAULT_URL = "http://localhost:41595/api/item/addFromPath";

let settings = {
  url: DEFAULT_URL,
  token: null,
  folder_id: null,
};

export function configure(raw) {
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

export function send(_id, capture) {
  const body = buildItem(capture, settings.folder_id);
  const url = settings.token ? `${settings.url}?token=${settings.token}` : settings.url;
  const response = marin.http.request({
    method: "POST",
    url,
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (response.status !== 200) {
    throw new Error(`Eagle answered ${response.status}: ${response.text()}`);
  }
  marin.log("info", `sent ${capture.path}`);
}

function buildItem(capture, folderId) {
  const m = capture.meta;
  const base = capture.path.split(/[\\/]/).pop() || capture.path;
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
    path: capture.path,
    name,
    annotation,
    tags,
  };
  if (folderId != null) {
    payload.folderId = folderId;
  }
  return payload;
}
