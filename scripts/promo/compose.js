// Edits the recorded takes into the feature video, at 60 fps. frame('<edit>-<lang>', i) draws one
// frame; edits are full (35 s, with the BGM) and short (the README's silent WebP).
// STAGE.takes holds what record.sh measured: per clip its frame count and marks in seconds.
const c = document.getElementById("c"),
  g = c.getContext("2d"),
  W = 1920,
  H = 1080,
  TAU = Math.PI * 2,
  FPS = 60;
const clamp = (x, a = 0, b = 1) => Math.max(a, Math.min(b, x)),
  mix = (a, b, t) => a + (b - a) * t,
  smooth = (a, b, x) => {
    x = clamp((x - a) / (b - a));
    return x * x * (3 - 2 * x);
  };
const SIZE = {
  live: [1120, 630],
  cap: [1140, 740],
  guide: [1200, 760],
  lib: [1120, 700],
  plugin: [1140, 740],
};
// Pointer clicks: [recording second, x, y].
const {
  live: { rewind, camera },
  cap: { step, slow, burst, save },
  guide: { anime, select, reserve },
  lib: { captures },
  plugin: { panel, drag },
} = STAGE.takes;
const CLICKS = {
  live: [
    [rewind, 69, 601],
    [camera, 962, 601],
  ],
  cap: [[save, 1085, 711]],
  guide: [
    [anime, 104, 60],
    [select, 440, 540],
    [reserve, 1036, 265],
  ],
  lib: [[captures, 214, 22]],
  plugin: [[panel, 1036, 21]],
};
const T = {
  ja: {
    font: '"Hiragino Sans"',
    live: ["ライブ視聴"],
    rewind: ["タイムシフトで巻き戻し"],
    step: ["1 フレーム単位で選んでキャプチャ"],
    save: ["PNG / JPEG で保存・コピー"],
    guide: ["番組表と録画予約", "予約は EPGStation / KonomiTV に登録"],
    lib: ["録画とキャプチャのライブラリ"],
    plugin: ["TSX プラグインで機能を追加"],
    tag: "デスクトップ向け DTV アプリ",
    plat: "macOS  /  Windows",
  },
  en: {
    font: '"Helvetica Neue"',
    live: ["Watch live TV"],
    rewind: ["Rewind with timeshift"],
    step: ["Capture the exact frame"],
    save: ["Save or copy as PNG / JPEG"],
    guide: ["TV guide and recording reservations", "Reserved through EPGStation / KonomiTV"],
    lib: ["Library of recordings and captures"],
    plugin: ["Add features with TSX plugins"],
    tag: "A desktop DTV player for ISDB-T / BS / CS",
    plat: "macOS  /  Windows",
  },
};
// [out start, out end, clip, caption, [[out, recording second]...], [[out, zoom, x, y]...]]; times map linearly between points.
const EDITS = {
  full: {
    len: 35,
    title: [0, 2.5],
    outro: [31.25, 35],
    shots: [
      [
        2.5,
        7.5,
        "live",
        "live",
        [
          [2.5, rewind - 5.85],
          [7.5, rewind - 0.85],
        ],
        [],
      ],
      [
        7.5,
        11.8,
        "live",
        "rewind",
        [
          [7.5, rewind - 0.75],
          [10.7, rewind + 2.25],
          [10.7, camera - 0.37],
          [11.3, camera + 0.23],
          [11.8, camera + 0.33],
        ],
        [
          [7.6, 1, 69, 601],
          [8.1, 1.5, 0, 630],
          [9.4, 1.5, 0, 630],
          [10.2, 1, 560, 630],
        ],
      ],
      [
        11.8,
        18.7,
        "cap",
        "step",
        [
          [11.8, step - 0.8],
          [12.5, step],
          [14.9, slow],
          [17.5, burst],
          [18.7, burst + 1.2],
        ],
        [],
      ],
      [
        18.7,
        20,
        "cap",
        "save",
        [
          [18.7, save - 0.85],
          [20, save + 1.25],
        ],
        [],
      ],
      [
        20,
        25,
        "guide",
        "guide",
        [
          [20, 0.5],
          [21.7, anime - 1.2],
          [22.0, anime - 0.5],
          [25, reserve + 1.65],
        ],
        [],
      ],
      [
        25,
        27.8,
        "lib",
        "lib",
        [
          [25, 0.5],
          [26.3, captures - 0.6],
          [27.8, captures + 1.8],
        ],
        [],
      ],
      [
        27.8,
        31.25,
        "plugin",
        "plugin",
        [
          [27.8, 0.5],
          [31.25, drag + 1.2],
        ],
        [],
      ],
    ],
  },
  short: {
    len: 17.5,
    shots: [
      [
        0,
        2.4,
        "live",
        "live",
        [
          [0, rewind - 3.15],
          [2.4, rewind - 0.75],
        ],
        [],
      ],
      [
        2.4,
        4.4,
        "live",
        "rewind",
        [
          [2.4, rewind - 0.55],
          [3.6, rewind + 1.05],
          [3.6, camera - 0.37],
          [4.4, camera + 0.28],
        ],
        [],
      ],
      [
        4.4,
        9.4,
        "cap",
        "step",
        [
          [4.4, step - 0.7],
          [4.8, step],
          [6.2, slow],
          [8.3, burst],
          [9.4, burst + 1.2],
        ],
        [],
      ],
      [
        9.4,
        10.6,
        "cap",
        "save",
        [
          [9.4, save - 0.75],
          [10.6, save + 1.25],
        ],
        [],
      ],
      [
        10.6,
        13.6,
        "guide",
        "guide",
        [
          [10.6, 0.6],
          [11.5, 2.4],
          [11.5, anime - 0.5],
          [13.6, reserve + 1.65],
        ],
        [],
      ],
      [
        13.6,
        15.2,
        "lib",
        "lib",
        [
          [13.6, 0.9],
          [14.3, captures - 0.4],
          [15.2, captures + 1.6],
        ],
        [],
      ],
      [
        15.2,
        17.5,
        "plugin",
        "plugin",
        [
          [15.2, 0.9],
          [17.5, drag + 1.2],
        ],
        [],
      ],
    ],
  },
};
const pick = (keys, t) => {
  let i = keys.length - 1;
  while (i > 0 && keys[i][0] > t) i--;
  const a = keys[i],
    b = keys[Math.min(i + 1, keys.length - 1)];
  return [a, b, b[0] > a[0] ? clamp((t - a[0]) / (b[0] - a[0])) : 0];
};
const cache = new Map();
function load(src) {
  if (!cache.has(src)) {
    if (cache.size > 12) cache.delete(cache.keys().next().value);
    cache.set(
      src,
      new Promise((r, j) => {
        const im = new Image();
        im.onload = () => r(im);
        im.onerror = () => j(new Error(src));
        im.src = src;
      }),
    );
  }
  return cache.get(src);
}
const recFrame = (clip, s) =>
  load(
    `${STAGE.out}/fr/${clip}/${String(clamp(Math.floor(s * 60 + 1e-6), 0, STAGE.takes[clip].frames - 1) + 1).padStart(5, "0")}.jpg`,
  );
