// Sample overlay plugin: shows the current service, program name, and elapsed playback
// time (`mm:ss`) in a configurable corner badge.

const ACCENT_RGBA = 0x3db2ffff;
const VALID_CORNERS = new Set(["top-left", "top-right", "bottom-left", "bottom-right"]);

let settings = {
  corner: "top-right",
  show_elapsed: true,
};

export function configure(raw) {
  const allowed = new Set(["corner", "show_elapsed"]);
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) {
      throw new Error(`settings: unknown field \`${key}\``);
    }
  }
  const corner = typeof raw.corner === "string" ? raw.corner.trim() : "top-right";
  if (!VALID_CORNERS.has(corner)) {
    throw new Error(
      `invalid corner ${JSON.stringify(corner)} (expected top-left, top-right, bottom-left, or bottom-right)`,
    );
  }
  const showElapsed = typeof raw.show_elapsed === "boolean" ? raw.show_elapsed : true;
  settings = { corner, show_elapsed: showElapsed };
}

export function render(id, program, elapsedMs) {
  if (id !== "hud") {
    throw new Error(`unknown extension ${JSON.stringify(id)}`);
  }
  const elapsed = settings.show_elapsed ? formatElapsed(elapsedMs) : null;
  const name = nonEmpty(program.name);
  const service = nonEmpty(program.service);

  let text;
  let subtext = null;
  if (name && service && elapsed) {
    text = name;
    subtext = `${service} · ${elapsed}`;
  } else if (name && service) {
    text = name;
    subtext = service;
  } else if (name && elapsed) {
    text = name;
    subtext = elapsed;
  } else if (name) {
    text = name;
  } else if (service && elapsed) {
    text = service;
    subtext = elapsed;
  } else if (service) {
    text = service;
  } else if (elapsed) {
    text = elapsed;
  } else {
    return [];
  }

  return [
    {
      corner: settings.corner,
      text,
      subtext,
      accentRgba: ACCENT_RGBA,
    },
  ];
}

function nonEmpty(s) {
  if (typeof s !== "string") return null;
  const t = s.trim();
  return t.length > 0 ? t : null;
}

function formatElapsed(elapsedMs) {
  const totalSecs = Math.floor(elapsedMs / 1000);
  const mins = Math.floor(totalSecs / 60);
  const secs = totalSecs % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}
