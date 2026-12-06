// AviUtl `.lgd` (ver 0.1) / `.lgd2` (ver 0.2) transparent logo removal processor.
// Operates on `yuv420p` frames using inverse alpha-blending in AviUtl's YC48 color space.

import { Plugin } from "marin";

const MAGIC_V1 = "<Logo Data File ver 0.1>";
const MAGIC_V2 = "<Logo Data File ver 0.2>";
const FILE_HEADER_LEN = 36;
const NAME_LEN_V1 = 32;
const NAME_LEN_V2 = 256;
const PIXEL_BYTES = 12; // 6 x i16
const LOGO_MAX_DP = 1000.0;
const MAX_EFFECTIVE_DP = LOGO_MAX_DP - 1.0;

let config = {
  logo: null,
  strength: 1.0,
  offsetX: 0,
  offsetY: 0,
};

function configure(raw) {
  const allowed = new Set(["lgd_base64", "logo_index", "strength", "offset_x", "offset_y"]);
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) {
      throw new Error(`settings: unknown field \`${key}\``);
    }
  }
  const lgdBase64 = typeof raw.lgd_base64 === "string" ? raw.lgd_base64.trim() : "";
  const logoIndex = typeof raw.logo_index === "number" ? Math.trunc(raw.logo_index) : 0;
  const rawStrength = typeof raw.strength === "number" ? Math.trunc(raw.strength) : 100;
  const strength = Math.max(0, Math.min(100, rawStrength)) / 100.0;
  const offsetX = typeof raw.offset_x === "number" ? Math.trunc(raw.offset_x) : 0;
  const offsetY = typeof raw.offset_y === "number" ? Math.trunc(raw.offset_y) : 0;

  let logo = null;
  if (lgdBase64.length > 0) {
    const bytes = decodeBase64ToBytes(lgdBase64);
    logo = parseLgd(bytes, logoIndex);
  }
  config = { logo, strength, offsetX, offsetY };
}

function process(frame) {
  if (frame.format !== "yuv420p") {
    throw new Error(`lgd-delogo requires yuv420p, got ${frame.format}`);
  }
  if (frame.planes.length !== 3) {
    throw new Error(`yuv420p frame must have 3 planes, got ${frame.planes.length}`);
  }
  const { logo, strength, offsetX, offsetY } = config;
  if (!logo || strength <= 0 || logo.w === 0 || logo.h === 0) {
    return frame;
  }

  const width = frame.width;
  const height = frame.height;
  const originX = logo.x + offsetX;
  const originY = logo.y + offsetY;
  const pixels = logo.pixels; // Int16Array of length w * h * 6

  // 1. Luma (Y) plane at full resolution.
  {
    const yPlane = frame.planes[0];
    const yData = yPlane.data;
    const stride = yPlane.stride;
    const rowStart = Math.max(0, originY);
    const rowEnd = Math.max(0, Math.min(height, originY + logo.h));
    const colStart = Math.max(0, originX);
    const colEnd = Math.max(0, Math.min(width, originX + logo.w));

    for (let fy = rowStart; fy < rowEnd; fy++) {
      const rowOffset = fy * stride;
      if (rowOffset + colEnd > yData.length) break;
      const ly = fy - originY;
      const logoRow = ly * logo.w;
      for (let fx = colStart; fx < colEnd; fx++) {
        const lx = fx - originX;
        const pIdx = (logoRow + lx) * 6;
        const dpY = pixels[pIdx];
        const effDp = Math.min(dpY * strength, MAX_EFFECTIVE_DP);
        if (effDp > 0) {
          const outYc = y8ToYc48(yData[rowOffset + fx]);
          const origYc = (outYc * LOGO_MAX_DP - pixels[pIdx + 1] * effDp) / (LOGO_MAX_DP - effDp);
          yData[rowOffset + fx] = yc48ToY8(origYc);
        }
      }
    }
  }

  // 2. Chroma (U = Cb, V = Cr) planes at half resolution (2x2 luma block per chroma sample).
  const chromaW = width >> 1;
  const chromaH = height >> 1;
  const cRowStart = Math.max(0, originY) >> 1;
  const cRowEnd = Math.min(chromaH, Math.ceil(Math.max(0, Math.min(height, originY + logo.h)) / 2));
  const cColStart = Math.max(0, originX) >> 1;
  const cColEnd = Math.min(chromaW, Math.ceil(Math.max(0, Math.min(width, originX + logo.w)) / 2));

  const uPlane = frame.planes[1];
  const vPlane = frame.planes[2];
  const uData = uPlane.data;
  const vData = vPlane.data;
  const uStride = uPlane.stride;
  const vStride = vPlane.stride;

  for (let cy = cRowStart; cy < cRowEnd; cy++) {
    const uRow = cy * uStride;
    const vRow = cy * vStride;
    if (uRow + cColEnd > uData.length || vRow + cColEnd > vData.length) break;

    for (let cx = cColStart; cx < cColEnd; cx++) {
      let sumDpCb = 0;
      let sumCbWeighted = 0;
      let sumDpCr = 0;
      let sumCrWeighted = 0;

      for (let dy = 0; dy < 2; dy++) {
        const ly = cy * 2 + dy - originY;
        if (ly < 0 || ly >= logo.h) continue;
        const logoRow = ly * logo.w;
        for (let dx = 0; dx < 2; dx++) {
          const lx = cx * 2 + dx - originX;
          if (lx < 0 || lx >= logo.w) continue;
          const pIdx = (logoRow + lx) * 6;
          const dpCb = pixels[pIdx + 2];
          if (dpCb > 0) {
            sumDpCb += dpCb;
            sumCbWeighted += dpCb * pixels[pIdx + 3];
          }
          const dpCr = pixels[pIdx + 4];
          if (dpCr > 0) {
            sumDpCr += dpCr;
            sumCrWeighted += dpCr * pixels[pIdx + 5];
          }
        }
      }

      if (sumDpCb > 0) {
        const avgCb = sumCbWeighted / sumDpCb;
        const effDp = Math.min(sumDpCb * 0.25 * strength, MAX_EFFECTIVE_DP);
        const outYc = c8ToYc48(uData[uRow + cx]);
        const origYc = (outYc * LOGO_MAX_DP - avgCb * effDp) / (LOGO_MAX_DP - effDp);
        uData[uRow + cx] = yc48ToC8(origYc);
      }

      if (sumDpCr > 0) {
        const avgCr = sumCrWeighted / sumDpCr;
        const effDp = Math.min(sumDpCr * 0.25 * strength, MAX_EFFECTIVE_DP);
        const outYc = c8ToYc48(vData[vRow + cx]);
        const origYc = (outYc * LOGO_MAX_DP - avgCr * effDp) / (LOGO_MAX_DP - effDp);
        vData[vRow + cx] = yc48ToC8(origYc);
      }
    }
  }

  return frame;
}

