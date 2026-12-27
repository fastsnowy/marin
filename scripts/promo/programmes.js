// The fictional programmes marin plays in the feature video, drawn field by field at 59.94 Hz.
// The burst of the shooting star lasts one field, so only frame stepping can stop on it.
// frame(show, i) and count(show) are called by render.mjs.
const c = document.getElementById("c"),
  g = c.getContext("2d");
const W = 1920,
  H = 1080,
  TAU = Math.PI * 2,
  HZ = 730;
const clamp = (x, a = 0, b = 1) => Math.max(a, Math.min(b, x));
const smooth = (a, b, x) => {
  x = clamp((x - a) / (b - a));
  return x * x * (3 - 2 * x);
};
const mix = (a, b, t) => a + (b - a) * t;
function rng(s) {
  return () => {
    s = (Math.imul(s ^ (s >>> 15), 2246822519) + 0x9e3779b9) | 0;
    return (s >>> 0) / 4294967296;
  };
}
const R = rng(7);
const STARS = [...Array(190)].map(() => ({
  x: R() * W,
  y: R() ** 1.3 * 640,
  r: 0.8 + R() * R() * 2.6,
  p: R() * TAU,
  s: 1 + R() * 2.5,
}));
const FONT = '"Hiragino Maru Gothic ProN","Hiragino Sans",sans-serif';

const END = 8.1,
  STAR_T = 4.0,
  FIELD = 1001 / 60000,
  PEAK = 11,
  LIFE = 17;
const path = (pts, close = true) => {
  g.beginPath();
  pts.forEach((p, i) => {
    if (p.length === 6) g.bezierCurveTo(...p);
    else if (p.length === 4) g.quadraticCurveTo(...p);
    else if (i) g.lineTo(...p);
    else g.moveTo(...p);
  });
  if (close) g.closePath();
};
const fill = (col) => {
  g.fillStyle = col;
  g.fill();
};
const circle = (x, y, r, col) => {
  g.beginPath();
  g.arc(x, y, r, 0, TAU);
  fill(col);
};
const ell = (x, y, rx, ry, col, rot = 0) => {
  g.beginPath();
  g.ellipse(x, y, rx, ry, rot, 0, TAU);
  fill(col);
};
function glow(x, y, r, rgb, a) {
  const q = g.createRadialGradient(x, y, 0, x, y, r);
  q.addColorStop(0, `rgba(${rgb},${a})`);
  q.addColorStop(0.4, `rgba(${rgb},${a * 0.35})`);
  q.addColorStop(1, `rgba(${rgb},0)`);
  g.fillStyle = q;
  g.fillRect(x - r, y - r, 2 * r, 2 * r);
}
function sparkle(x, y, r, col, rot = 0) {
  g.save();
  g.translate(x, y);
  g.rotate(rot);
  g.beginPath();
  for (let i = 0; i < 4; i++) {
    const a = (i * TAU) / 4;
    g.lineTo(Math.cos(a) * r, Math.sin(a) * r);
    g.quadraticCurveTo(0, 0, Math.cos(a + TAU / 4) * r, Math.sin(a + TAU / 4) * r);
  }
  fill(col);
  g.restore();
}

function sky(t, horizon) {
  const q = g.createLinearGradient(0, 0, 0, horizon);
  [
    [0, "#0a1036"],
    [0.45, "#1c2b6e"],
    [0.78, "#4a56a6"],
    [0.93, "#a386bd"],
    [1, "#f3b3a6"],
  ].forEach((s) => {
    q.addColorStop(...s);
  });
  g.fillStyle = q;
  g.fillRect(-200, -200, W + 400, horizon + 200);
  for (const s of STARS) {
    const tw = 0.55 + 0.45 * Math.sin(t * s.s + s.p);
    g.globalAlpha = tw * clamp((horizon * 0.93 - s.y) / 200);
    s.r > 2.6 ? sparkle(s.x, s.y, s.r * 3.2, "#fff6d8") : circle(s.x, s.y, s.r, "#fff");
  }
  g.globalAlpha = 1;
}
function cloud(x, y, s, col) {
  g.save();
  g.translate(x, y);
  g.scale(s, s);
  g.beginPath();
  [
    [-150, 0, 46],
    [-90, -28, 58],
    [-10, -52, 76],
    [80, -26, 60],
    [150, 0, 44],
  ].forEach(([a, b, r]) => {
    g.moveTo(a + r, b);
    g.arc(a, b, r, 0, TAU);
  });
  g.rect(-150, -4, 300, 50);
  fill(col);
  g.restore();
}