const STARS = [...Array(90)].map((_, i) => [
  (i * 379.7) % W,
  (i * i * 61.3) % 620,
  0.8 + (i % 5) * 0.45,
  i,
]);
function backdrop(t) {
  const q = g.createLinearGradient(0, 0, 0, H);
  [
    [0, "#0b1240"],
    [0.55, "#26357e"],
    [0.85, "#6a63ad"],
    [1, "#d79bb0"],
  ].forEach((s) => {
    q.addColorStop(...s);
  });
  g.fillStyle = q;
  g.fillRect(0, 0, W, H);
  for (const [x, y, r, i] of STARS) {
    g.globalAlpha = 0.35 + 0.3 * Math.sin(t * 1.3 + i);
    g.fillStyle = "#fff";
    g.beginPath();
    g.arc(x, y, r, 0, TAU);
    g.fill();
  }
  g.globalAlpha = 1;
  ["rgba(65,79,158,.75)", "rgba(40,54,120,.85)", "rgba(20,30,82,.95)"].forEach((col, i) => {
    g.beginPath();
    g.moveTo(0, H);
    for (let x = 0; x <= W; x += 16)
      g.lineTo(x, 930 + i * 48 + Math.sin(x / (170 + i * 50) + t * (0.7 + i * 0.15) + i * 2) * 11);
    g.lineTo(W, H);
    g.fillStyle = col;
    g.fill();
  });
}
function caption([line, sub], lang, u, left) {
  const a = Math.min(smooth(0, 0.3, u), smooth(0, 0.2, left)),
    y = 88 + 12 * (1 - smooth(0, 0.35, u));
  g.save();
  g.globalAlpha = a;
  g.textAlign = "center";
  g.shadowColor = "rgba(5,10,40,.6)";
  g.shadowBlur = 18;
  g.font = `700 60px ${T[lang].font}, sans-serif`;
  g.fillStyle = "#fff";
  g.fillText(line, W / 2, sub ? y - 10 : y + 6);
  if (sub) {
    g.font = `500 30px ${T[lang].font}, sans-serif`;
    g.fillStyle = "#ffe08a";
    g.fillText(sub, W / 2, y + 38);
  }
  g.restore();
}
async function windowAt(clip, s, zoom, alpha, dy) {
  const [w, h] = SIZE[clip],
    k = Math.min(900 / h, 1500 / w),
    ww = w * k,
    hh = h * k,
    x = (W - ww) / 2,
    y = 148 + (900 - hh) / 2 + dy,
    im = await recFrame(clip, s);
  g.save();
  g.globalAlpha = alpha;
  g.save();
  g.shadowColor = "rgba(3,6,30,.65)";
  g.shadowBlur = 60;
  g.shadowOffsetY = 22;
  g.fillStyle = "#0b0c10";
  g.beginPath();
  g.roundRect(x, y, ww, hh, 14);
  g.fill();
  g.restore();
  g.beginPath();
  g.roundRect(x, y, ww, hh, 14);
  g.clip();
  const [z, fx, fy] = zoom;
  g.translate(x, y);
  g.scale(k, k);
  g.translate(fx, fy);
  g.scale(z, z);
  g.translate(-fx, -fy);
  g.imageSmoothingQuality = "high";
  g.drawImage(im, 0, 0, w, h);
  // macOS shows a sharing mark over the window buttons while a window is recorded; put the buttons back.
  g.drawImage(im, 6, 27.5 * 2, 144, 12, 3, 3, 72, 25);
  ["#ff5f57", "#febc2e", "#28c840"].forEach((col, i) => {
    g.fillStyle = col;
    g.beginPath();
    g.arc(16 + i * 23, 16, 7, 0, TAU);
    g.fill();
  });
  for (const [ct, cx, cy] of CLICKS[clip]) {
    const u = (s - ct) / 0.55;
    if (u > 0 && u < 1) {
      g.globalAlpha = alpha * (1 - u);
      g.strokeStyle = "#ffe08a";
      g.lineWidth = 3.5;
      g.beginPath();
      g.arc(cx, cy, 8 + 24 * Math.sqrt(u), 0, TAU);
      g.stroke();
      g.globalAlpha = alpha;
    }
  }
  g.restore();
}
async function card(lang, u, left, outro) {
  const icon = await load("../../docs/assets/icon.png"),
    a = Math.min(smooth(0.05, 0.55, u), smooth(0, outro ? 0.5 : 0.3, left)),
    s = mix(0.94, 1, smooth(0, 0.8, u)),
    f = T[lang].font;
  g.save();
  g.globalAlpha = a;
  g.translate(W / 2, outro ? 400 : 480);
  g.scale(s, s);
  g.textAlign = "center";
  g.shadowColor = "rgba(5,10,40,.6)";
  g.shadowBlur = 24;
  g.drawImage(icon, -330, -115, 230, 230);
  g.textAlign = "left";
  g.fillStyle = "#fff";
  g.font = '700 170px "Helvetica Neue", sans-serif';
  g.fillText("marin", -70, 58);
  g.textAlign = "center";
  g.font = `600 50px ${f}, sans-serif`;
  g.fillText(T[lang].tag, 0, 205);
  g.font = '500 36px "Helvetica Neue", sans-serif';
  g.fillStyle = "#ffe08a";
  if (!outro) g.fillText(T[lang].plat, 0, 270);
  if (outro) {
    g.shadowBlur = 0;
    [
      ["macOS", "brew install --cask fastsnowy/tap/marin"],
      ["Windows", "scoop install marin"],
    ].forEach(([os, cmd], i) => {
      const y = 262 + i * 92;
      g.fillStyle = "rgba(8,12,44,.82)";
      g.beginPath();
      g.roundRect(-540, y, 1080, 74, 16);
      g.fill();
      g.textAlign = "left";
      g.font = '600 30px "Helvetica Neue", sans-serif';
      g.fillStyle = "#ffe08a";
      g.fillText(os, -510, y + 48);
      g.font = "500 32px Menlo, monospace";
      g.fillStyle = "#fff";
      g.fillText(cmd, -350, y + 48);
      if (i) {
        g.font = '500 25px "Helvetica Neue", sans-serif';
        g.fillStyle = "#ffe08a";
        g.fillText("bucket: fastsnowy/scoop-bucket", 60, y + 47);
      }
    });
    g.textAlign = "center";
    g.font = '500 34px "Helvetica Neue", sans-serif';
    g.fillStyle = "#fff";
    g.shadowBlur = 24;
    g.fillText("github.com/fastsnowy/marin", 0, 505);
  }
  g.restore();
}
async function draw(name, t) {
  const [edit, lang] = name.split("-"),
    e = EDITS[edit];
  g.setTransform(1, 0, 0, 1, 0, 0);
  g.globalAlpha = 1;
  backdrop(t);
  if (e.title && t < e.title[1]) return card(lang, t, e.title[1] - t, false);
  if (e.outro && t >= e.outro[0]) return card(lang, t - e.outro[0], e.len - t, true);
  const i = e.shots.findIndex((s) => t >= s[0] && t < s[1]),
    sh = e.shots[i < 0 ? e.shots.length - 1 : i],
    [from, to, clip, cap, times, zooms] = sh,
    prev = e.shots[i - 1],
    next = e.shots[i + 1];
  const [p, q, u] = pick(times, t),
    s = mix(p[1], q[1], u),
    zk = zooms.length ? pick(zooms, t) : null,
    zu = zk && smooth(0, 1, zk[2]),
    zoom = zk ? [1, 2, 3].map((n) => mix(zk[0][n], zk[1][n], zu)) : [1, 0, 0];
  const enter = prev?.[2] === clip ? 1 : prev || e.title ? smooth(0, 0.28, t - from) : 1,
    leave = next?.[2] === clip || (!next && !e.outro) ? 1 : smooth(0, 0.16, to - t);
  await windowAt(clip, s, zoom, Math.min(enter, leave), 26 * (1 - enter));
  caption(T[lang][cap], lang, t - from, to - t);
}
window.count = (name) => Math.round(EDITS[name.split("-")[0]].len * FPS);
window.frame = async (name, i) => {
  await draw(name, i / FPS);
  return c.toDataURL("image/jpeg", 0.96);
};
