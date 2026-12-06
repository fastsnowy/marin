//! Test-only plugins written into a test's temporary plugins folder. They cover the worlds no
//! bundled plugin in plugins/ exercises offline: a processor pair (rgb8 and yuv420p), an
//! offline enricher and an overlay.
//!
//! Shared by crates/marin-plugin-host/tests/examples.rs, crates/marin-capture/tests/plugins.rs
//! and crates/marin-plugin-host/examples/measure.rs through `#[path]`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// A folder plugin: its folder name, `manifest.json` and `main.js`.
pub struct Fixture {
    pub name: &'static str,
    pub manifest: &'static str,
    pub main: &'static str,
}

impl Fixture {
    /// Writes `<plugins_dir>/<name>/{manifest.json, main.js}`, with `manifest.json` passed
    /// through `edit` first, and returns the folder.
    pub fn write_with(&self, plugins_dir: &Path, edit: impl Fn(String) -> String) -> PathBuf {
        let dir = plugins_dir.join(self.name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.json"), edit(self.manifest.to_owned())).unwrap();
        std::fs::write(dir.join("main.js"), self.main).unwrap();
        dir
    }

    pub fn write(&self, plugins_dir: &Path) -> PathBuf {
        self.write_with(plugins_dir, |t| t)
    }
}

pub const ALL: [&Fixture; 3] = [&FRAME_FILTERS, &EPISODE, &HUD];

pub fn by_name(name: &str) -> Option<&'static Fixture> {
    ALL.into_iter().find(|f| f.name == name)
}

/// `invert` (rgb8): every byte becomes 255 - byte. `blank-rect` (yuv420p): paints
/// `settings.rect` (default `[1200, 40, 200, 100]`) black.
pub const FRAME_FILTERS: Fixture = Fixture {
    name: "frame-filters",
    manifest: r#"{
  "id": "dev.marin.test.frame-filters",
  "name": "Frame filters (test)",
  "version": "0.1.0",
  "minAppVersion": "0.1.0",
  "permissions": {}
}
"#,
    main: r#"import { Plugin } from "marin";

const DEFAULT_RECT = [1200, 40, 200, 100];
let rect = DEFAULT_RECT;

function configure(settings) {
  if (settings.rect === undefined) {
    rect = DEFAULT_RECT;
    return;
  }
  const ok = Array.isArray(settings.rect) && settings.rect.length === 4 &&
    settings.rect.every((n) => typeof n === "number" && Number.isFinite(n) && n >= 0);
  if (!ok) throw new Error("settings.rect must be [x, y, width, height]");
  rect = settings.rect.map((n) => Math.trunc(n));
}

const invert = {
  process(frame) {
    const data = frame.planes[0].data;
    for (let i = 0; i < data.length; i++) data[i] = 255 - data[i];
    return frame;
  },
};

const blankRect = {
  process(frame) {
    const [x, y, w, h] = rect;
    const x1 = Math.min(x + w, frame.width);
    const y1 = Math.min(y + h, frame.height);
    for (let i = 0; i < frame.planes.length; i++) {
      const plane = frame.planes[i];
      const value = i === 0 ? 16 : 128;
      const s = i === 0 ? 0 : 1;
      for (let row = y >> s; row < (y1 + s) >> s; row++) {
        const start = row * plane.stride;
        plane.data.fill(value, start + (x >> s), start + ((x1 + s) >> s));
      }
    }
    return frame;
  },
};

export default class FrameFilters extends Plugin {
  onload() {
    configure(this.settings);
    this.addProcessor({ id: "invert", name: "Invert colours (RGB)", format: "rgb8", process: invert.process });
    this.addProcessor({ id: "blank-rect", name: "Blank a rectangle (YUV)", format: "yuv420p", process: blankRect.process });
  }

  onSettingsChange(settings) {
    configure(settings);
  }
}
"#,
};

/// Reads work, episode and 新/終/再 tags from names such as `[新]作品 #1` and `作品 第９話`.
pub const EPISODE: Fixture = Fixture {
    name: "episode",
    manifest: r#"{
  "id": "dev.marin.test.episode",
  "name": "Episode from program name (test)",
  "version": "0.1.0",
  "minAppVersion": "0.1.0",
  "permissions": { "program": true }
}
"#,
    main: r#"import { Plugin } from "marin";

const MARKER_RE = /[\[【]([^\]】]{1,3})[\]】]/g;
const EPISODE_RE = /(?:#|＃)\s*([0-9]+(?:\.[0-9]+)?)|第\s*([0-9]+)\s*[話回]/;
const MARKER_TAGS = { "新": "新番組", "終": "最終回", "再": "再放送" };

function enrich(program) {
  if (!program.name) return { work: null, episode: null, tags: [] };
  const name = program.name.replace(/[０-９]/g, (ch) =>
    String.fromCharCode(ch.charCodeAt(0) - 0xff10 + 0x30));
  const tags = [];
  for (const m of name.matchAll(MARKER_RE)) {
    if (MARKER_TAGS[m[1]]) tags.push(MARKER_TAGS[m[1]]);
  }
  const clean = name.replace(MARKER_RE, "");
  const ep = EPISODE_RE.exec(clean);
  if (!ep) return { work: null, episode: null, tags };
  const work = clean.slice(0, ep.index).replace(/^[\s　]+|[\s　]+$/g, "");
  return { work: work.length > 0 ? work : null, episode: ep[1] ?? ep[2] ?? null, tags };
}

export default class Episode extends Plugin {
  onload() {
    this.addEnricher({ id: "episode", name: "Work and episode", enrich });
  }
}
"#,
};

/// A corner badge with the program name, service and playback position `mm:ss`. Settings:
/// `corner` (default `top-right`) and `show_elapsed` (default true).
pub const HUD: Fixture = Fixture {
    name: "hud",
    manifest: r#"{
  "id": "dev.marin.test.hud",
  "name": "HUD (test)",
  "version": "0.1.0",
  "minAppVersion": "0.1.0",
  "permissions": { "program": true }
}
"#,
    main: r#"import { Plugin } from "marin";

const CORNERS = ["top-left", "top-right", "bottom-left", "bottom-right"];
let corner = "top-right";
let showElapsed = true;

function configure(raw) {
  const c = typeof raw.corner === "string" ? raw.corner : "top-right";
  if (!CORNERS.includes(c)) throw new Error(`invalid corner ${JSON.stringify(c)}`);
  corner = c;
  showElapsed = typeof raw.show_elapsed === "boolean" ? raw.show_elapsed : true;
}

function nonEmpty(s) {
  return typeof s === "string" && s.trim().length > 0 ? s.trim() : null;
}

function render(ctx) {
  if (ctx.extensionId !== "hud") throw new Error(`unknown extension ${ctx.extensionId}`);
  const program = ctx.program ?? {};
  const secs = Math.floor((ctx.playback.positionMs ?? 0) / 1000);
  const pad = (n) => String(n).padStart(2, "0");
  const elapsed = showElapsed ? `${pad(Math.floor(secs / 60))}:${pad(secs % 60)}` : null;
  const parts = [nonEmpty(program.name), nonEmpty(program.service), elapsed].filter((p) => p);
  if (parts.length === 0) return [];
  const [text, ...rest] = parts;
  return [{
    corner,
    text,
    subtext: rest.length > 0 ? rest.join(" · ") : null,
    accentRgba: 0x3db2ffff,
  }];
}

export default class Hud extends Plugin {
  onload() {
    configure(this.settings);
    this.addOverlay({ id: "hud", name: "Program badge", render });
  }

  onSettingsChange(raw) {
    configure(raw);
  }
}
"#,
};
