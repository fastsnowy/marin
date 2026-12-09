import { Marin } from "@marin/host";

let mode = "copy";
Marin.on("mode", (m) => (mode = String(m)));

// A delogo-like blend: a 320x120 logo box at the top right of the luma plane, each pixel mixed
// with the mean of the box's left and right edges.
function delogo(y: Uint8Array, w: number) {
  const x0 = w - 360, y0 = 40, bw = 320, bh = 120;
  for (let j = y0; j < y0 + bh; j++) {
    const row = j * w;
    const l = y[row + x0 - 1], r = y[row + x0 + bw];
    for (let i = 0; i < bw; i++) {
      const t = i / bw;
      y[row + x0 + i] = (l * (1 - t) + r * t) | 0;
    }
  }
}

Marin.provideFrameProcessor((frame, width, height) => {
  if (mode === "invert") {
    const n = width * height;
    for (let i = 0; i < n; i++) frame[i] = 255 - frame[i];
  } else if (mode === "delogo") {
    delogo(frame, width);
  }
  return frame;
});
