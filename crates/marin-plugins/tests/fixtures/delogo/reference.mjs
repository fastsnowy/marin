// Writes the delogo reference: a 256x144 yuv420p frame (input.yuv) and what plugins/lgd-delogo's
// JS made of it with test.lgd (expected.yuv). Run once from the repository root, then commit both:
//   python3 scripts/tools/make-test-logo.py crates/marin-plugins/tests/fixtures/delogo/test.lgd \
//     --x 201 --y 10 --width 61 --height 37 --tint
//   node crates/marin-plugins/tests/fixtures/delogo/reference.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const W = 256;
const H = 144;
// Must match the Rust test's parameters.
const SETTINGS = { logo_index: 0, strength: 80, offset_x: -2, offset_y: 3 };

const source = readFileSync(join(here, "../../../../../plugins/lgd-delogo/main.js"), "utf8").replace(
  'import { Plugin } from "marin";',
  "class Plugin { constructor(settings) { this.settings = settings; } addProcessor(p) { this.processor = p; } }",
);
const module = join(here, "../../../../../target/lgd-delogo-reference.mjs");
writeFileSync(module, source);
const { default: LgdDelogo } = await import(pathToFileURL(module));

let seed = 1;
const next = () => (seed = (seed * 1103515245 + 12345) % 2147483648) >> 16;
const y = Uint8Array.from({ length: W * H }, (_, i) => (((i % W) + (i / W) * 2) % 220) + 16 + (next() % 8));
const u = Uint8Array.from({ length: (W * H) / 4 }, () => 16 + (next() % 225));
const v = Uint8Array.from({ length: (W * H) / 4 }, () => 16 + (next() % 225));
writeFileSync(join(here, "input.yuv"), Buffer.concat([y, u, v]));

const lgd = readFileSync(join(here, "test.lgd")).toString("base64");
const plugin = new LgdDelogo({ ...SETTINGS, lgd_base64: lgd });
plugin.onload();
const frame = {
  format: "yuv420p",
  width: W,
  height: H,
  planes: [
    { data: y, stride: W },
    { data: u, stride: W / 2 },
    { data: v, stride: W / 2 },
  ],
};
plugin.processor.process(frame);
writeFileSync(join(here, "expected.yuv"), Buffer.concat([y, u, v]));
console.log("wrote input.yuv and expected.yuv");