// Star position in fields since STAR_T; the burst belongs to field PEAK alone.
const starPos = (k) => {
  const u = clamp(k / LIFE);
  return [mix(1400, 470, u), mix(30, 590, u)];
};
function shootingStar(t) {
  const k = Math.round((t - STAR_T) / FIELD);
  if (k < 0 || k > LIFE + 16) return;
  const head = starPos(k),
    tail = starPos(k - 9),
    fade = k <= LIFE ? 1 : 1 - (k - LIFE) / 16,
    w = k <= LIFE ? 9 : 9 * fade;
  const tl = k <= LIFE ? tail : starPos(mix(LIFE - 9, LIFE, 1 - fade * 0.9)),
    dx = head[0] - tl[0],
    dy = head[1] - tl[1],
    L = Math.hypot(dx, dy) || 1,
    nx = (-dy / L) * w,
    ny = (dx / L) * w;
  if (L > 4) {
    const q = g.createLinearGradient(...tl, ...head);
    q.addColorStop(0, "rgba(150,200,255,0)");
    q.addColorStop(0.6, `rgba(190,225,255,${0.6 * fade})`);
    q.addColorStop(1, `rgba(255,255,255,${fade})`);
    path([tl, [head[0] + nx, head[1] + ny], [head[0] - nx, head[1] - ny]]);
    fill(q);
  }
  if (k <= LIFE) {
    glow(...head, 90, "190,225,255", 0.8);
    circle(...head, 10, "#fff");
  }
  for (let i = 0; i < 9; i++) {
    const kk = 2 + i * 1.7,
      age = k - kk;
    if (age < 0 || age > 18) continue;
    const p = starPos(kk);
    g.globalAlpha = 1 - age / 18;
    sparkle(
      p[0] + Math.sin(i * 9) * 26,
      p[1] + age * 2.4 + Math.cos(i * 7) * 20,
      12,
      i % 2 ? "#ffe9a8" : "#c9ecff",
    );
    g.globalAlpha = 1;
  }
  const d = Math.abs(k - PEAK);
  if (d === 0) {
    glow(...head, 620, "200,230,255", 0.95);
    sparkle(...head, 330, "#fff");
    sparkle(...head, 150, "#fff3c0", TAU / 8);
    circle(...head, 34, "#fff");
    g.strokeStyle = "rgba(255,255,255,.75)";
    g.lineWidth = 5;
    g.beginPath();
    g.arc(...head, 190, 0, TAU);
    g.stroke();
  } else if (d === 1) {
    glow(...head, 260, "190,225,255", 0.6);
    sparkle(...head, 80, "#fff");
  }
}
// Smaller meteors after the burst: start time, from, to, fields.
const SHOWER = [
  [5.25, 1130, 60, 820, 235, 20],
  [5.95, 760, 40, 520, 190, 18],
  [6.3, 1420, 90, 1060, 300, 22],
  [6.95, 980, 130, 660, 330, 20],
  [7.25, 330, 330, 110, 450, 18],
];
function shower(t) {
  for (const [t0, x0, y0, x1, y1, n] of SHOWER) {
    const u = (t - t0) / FIELD / n;
    if (u < 0 || u > 1.5) continue;
    const at = (v) => [mix(x0, x1, clamp(v)), mix(y0, y1, clamp(v))],
      h = at(u),
      b = at(u - 0.5),
      a = 0.85 * (1 - smooth(0.8, 1.5, u)),
      q = g.createLinearGradient(...b, ...h);
    if (Math.hypot(h[0] - b[0], h[1] - b[1]) < 2) continue;
    q.addColorStop(0, "rgba(170,210,255,0)");
    q.addColorStop(1, `rgba(255,255,255,${a})`);
    g.strokeStyle = q;
    g.lineWidth = 5;
    g.lineCap = "round";
    g.beginPath();
    g.moveTo(...b);
    g.lineTo(...h);
    g.stroke();
  }
}
const flash = (t) => {
  const k = Math.round((t - STAR_T) / FIELD);
  return k === PEAK ? 1 : Math.abs(k - PEAK) === 1 ? 0.35 : k > 0 && k <= LIFE ? 0.12 : 0;
};

