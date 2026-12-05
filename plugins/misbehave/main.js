// Test fixture for the host's isolation: `panic` throws, `spin` loops forever, `hog` grows
// memory until refused, `noop` returns the frame as is. All take rgb8.

export function accepts(_id) {
  return ["rgb8"];
}

export function process(id, frame) {
  if (id === "panic") {
    throw new Error("misbehave: asked to panic");
  }
  if (id === "spin") {
    let x = 0;
    while (true) {
      x = (x + 1) | 0;
    }
  }
  if (id === "hog") {
    const held = [];
    while (true) {
      const chunk = new Uint8Array(16 << 20);
      chunk[0] = 1;
      held.push(chunk);
    }
  }
  return frame;
}
