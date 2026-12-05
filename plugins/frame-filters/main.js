// Two processors whose effect is easy to check:
// - `invert` (rgb8): every byte becomes 255 - byte.
// - `blank-rect` (yuv420p): paints a rectangle black (delogo stand-in).

const DEFAULT_RECT = [1200, 40, 200, 100];
let rect = DEFAULT_RECT;

export function configure(settings) {
  if (settings.rect !== undefined) {
    if (
      !Array.isArray(settings.rect) ||
      settings.rect.length !== 4 ||
      !settings.rect.every((n) => typeof n === "number" && Number.isFinite(n) && n >= 0)
    ) {
      throw new Error("settings.rect must be [x, y, width, height]");
    }
    rect = settings.rect.map((n) => Math.trunc(n));
  } else {
    rect = DEFAULT_RECT;
  }
}

export function accepts(id) {
  if (id === "invert") return ["rgb8"];
  if (id === "blank-rect") return ["yuv420p"];
  return [];
}

export function process(id, frame) {
  if (id === "invert" && frame.format === "rgb8") {
    const data = frame.planes[0].data;
    for (let i = 0; i < data.length; i++) {
      data[i] = 255 - data[i];
    }
    return frame;
  }
  if (id === "blank-rect" && frame.format === "yuv420p") {
    blank(frame, rect);
    return frame;
  }
  throw new Error(`${id} does not take ${frame.format}`);
}

function blank(frame, [x, y, w, h]) {
  const x0 = x;
  const y0 = y;
  const x1 = Math.min(x + w, frame.width);
  const y1 = Math.min(y + h, frame.height);
  for (let i = 0; i < frame.planes.length; i++) {
    const plane = frame.planes[i];
    const value = i === 0 ? 16 : 128;
    const shift = i === 0 ? 0 : 1;
    const cx0 = x0 >> shift;
    const cx1 = (x1 + shift) >> shift;
    const cy0 = y0 >> shift;
    const cy1 = (y1 + shift) >> shift;
    const stride = plane.stride;
    for (let row = cy0; row < cy1; row++) {
      plane.data.fill(value, row * stride + cx0, row * stride + cx1);
    }
  }
}
