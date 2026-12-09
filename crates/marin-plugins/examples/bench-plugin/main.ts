import { Marin } from "@marin/host";

// A delogo-like blend over a 320x120 logo box at the top right of a 1440x1080 frame: the region
// is the box plus one column on each side, and each pixel is mixed from those two edge columns.
const box = { x: 1440 - 362, y: 40, width: 322, height: 120 };

Marin.provideRegionProcessor(box, (frame, width, height) => {
  for (let j = 0; j < height; j++) {
    const row = j * width;
    const l = frame[row], r = frame[row + width - 1];
    for (let i = 1; i < width - 1; i++) {
      const t = i / (width - 1);
      frame[row + i] = (l * (1 - t) + r * t) | 0;
    }
  }
  return frame;
});