function sea(t) {
  const cols = ["#5560ab", "#414f9e", "#303f8b", "#223075", "#17235d", "#0f1948"],
    q = g.createLinearGradient(0, HZ, 0, HZ + 60);
  q.addColorStop(0, "#8f80bd");
  q.addColorStop(1, cols[0]);
  g.fillStyle = q;
  g.fillRect(-100, HZ, W + 200, H);
  const glit = (i) => {
    for (let j = 0; j < 7; j++) {
      const y = HZ + 8 + (i / 6) ** 1.5 * 330 + j * 6 * (1 + i * 0.5),
        wd = (30 + 26 * i) * (0.5 + 0.5 * Math.sin(t * 1.7 + i * 2.1 + j * 1.9));
      if (wd < 6) continue;
      g.fillStyle = `rgba(255,240,196,${0.5 - i * 0.05})`;
      g.beginPath();
      g.roundRect(
        400 + Math.sin(i * 5 + j * 3 + t * 0.8) * (14 + i * 11) - wd,
        y,
        wd * 2,
        3 + i * 0.7,
        4,
      );
      g.fill();
    }
  };
  glit(0);
  for (let i = 1; i < 6; i++) {
    const y = HZ + (i / 6) ** 1.5 * 380,
      a = 3 + i * 3.2,
      l = 130 + i * 62;
    g.beginPath();
    g.moveTo(-100, H + 60);
    for (let x = -100; x <= W + 100; x += 12)
      g.lineTo(
        x,
        y +
          Math.sin(x / l + t * (0.9 + i * 0.12) + i * 1.8) * a +
          Math.sin((x / l) * 2.3 - t * 0.7 + i) * a * 0.4,
      );
    g.lineTo(W + 100, H + 60);
    g.closePath();
    fill(cols[i]);
    glit(i);
  }
}
function lighthouse(t, x, base) {
  const top = base - 440,
    lamp = top - 34,
    th = (t * TAU) / 5.2 + 2.5,
    cx = Math.cos(th),
    sz = Math.sin(th);
  g.save();
  g.globalCompositeOperation = "screen";
  for (const s of [1, -1]) {
    const dir = cx * s,
      len = dir * 1750,
      spread = 60 + 150 * Math.abs(cx),
      a = (0.16 + 0.5 * Math.abs(cx)) * 0.85,
      q = g.createLinearGradient(x, 0, x + len, 0);
    q.addColorStop(0, `rgba(255,236,170,${a})`);
    q.addColorStop(1, "rgba(255,236,170,0)");
    path([
      [x, lamp - 12],
      [x + len, lamp - spread],
      [x + len, lamp + spread],
      [x, lamp + 12],
    ]);
    fill(q);
  }
  g.restore();
  const _hw = (y) => mix(38, 66, (y - top) / 440),
    body = () =>
      path([
        [x - 38, top],
        [x + 38, top],
        [x + 66, base],
        [x - 66, base],
      ]);
  body();
  fill("#f6efe6");
  g.save();
  body();
  g.clip();
  for (const [a, b] of [
    [60, 130],
    [205, 280],
    [360, 440],
  ]) {
    path([
      [x - 80, top + a],
      [x, top + a + 12, x + 80, top + a],
      [x + 80, top + b],
      [x, top + b + 12, x - 80, top + b],
    ]);
    fill("#e4565a");
  }
  g.fillStyle = "rgba(28,32,96,.32)";
  path([
    [x + 8, top - 5],
    [x + 90, top - 5],
    [x + 90, base],
    [x + 16, base],
  ]);
  g.fill();
  g.restore();
  for (const y of [165, 315]) {
    g.beginPath();
    g.roundRect(x - 13, top + y, 22, 34, 11);
    fill("#ffd98a");
  }
  g.fillStyle = "#26336f";
  g.beginPath();
  g.roundRect(x - 56, top - 8, 112, 14, 5);
  g.fill();
  for (let i = -4; i <= 4; i++) g.fillRect(x + i * 13 - 1.5, top - 30, 3, 24);
  g.fillRect(x - 54, top - 32, 108, 4);
  g.fillStyle = "#ffe9a6";
  g.fillRect(x - 27, top - 62, 54, 54);
  g.fillStyle = "#26336f";
  for (const d of [-28, -10, 8, 25]) g.fillRect(x + d, top - 62, 3, 54);
  path([
    [x - 38, top - 60],
    [x - 34, top - 104, x, top - 112],
    [x + 34, top - 104, x + 38, top - 60],
  ]);
  fill("#e4565a");
  circle(x, top - 116, 6, "#ffd98a");
  glow(x, lamp, 120 + 260 * Math.max(0, sz) ** 6, "255,238,180", 0.75);
}
function marinBack(t, x, y) {
  const w = Math.sin(t * 2.1),
    look = smooth(STAR_T + 0.12, STAR_T + 0.5, t);
  g.save();
  g.translate(x, y);
  g.scale(1.22, 1.22);
  // cat
  g.save();
  g.translate(-94, 2);
  g.scale(-1, 1);
  g.strokeStyle = "#141a44";
  g.lineWidth = 9;
  g.lineCap = "round";
  g.beginPath();
  g.moveTo(20, -8);
  g.bezierCurveTo(50, -6, 54 + 8 * w, -30, 44 + 12 * w, -50);
  g.stroke();
  ell(0, -24, 25, 29, "#141a44");
  circle(-3, -60, 19, "#141a44");
  const ear = 5 * look;
  path([
    [-21, -64],
    [-20, -90 - ear],
    [-6, -77],
  ]);
  fill("#141a44");
  path([
    [1, -77],
    [14, -90 - ear],
    [15, -64],
  ]);
  fill("#141a44");
  g.restore();
  // scarf tails
  for (const [o, col] of [
    [0, "#c93f50"],
    [1, "#ec5a62"],
  ]) {
    const a = (i) => Math.sin(t * 5 - i * 1.1 + o) * (4 + i * 5);
    path([
      [8, -96],
      [50, -104 + a(1), 84, -92 + a(2) + o * 14],
      [112, -84 + a(3) + o * 16, 138, -96 + a(3) + o * 18],
      [138, -76 + a(3) + o * 18],
      [104, -62 + a(3) + o * 14, 80, -72 + a(2) + o * 14],
      [46, -80 + a(1), 6, -78],
    ]);
    fill(col);
  }
  // arm pointing at the sky
  const up = smooth(STAR_T + 0.55, STAR_T + 0.95, t);
  if (up > 0) {
    const an = mix(1.9, 4.02, up),
      ax = -32 + Math.cos(an) * 74,
      ay = -66 + Math.sin(an) * 74;
    g.lineCap = "round";
    circle(ax + Math.cos(an) * 11, ay + Math.sin(an) * 11, 9, "#ffd9c4");
    g.strokeStyle = "#ffd9c4";
    g.lineWidth = 6;
    g.beginPath();
    g.moveTo(ax, ay);
    g.lineTo(ax + Math.cos(an) * 27, ay + Math.sin(an) * 27);
    g.stroke();
    g.strokeStyle = "#f3b63c";
    g.lineWidth = 25;
    g.beginPath();
    g.moveTo(-32, -66);
    g.lineTo(ax, ay);
    g.stroke();
  }
  // coat
  path([
    [-24, -92],
    [-52, -70, -54, 0],
    [54, 0],
    [52, -70, 24, -92],
  ]);
  fill("#ffcb45");
  path([
    [10, -92],
    [48, -70, 54, 0],
    [24, 0],
    [26, -50, 10, -92],
  ]);
  fill("#eda93a");
  path([
    [-34, -84],
    [0, -58, 34, -84],
    [28, -104],
    [-28, -104],
  ]);
  fill("#f3b63c");
  g.beginPath();
  g.roundRect(-28, -108, 56, 22, 11);
  fill("#ec5a62");
  // head
  g.translate(0, -130);
  g.rotate(-0.05 - 0.13 * look);
  path([
    [-46, 0],
    [-52, -54, 0, -56],
    [52, -54, 48, 0],
    [54, 26, 64 + 5 * w, 40],
    [48, 42, 38 + 3 * w, 34],
    [32, 46, 20 + 3 * w, 48],
    [14, 42, 8, 36],
    [0, 48, -12 + 3 * w, 50],
    [-20, 42, -24, 34],
    [-36, 44, -54 + 4 * w, 40],
    [-46, 24, -46, 0],
  ]);
  fill("#2a3576");
  path([
    [-38, -14],
    [-10, -34, 38, -18],
    [10, -24, -38, -14],
  ]);
  fill("#5a6cc6");
  g.strokeStyle = "#1d2659";
  g.lineWidth = 2.5;
  g.lineCap = "round";
  for (const [x0, x1] of [
    [-20, -26],
    [6, 8],
    [26, 36],
  ]) {
    g.beginPath();
    g.moveTo(x0, 4);
    g.quadraticCurveTo(x0, 20, x1 + 3 * w, 32);
    g.stroke();
  }
  g.restore();
}
function wide(t) {
  const z = 1 + 0.035 * smooth(0, END, t),
    f = flash(t);
  g.save();
  g.translate(W * 0.45, H * 0.5);
  g.scale(z, z);
  g.translate(-W * 0.45, -H * 0.5);
  sky(t, HZ);
  glow(400, 205, 330, "255,240,200", 0.4);
  circle(400, 205, 80, "#fff3cf");
  circle(372, 186, 14, "#f5e2b0");
  circle(426, 230, 19, "#f5e2b0");
  circle(420, 172, 8, "#f5e2b0");
  cloud(250 + t * 7, 668, 1.15, "rgba(116,108,182,.75)");
  cloud(1010 + t * 5, 690, 1, "rgba(132,112,184,.7)");
  cloud(1760 + t * 6, 640, 1.3, "rgba(110,104,180,.7)");
  path([
    [-100, HZ + 2],
    [60, 660, 190, 690],
    [300, 706, 430, HZ + 2],
  ]);
  fill("#47509c");
  shootingStar(t);
  shower(t);
  sea(t);
  if (f) {
    g.save();
    g.globalCompositeOperation = "screen";
    const [sx] = starPos(PEAK);
    const q = g.createRadialGradient(sx, HZ + 90, 0, sx, HZ + 90, 700);
    q.addColorStop(0, `rgba(170,215,255,${0.75 * f})`);
    q.addColorStop(1, "rgba(170,215,255,0)");
    g.fillStyle = q;
    g.fillRect(-100, HZ, W + 200, 400);
    g.restore();
  }
  // boat
  const bx = 760 + t * 9,
    by = HZ + 62 + Math.sin(t * 1.4) * 4;
  path([
    [bx - 50, by - 14],
    [bx + 56, by - 14],
    [bx + 36, by + 10],
    [bx - 36, by + 10],
  ]);
  fill("#131b4a");
  g.fillStyle = "#e9e2ef";
  g.fillRect(bx - 22, by - 38, 36, 24);
  g.fillStyle = "#ffd98a";
  g.fillRect(bx - 14, by - 32, 10, 9);
  g.fillStyle = "#131b4a";
  g.fillRect(bx + 20, by - 66, 3, 54);
  glow(bx + 21, by - 68, 34, "255,220,140", 0.9);
  // cliff
  path([
    [1090, H + 60],
    [1130, 960, 1112, 900],
    [1150, 850, 1140, 806],
    [1170, 770, 1230, 768],
    [1420, 744, 1600, 738],
    [1800, 730, 2040, 742],
    [2040, H + 60],
  ]);
  fill("#1b2458");
  path([
    [1140, 806],
    [1170, 770, 1230, 768],
    [1420, 744, 1600, 738],
    [1800, 730, 2040, 742],
    [2040, 790],
    [1700, 776, 1500, 800],
    [1350, 790, 1290, 822],
    [1200, 800, 1140, 806],
  ]);
  fill("#37608a");
  path([
    [1112, 900],
    [1190, 880, 1230, 940],
    [1300, 930, 1330, 1010],
    [1320, H + 60],
    [1090, H + 60],
    [1130, 960, 1112, 900],
  ]);
  fill("#263170");
  lighthouse(t, 1585, 752);
  marinBack(t, 1335, 780);
  g.strokeStyle = "#4d7ea3";
  g.lineWidth = 4;
  g.lineCap = "round";
  for (let i = 0; i < 26; i++) {
    const x = 1395 + i * 25 + Math.sin(i * 7) * 9,
      y = 768 + Math.sin(i * 3) * 9;
    g.beginPath();
    g.moveTo(x, y);
    g.quadraticCurveTo(x + 2, y - 10, x + 6 + 5 * Math.sin(t * 2.6 + i * 0.4), y - 19);
    g.stroke();
  }
  if (f) {
    g.fillStyle = `rgba(200,228,255,${0.2 * f})`;
    g.fillRect(-100, -100, W + 200, H + 200);
  }
  g.restore();
}
function telop(t) {
  const a = smooth(0.5, 0.9, t) * (1 - smooth(3.1, 3.5, t));
  if (a > 0) {
    const x = 130 - 30 * (1 - smooth(0.5, 1, t));
    g.save();
    g.globalAlpha = a;
    g.fillStyle = "#ffd65e";
    g.beginPath();
    g.roundRect(x, 860, 8, 128, 4);
    g.fill();
    g.lineJoin = "round";
    g.strokeStyle = "rgba(12,18,60,.8)";
    g.lineWidth = 12;
    g.textBaseline = "alphabetic";
    g.font = `600 34px ${FONT}`;
    g.strokeText("第8話", x + 34, 896);
    g.fillStyle = "#ffd65e";
    g.fillText("第8話", x + 34, 896);
    g.font = `600 68px ${FONT}`;
    g.strokeText("流れ星をつかまえて", x + 32, 976);
    g.fillStyle = "#fff";
    g.fillText("流れ星をつかまえて", x + 32, 976);
    g.restore();
  }
  g.save();
  g.globalAlpha = 0.5;
  g.font = `600 30px ${FONT}`;
  g.textAlign = "right";
  g.fillStyle = "#fff";
  g.fillText("マリンテレビ", W - 70, 84);
  g.restore();
}