function y8ToYc48(y) {
  return (y - 16.0) * (4096.0 / 219.0);
}

function yc48ToY8(yc) {
  const v = Math.round(yc * (219.0 / 4096.0) + 16.0);
  return v < 16 ? 16 : v > 235 ? 235 : v;
}

function c8ToYc48(c) {
  return (c - 128.0) * (4096.0 / 224.0);
}

function yc48ToC8(yc) {
  const v = Math.round(yc * (224.0 / 4096.0) + 128.0);
  return v < 16 ? 16 : v > 240 ? 240 : v;
}

function decodeBase64ToBytes(b64) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    bytes[i] = bin.charCodeAt(i);
  }
  return bytes;
}

function parseLgd(data, logoIndex) {
  if (data.length < FILE_HEADER_LEN) {
    throw new Error("lgd: file shorter than 36-byte header");
  }
  const magic = new TextDecoder().decode(data.subarray(0, 24));
  let trailingZero = true;
  for (let i = 24; i < 32; i++) {
    if (data[i] !== 0) {
      trailingZero = false;
      break;
    }
  }

  let nameLen;
  if (magic === MAGIC_V1 && trailingZero) {
    nameLen = NAME_LEN_V1;
  } else if (magic === MAGIC_V2 && trailingZero) {
    nameLen = NAME_LEN_V2;
  } else {
    throw new Error("lgd: unrecognized magic header (expected ver 0.1 or ver 0.2)");
  }

  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const logoNum = view.getUint32(32, false); // big-endian
  if (logoNum === 0) {
    throw new Error("lgd: file contains 0 logos");
  }
  if (logoIndex < 0 || logoIndex >= logoNum) {
    throw new Error(`lgd: logo_index ${logoIndex} out of range (file has ${logoNum} logos)`);
  }

  const headerLen = nameLen + 16;
  let offset = FILE_HEADER_LEN;

  for (let idx = 0; idx <= logoIndex; idx++) {
    const headerEnd = offset + headerLen;
    if (headerEnd > data.length) {
      throw new Error(`lgd: truncated header at logo ${idx}`);
    }
    const metaOff = offset + nameLen;
    const x = view.getInt16(metaOff, true);
    const y = view.getInt16(metaOff + 2, true);
    // AviUtl LOGO_HEADER stores height (h) before width (w).
    const h = view.getInt16(metaOff + 4, true);
    const w = view.getInt16(metaOff + 6, true);
    if (w < 0 || h < 0) {
      throw new Error(`lgd: negative dimensions (${w}x${h}) at logo ${idx}`);
    }
    const pixelCount = w * h;
    const pixelsEnd = headerEnd + pixelCount * PIXEL_BYTES;
    if (pixelsEnd > data.length) {
      throw new Error(`lgd: truncated pixel data at logo ${idx}`);
    }

    if (idx === logoIndex) {
      const pixels = new Int16Array(pixelCount * 6);
      let pos = headerEnd;
      for (let i = 0; i < pixelCount * 6; i++) {
        pixels[i] = view.getInt16(pos, true);
        pos += 2;
      }
      return { x, y, w, h, pixels };
    }
    offset = pixelsEnd;
  }

  throw new Error("lgd: failed to read logo");
}

export default class LgdDelogo extends Plugin {
  onload() {
    configure(this.settings);
    this.addProcessor({ id: "delogo", name: "AviUtl .lgd 透過ロゴ除去", format: "yuv420p", process });
  }

  onSettingsChange(raw) {
    configure(raw);
  }
}
