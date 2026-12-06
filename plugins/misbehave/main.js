// Test fixture for the host's isolation: `panic` throws, `spin` loops forever, `hog` grows
// memory until refused, `noop` returns the frame as is. All take rgb8.

const accepts = () => ["rgb8"];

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

export default {
  processors: {
    panic: { accepts, process: panic },
    spin: { accepts, process: spin },
    hog: { accepts, process: hog },
    noop: { accepts, process: (frame) => frame },
  },
};