// Fictional programmes. Each show is a list of [seconds, draw(t)] shots; t restarts at every shot.
const bg = (stops, y1 = H) => {
  const q = g.createLinearGradient(0, 0, 0, y1);
  stops.forEach((s) => {
    q.addColorStop(...s);
  });
  g.fillStyle = q;
  g.fillRect(-300, -300, W + 600, H + 600);
};
const rr = (x, y, w, h, r, col) => {
  g.beginPath();
  g.roundRect(x, y, w, h, r);
  fill(col);
};
const text = (s, x, y, size, col, align = "left", stroke) => {
  g.font = `600 ${size}px ${FONT}`;
  g.textAlign = align;
  g.lineJoin = "round";
  if (stroke) {
    g.strokeStyle = stroke;
    g.lineWidth = size * 0.2;
    g.strokeText(s, x, y);
  }
  g.fillStyle = col;
  g.fillText(s, x, y);
  g.textAlign = "left";
};
const mark = (s) => {
  g.save();
  g.globalAlpha = 0.55;
  text(s, W - 70, 84, 30, "#fff", "right");
  g.restore();
};
const cam = (z, fn, cx = W / 2, cy = H / 2) => {
  g.save();
  g.translate(cx, cy);
  g.scale(z, z);
  g.translate(-cx, -cy);
  fn();
  g.restore();
};
const waves = (t, y0, n, cols, step, amp = 8) => {
  for (let i = 0; i < n; i++) {
    const y = y0 + i * step;
    g.beginPath();
    g.moveTo(-300, H + 300);
    for (let x = -300; x <= W + 300; x += 12)
      g.lineTo(x, y + Math.sin(x / (120 + i * 40) + t * (1 + i * 0.15) + i * 1.9) * (amp + i * 3));
    g.lineTo(W + 300, H + 300);
    g.closePath();
    fill(cols[i % cols.length]);
  }
};
const gull = (x, y, s, t) => {
  const f = Math.sin(t * 6 + x) * 12;
  g.strokeStyle = "#fff";
  g.lineWidth = 6 * s;
  g.lineCap = "round";
  g.lineJoin = "round";
  g.beginPath();
  g.moveTo(x - 42 * s, y - f * s);
  g.quadraticCurveTo(x - 18 * s, y - 22 * s, x, y);
  g.quadraticCurveTo(x + 18 * s, y - 22 * s, x + 42 * s, y - f * s);
  g.stroke();
};
function trawler(x, y, s, col, t, flip = 1) {
  g.save();
  g.translate(x, y + Math.sin(t * 1.6 + x) * 6);
  g.rotate(Math.sin(t * 1.3 + x) * 0.015);
  g.scale(s * flip, s);
  g.fillStyle = "#26336f";
  g.fillRect(-6, -190, 7, 130);
  g.fillRect(60, -150, 5, 90);
  g.strokeStyle = "#26336f";
  g.lineWidth = 2.5;
  g.beginPath();
  g.moveTo(-3, -188);
  g.lineTo(160, -40);
  g.moveTo(-3, -188);
  g.lineTo(-140, -40);
  g.stroke();
  rr(-70, -106, 100, 66, 8, "#fff7ea");
  rr(-80, -118, 120, 16, 6, col);
  for (const d of [-56, -18]) rr(d, -90, 28, 24, 5, "#7fc4dd");
  path([
    [-150, -42],
    [172, -52],
    [130, 36],
    [-118, 36],
  ]);
  fill(col);
  path([
    [-139, -14],
    [150, -14],
    [140, 6],
    [-133, 6],
  ]);
  fill("#fff7ea");
  g.restore();
}

