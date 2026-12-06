// Test fixture for the host's isolation: `panic` throws, `spin` loops forever, `hog` grows
// memory until refused, `noop` returns the frame as is. All take rgb8.

import { Plugin } from "marin";

function panic() {
  throw new Error("misbehave: asked to panic");
}

function spin() {
  let x = 0;
  while (true) {
    x = (x + 1) | 0;
  }
}

function hog() {
  const held = [];
  while (true) {
    const chunk = new Uint8Array(16 << 20);
    chunk[0] = 1;
    held.push(chunk);
  }
}

export default class Misbehave extends Plugin {
  onload() {
    const add = (id, name, process) => this.addProcessor({ id, name, format: "rgb8", process });
    add("panic", "Panic", panic);
    add("spin", "Loop forever", spin);
    add("hog", "Eat memory", hog);
    add("noop", "Return the frame unchanged", (frame) => frame);
  }
}