// 灯台守のマリン
function opening(t) {
  cam(1 + t * 0.012, () => {
    sky(t + 20, 900);
    glow(960, 420, 620, "255,240,200", 0.35);
    circle(960, 420, 250, "#fff3cf");
    circle(870, 350, 36, "#f5e2b0");
    circle(1050, 500, 50, "#f5e2b0");
    circle(1020, 300, 22, "#f5e2b0");
    cloud(330 + t * 12, 760, 2, "rgba(116,108,182,.8)");
    cloud(1600 - t * 10, 800, 2.2, "rgba(132,112,184,.8)");
    waves(t, 880, 4, ["#414f9e", "#303f8b", "#223075", "#17235d"], 55);
  });
  const a = smooth(0.3, 0.9, t);
  g.save();
  g.globalAlpha = a;
  g.translate(960, 470);
  const s = mix(0.92, 1, a);
  g.scale(s, s);
  text("灯台守のマリン", 0, 40, 168, "#fff", "center", "#1a2560");
  text("THE LIGHTHOUSE KEEPER", 0, 122, 40, "#ffd65e", "center", "#1a2560");
  g.restore();
  mark("マリンテレビ");
}
function voyage(t) {
  cam(1.05 + t * 0.01, () => {
    sky(t + 9, 640);
    glow(1500, 190, 260, "255,240,200", 0.4);
    circle(1500, 190, 64, "#fff3cf");
    cloud(360 + t * 9, 590, 1.4, "rgba(116,108,182,.75)");
    cloud(1240 + t * 6, 610, 1.1, "rgba(132,112,184,.7)");
    g.save();
    g.translate(1130, 606);
    g.scale(0.4, 0.4);
    g.translate(-1585, -752);
    path([
      [1300, 860],
      [1380, 740, 1585, 736],
      [1800, 740, 1880, 860],
    ]);
    fill("#1b2458");
    lighthouse(t, 1585, 752);
    g.restore();
    waves(t, 640, 1, ["#5560ab"], 50, 3);
    g.save();
    trawler(620 + t * 26, 800, 1.7, "#e4565a", t);
    glow(616 + t * 26, 478, 90, "255,220,140", 0.9);
    g.restore();
    waves(t, 830, 4, ["#303f8bee", "#223075", "#17235d", "#0f1948"], 60, 9);
  });
  mark("マリンテレビ");
}
function catShot(t) {
  cam(1 + t * 0.012, () => {
    sky(t + 4, 1000);
    glow(1320, 330, 420, "255,240,200", 0.4);
    circle(1320, 330, 170, "#fff3cf");
    circle(1260, 290, 26, "#f5e2b0");
    circle(1380, 380, 36, "#f5e2b0");
    cloud(420 + t * 8, 880, 1.8, "rgba(116,108,182,.75)");
    waves(t, 940, 2, ["#414f9e", "#303f8b"], 50);
    path([
      [-200, H + 100],
      [-200, 930],
      [400, 880, 900, 890],
      [1300, 900, 1420, 960],
      [1470, 1010, 1450, H + 100],
    ]);
    fill("#1b2458");
    g.save();
    g.translate(1010, 905);
    g.scale(4.2, 4.2);
    const w = Math.sin(t * 1.7),
      e = 4 * smooth(2.2, 2.5, t);
    g.strokeStyle = "#0f153a";
    g.lineWidth = 9;
    g.lineCap = "round";
    g.beginPath();
    g.moveTo(-18, -8);
    g.bezierCurveTo(-50, -6, -56 - 9 * w, -30, -44 - 13 * w, -54);
    g.stroke();
    ell(0, -24, 25, 29, "#0f153a");
    g.save();
    g.translate(3, -60);
    g.rotate(0.12 * smooth(2.2, 2.6, t));
    circle(0, 0, 19, "#0f153a");
    path([
      [-18, -4],
      [-17, -30 - e],
      [-3, -17],
    ]);
    fill("#0f153a");
    path([
      [4, -17],
      [17, -30 - e],
      [18, -4],
    ]);
    fill("#0f153a");
    g.restore();
    path([
      [-15, -45],
      [2, -38, 20, -45],
      [20, -38],
      [2, -31, -16, -38],
    ]);
    fill("#ec5a62");
    circle(3, -36, 4, "#ffd65e");
    g.restore();
    g.strokeStyle = "#37608a";
    g.lineWidth = 7;
    g.lineCap = "round";
    for (let i = 0; i < 30; i++) {
      const x = 20 + i * 44,
        y = 930 - 30 * Math.sin(i / 11);
      g.beginPath();
      g.moveTo(x, y);
      g.quadraticCurveTo(
        x + 4,
        y - 22,
        x + 12 + 9 * Math.sin(t * 2.4 + i * 0.5),
        y - 46 - (i % 3) * 10,
      );
      g.stroke();
    }
  });
  mark("マリンテレビ");
}
// 潮騒ニュース
function news(t) {
  bg([
    [0, "#0f5e8c"],
    [1, "#0b2f5e"],
  ]);
  g.save();
  g.globalAlpha = 0.12;
  for (let i = 0; i < 14; i++) {
    g.strokeStyle = "#fff";
    g.lineWidth = 2;
    g.beginPath();
    g.arc(1240, 560, 120 + i * 90 + ((t * 20) % 90), 0, TAU);
    g.stroke();
  }
  g.restore();
  g.save();
  g.translate(1240, 520);
  g.rotate(-0.12);
  path([
    [-330, 160],
    [-420, 20, -260, -60],
    [-200, -210, -20, -200],
    [90, -330, 240, -250],
    [430, -230, 400, -60],
    [470, 60, 310, 140],
    [250, 270, 60, 220],
    [-140, 300, -330, 160],
  ]);
  fill("#2f9e7a");
  path([
    [-250, 90],
    [-300, 10, -170, -40],
    [-90, -130, 40, -120],
    [140, -210, 250, -150],
    [330, -90, 280, 0],
    [260, 100, 60, 110],
    [-100, 180, -250, 90],
  ]);
  fill("#59c08f");
  g.restore();
  const wx = (x, y, k, name, hi, lo, d) => {
    const a = smooth(d, d + 0.4, t),
      b = 14 * (1 - a);
    g.save();
    g.globalAlpha = a;
    g.translate(x, y + b);
    rr(-150, -74, 300, 148, 22, "rgba(255,255,255,.95)");
    if (k === "s") {
      circle(-88, 6, 32, "#ffb52e");
      for (let i = 0; i < 8; i++) {
        g.save();
        g.translate(-88, 6);
        g.rotate((i * TAU) / 8 + t * 0.5);
        rr(40, -4, 14, 8, 4, "#ffb52e");
        g.restore();
      }
    } else {
      if (k === "m") circle(-66, -12, 22, "#ffb52e");
      g.save();
      g.translate(-86, 16);
      cloud(0, 0, 0.25, "#8fa8c4");
      g.restore();
      if (k === "r")
        for (let i = 0; i < 3; i++)
          rr(-116 + i * 24, 38 + ((t * 40 + i * 9) % 16), 6, 16, 3, "#3d8fe0");
    }
    text(name, -28, -24, 32, "#0b2f5e");
    text(`${hi}°`, -28, 36, 50, "#e4565a");
    text(`${lo}°`, 66, 36, 42, "#2f7fd0");
    g.restore();
  };
  wx(940, 330, "s", "北みなと", 14, 6, 0.3);
  wx(1480, 270, "m", "岬町", 13, 7, 0.5);
  wx(1580, 610, "s", "灯台前", 15, 8, 0.7);
  wx(1130, 700, "r", "南ヶ浜", 12, 7, 0.9);
  rr(90, 90, 510, 96, 14, "#fff");
  text("潮騒ニュース", 122, 158, 60, "#0b4a7d");
  rr(90, 214, 510, 60, 14, "#ffb52e");
  text("あすの天気", 122, 257, 38, "#0b2f5e");
  ["沿岸部は晴れ間が広がる", "夜は流れ星の観察日和", "朝の海風は冷たい"].forEach((s, i) => {
    const a = smooth(0.9 + i * 0.5, 1.3 + i * 0.5, t);
    g.globalAlpha = a;
    circle(110, 366 + i * 74, 9, "#ffb52e");
    text(s, 138, 380 + i * 74, 40, "#fff");
    g.globalAlpha = 1;
  });
  g.fillStyle = "#fff";
  g.fillRect(0, 930, W, 80);
  rr(0, 930, 230, 80, 0, "#e4565a");
  text("速報", 115, 986, 44, "#fff", "center");
  g.save();
  g.beginPath();
  g.rect(230, 930, W, 80);
  g.clip();
  text(
    "岬の灯台　今夜は流星群にあわせて午後11時まで一般公開　　　港の朝市はあす午前6時から",
    1000 - t * 130,
    986,
    42,
    "#0b2f5e",
  );
  g.restore();
  mark("マリンテレビ2");
}
// 港町ドキュメント
function harbor(t) {
  cam(1.02 + t * 0.008, () => {
    bg([
      [0, "#5fb7d4"],
      [0.4, "#ffd9a0"],
      [0.62, "#ff9d76"],
    ]);
    glow(1330, 560, 520, "255,236,190", 0.8);
    circle(1330, 560, 120, "#fff4d6");
    cloud(420 + t * 10, 260, 1.4, "rgba(255,255,255,.75)");
    cloud(1680 + t * 7, 340, 1.1, "rgba(255,255,255,.6)");
    path([
      [-200, 660],
      [200, 480, 520, 600],
      [760, 500, 1000, 660],
    ]);
    fill("#c77a86");
    waves(t, 640, 1, ["#f2a97f"], 40, 3);
    for (let i = 0; i < 9; i++) {
      const x = 60 + i * 92,
        h = 90 + ((i * 53) % 90);
      g.fillStyle = ["#fff1dc", "#f2c9a5", "#e98d7c", "#fbe0bd"][i % 4];
      g.fillRect(x, 640 - h, 88, h + 30);
      path([
        [x - 6, 640 - h],
        [x + 44, 606 - h],
        [x + 94, 640 - h],
      ]);
      fill(["#5b6fae", "#a84f63", "#3d6f8f"][i % 3]);
      rr(x + 18, 660 - h, 20, 24, 3, "#6a5d86");
      rr(x + 52, 660 - h, 20, 24, 3, "#ffd98a");
    }
    g.fillStyle = "#7d5a72";
    g.fillRect(-200, 668, 1130, 34);
    waves(t, 706, 2, ["#d98a86", "#a8708f"], 60, 5);
    trawler(700, 800, 1.35, "#2f7fa8", t);
    trawler(1370 + t * 14, 760, 1, "#e4565a", t, -1);
    waves(t, 850, 4, ["#7c5f96cc", "#5f5190", "#474681", "#33396e"], 58, 9);
    [
      [900, 240, 1.1],
      [1030, 300, 0.8],
      [760, 330, 0.7],
      [1500, 200, 0.9],
    ].forEach(([x, y, s], i) => {
      gull(x + t * (24 + i * 6), y + Math.sin(t + i) * 14, s, t);
    });
  });
  const a = smooth(0.5, 0.9, t);
  g.globalAlpha = a;
  text("港町ドキュメント", 120, 925, 40, "#ffd65e", "left", "rgba(50,40,80,.7)");
  text("朝いちばんの漁船", 118, 1000, 72, "#fff", "left", "rgba(50,40,80,.7)");
  g.globalAlpha = 1;
  mark("うみねこ放送");
}
// うみねこ食堂
function kitchen(t) {
  cam(1.04 + t * 0.008, () => {
    bg([
      [0, "#f7e3bf"],
      [1, "#f0c98f"],
    ]);
    g.globalAlpha = 0.35;
    for (let i = 0; i < 14; i++)
      for (let j = 0; j < 5; j++)
        rr(20 + i * 142, 20 + j * 122, 132, 112, 8, (i + j) % 2 ? "#fff" : "#ffeccb");
    g.globalAlpha = 1;
    g.fillStyle = "#a9653f";
    g.fillRect(-200, 700, W + 400, 600);
    g.fillStyle = "#c17a4d";
    g.fillRect(-200, 700, W + 400, 26);
    for (let i = 0; i < 6; i++) {
      g.fillStyle = "rgba(90,45,25,.18)";
      g.fillRect(-200, 770 + i * 58, W + 400, 5);
    }
    ell(960, 905, 520, 60, "rgba(70,30,20,.3)");
    path([
      [520, 560],
      [540, 860, 800, 900],
      [1120, 900],
      [1380, 860, 1400, 560],
    ]);
    fill("#2f6f9f");
    path([
      [540, 660],
      [960, 750, 1380, 660],
      [1370, 712],
      [960, 800, 552, 712],
    ]);
    fill("#fff7ea");
    ell(960, 560, 440, 112, "#24587f");
    ell(960, 560, 412, 96, "#f2b45b");
    g.save();
    g.beginPath();
    g.ellipse(960, 560, 412, 96, 0, 0, TAU);
    g.clip();
    g.strokeStyle = "#ffe3a3";
    g.lineWidth = 15;
    g.lineCap = "round";
    for (let i = 0; i < 16; i++) {
      g.beginPath();
      g.moveTo(560 + i * 34, 640);
      g.bezierCurveTo(600 + i * 36, 560 + 20 * Math.sin(i), 640 + i * 34, 620, 700 + i * 34, 500);
      g.stroke();
    }
    g.restore();
    ell(820, 548, 92, 44, "#fff");
    ell(820, 548, 48, 25, "#ffa62e");
    ell(806, 540, 15, 7, "#ffd58a");
    for (let i = 0; i < 3; i++) {
      g.save();
      g.translate(1050 + i * 62, 540 + i * 12);
      g.rotate(0.2);
      ell(0, 0, 62, 38, "#f08a72");
      ell(-4, -4, 40, 22, "#ffd3c0");
      g.restore();
    }
    path([
      [1130, 480],
      [1210, 360],
      [1320, 400],
      [1250, 540],
    ]);
    fill("#24452f");
    for (let i = 0; i < 16; i++)
      ell(860 + ((i * 71) % 230), 590 + ((i * 37) % 40), 9, 6, i % 2 ? "#5cb45c" : "#8fd06e");
    g.lineCap = "round";
    for (let i = 0; i < 5; i++) {
      const p = (t * 0.22 + i * 0.2) % 1;
      g.globalAlpha = Math.sin(p * Math.PI) * 0.55;
      g.strokeStyle = "#fff";
      g.lineWidth = 26 + p * 26;
      const x = 740 + i * 110,
        y = 470 - p * 330;
      g.beginPath();
      g.moveTo(x, y);
      g.bezierCurveTo(
        x + 46 * Math.sin(t + i),
        y - 40,
        x - 46 * Math.sin(t + i),
        y - 90,
        x + 20,
        y - 140,
      );
      g.stroke();
    }
    g.globalAlpha = 1;
  });
  const a = smooth(0.5, 0.9, t);
  g.globalAlpha = a;
  rr(110, 110, 610, 170, 26, "#e4565a");
  text("うみねこ食堂", 415, 180, 46, "#ffe9a6", "center");
  text("潮風ラーメン", 415, 252, 66, "#fff", "center");
  g.globalAlpha = 1;
  mark("うみねこ放送");
}
// 空色ステーション
function train(t) {
  cam(1, () => {
    bg([
      [0, "#2c4fa3"],
      [0.42, "#f08aa0"],
      [0.62, "#ffd08a"],
    ]);
    glow(560, 610, 480, "255,240,200", 0.8);
    circle(560, 610, 130, "#fff1cf");
    for (let i = 0; i < 6; i++)
      cloud(
        ((((i * 420 - t * (18 + i * 3)) % 2500) + 2500) % 2500) - 250,
        180 + ((i * 97) % 300),
        0.9 + (i % 3) * 0.35,
        i % 2 ? "rgba(255,214,206,.75)" : "rgba(240,160,184,.6)",
      );
    waves(t, 650, 5, ["#e58d94", "#b56f9c", "#8560a0", "#5b4f92", "#3b3f7c"], 82, 5);
    g.fillStyle = "rgba(255,240,205,.6)";
    for (let i = 0; i < 16; i++) {
      const w = 40 + 50 * Math.sin(t * 1.5 + i * 2);
      if (w > 5) g.fillRect(560 - w + Math.sin(i * 5) * 40, 670 + i * 15, 2 * w, 5);
    }
    g.fillStyle = "#2a2f63";
    g.fillRect(-100, 832, W + 200, 20);
    for (let i = 0; i < 12; i++)
      g.fillRect(((((i * 200 - t * 300) % 2400) + 2400) % 2400) - 200, 850, 26, 300);
    const x0 = 2150 - t * 330;
    for (let k = 0; k < 3; k++) {
      const x = x0 + k * 590,
        y = 640 + Math.sin(t * 9 + k) * 1.6;
      rr(x, y, 570, 180, k === 0 ? [70, 14, 10, 24] : 14, "#fff7ea");
      g.fillStyle = "#3f9fd0";
      g.fillRect(x + (k ? 0 : 6), y + 118, 570 - (k ? 0 : 6), 30);
      for (let i = 0; i < 5; i++) rr(x + 56 + i * 102, y + 34, 78, 62, 10, "#ffe08a");
      for (const w of [90, 180, 390, 480]) circle(x + w, y + 184, 20, "#1d2250");
      if (k < 2) {
        g.fillStyle = "#1d2250";
        g.fillRect(x + 566, y + 60, 30, 100);
      }
    }
    glow(x0 - 10, 770, 170, "255,240,190", 0.9);
  });
  mark("BSマリン");
}
// 海中散歩
function under(t) {
  cam(1.02 + t * 0.006, () => {
    bg([
      [0, "#37b7c9"],
      [0.5, "#13709c"],
      [1, "#0a2f5c"],
    ]);
    g.save();
    g.globalCompositeOperation = "screen";
    for (let i = 0; i < 6; i++) {
      const x = 200 + i * 330 + Math.sin(t * 0.5 + i) * 60;
      const q = g.createLinearGradient(0, 0, 0, 900);
      q.addColorStop(0, "rgba(190,245,235,.3)");
      q.addColorStop(1, "rgba(190,245,235,0)");
      path([
        [x, -20],
        [x + 120, -20],
        [x - 120, 940],
        [x - 420, 940],
      ]);
      fill(q);
    }
    g.restore();
    for (let i = 0; i < 34; i++) {
      const x = ((i * 173 + t * (70 + (i % 5) * 12)) % 2300) - 180,
        y = 260 + ((i * 89) % 330) + Math.sin(t * 2 + i) * 12,
        c = ["#ffd65e", "#ff9b6b", "#cfeef2"][i % 3];
      ell(x, y, 26, 12, c);
      path([
        [x - 22, y],
        [x - 44, y - 13],
        [x - 44, y + 13],
      ]);
      fill(c);
      circle(x + 14, y - 3, 2.6, "#143");
    }
    const jelly = (x, y, s, c, d) => {
      const p = Math.sin(t * 2.2 + d);
      g.save();
      g.translate(x, y - t * 14 + p * 14);
      g.scale(s, s);
      glow(0, 0, 170, "255,220,240", 0.28);
      g.strokeStyle = c;
      g.lineCap = "round";
      for (let i = -3; i <= 3; i++) {
        g.globalAlpha = 0.75;
        g.lineWidth = 7;
        g.beginPath();
        g.moveTo(i * 22, 10);
        g.bezierCurveTo(
          i * 24 + 18 * Math.sin(t * 2 + i),
          80,
          i * 20 - 18 * Math.sin(t * 2 + i),
          140,
          i * 22,
          200 + 12 * p,
        );
        g.stroke();
      }
      g.globalAlpha = 0.92;
      path([
        [-92 + 7 * p, 18],
        [-96, -92, 0, -96],
        [96, -92, 92 - 7 * p, 18],
        [46, 36, 0, 18],
        [-46, 36, -92 + 7 * p, 18],
      ]);
      fill(c);
      ell(-32, -44, 24, 14, "rgba(255,255,255,.55)", -0.5);
      g.restore();
    };
    jelly(620, 520, 1.5, "#ffb3d1", 0);
    jelly(1250, 430, 1.05, "#cdb4ff", 2);
    jelly(1590, 650, 1.3, "#ffcfae", 4);
    path([
      [-200, H + 200],
      [-200, 950],
      [300, 880, 760, 960],
      [1300, 1030, 2200, 900],
      [2200, H + 200],
    ]);
    fill("#0b2850");
    for (let i = 0; i < 22; i++) {
      const x = 20 + i * 90,
        h = 90 + ((i * 47) % 130);
      g.strokeStyle = ["#e4565a", "#ff9b6b", "#2f9e7a"][i % 3];
      g.lineWidth = 20;
      g.lineCap = "round";
      g.beginPath();
      g.moveTo(x, 1050);
      g.quadraticCurveTo(
        x + 14 * Math.sin(t + i),
        1010 - h * 0.4,
        x + 28 * Math.sin(t * 1.1 + i),
        1020 - h,
      );
      g.stroke();
    }
    for (let i = 0; i < 26; i++) {
      const p = (t * 0.13 + i * 0.177) % 1;
      g.strokeStyle = "rgba(255,255,255,.6)";
      g.lineWidth = 3;
      g.beginPath();
      g.arc(((i * 331) % W) + Math.sin(t * 2 + i) * 10, 1000 - p * 1000, 5 + (i % 4) * 4, 0, TAU);
      g.stroke();
    }
  });
  const a = smooth(0.5, 0.9, t);
  g.globalAlpha = a;
  text("海中散歩", 120, 960, 84, "#fff", "left", "rgba(8,40,80,.6)");
  g.globalAlpha = 1;
  mark("BSしおさい");
}
const SHOWS = {
  marin: [
    [3.6, opening],
    [4.6, voyage],
    [4.2, catShot],
    [
      8.1,
      (t) => {
        wide(t);
        telop(t);
      },
    ],
  ],
  news: [[8, news]],
  harbor: [[8, harbor]],
  kitchen: [[8, kitchen]],
  train: [[8, train]],
  under: [[8, under]],
};
// Shot boundaries fall on whole coded frames (two fields).
for (const s of Object.values(SHOWS))
  for (const shot of s) shot[2] = Math.round(shot[0] / FIELD / 2) * 2;
window.count = (name) => SHOWS[name].reduce((n, s) => n + s[2], 0);
window.frame = (name, i) => {
  g.setTransform(1, 0, 0, 1, 0, 0);
  g.globalAlpha = 1;
  for (const [, fn, n] of SHOWS[name]) {
    if (i < n) {
      fn(i * FIELD);
      break;
    }
    i -= n;
  }
  return c.toDataURL("image/jpeg", 0.97);
};
