// Matching EPG programs against Syoboi Calendar entries: title normalization, similarity
// scoring, channel names, and the offline fallback.

const BRACKET_MARKER_RE = /[\[【［][^\]】］]{1,4}[\]】］]/g;
const EPISODE_RE =
  /(?:#\s*([0-9]+(?:\.[0-9]+)?)|第\s*([0-9]+(?:\.[0-9]+)?)\s*[話回]|\bep(?:isode)?\.?\s*([0-9]+(?:\.[0-9]+)?))/i;
const STRIP_PUNCT_RE =
  /[!?:;,./\\\-_~〜～・｢｣「」『』()\[\]【】［］〈〉《》"'’”`“#★☆♪\s]/g;

export function isDeleted(val) {
  if (typeof val === "boolean") return val;
  if (typeof val === "number") return val !== 0;
  if (typeof val === "string") {
    const t = val.trim().toLowerCase();
    return t === "1" || t === "true";
  }
  return false;
}

export function asString(val) {
  if (typeof val === "string") return val.trim();
  if (typeof val === "number" && Number.isFinite(val)) return String(val);
  return null;
}

export function asInt(val) {
  if (typeof val === "number" && Number.isFinite(val)) return Math.trunc(val);
  if (typeof val === "string") {
    const n = Number.parseInt(val.trim(), 10);
    return Number.isNaN(n) ? null : n;
  }
  return null;
}

/** @returns {import("@marin/host").Enrichment} */
export function buildEnrichmentFromEntry(entry, program, enabledTags) {
  const episode =
    entry.count ?? (program.name ? fallbackFromProgramName(program.name).episode : null);
  const tags = [];
  if (enabledTags && isAnimeCategory(entry.cat)) {
    tags.push("アニメ");
  }
  const extra = {};
  if (entry.ch_name) extra.syobocalChName = entry.ch_name;
  if (entry.cat) extra.syobocalCat = entry.cat;
  return {
    work: entry.title,
    episode,
    subtitle: entry.sub_title || null,
    tags,
    extra,
  };
}

export function isAnimeCategory(cat) {
  return cat === "" || cat === "1" || cat === "7" || cat === "8" || cat === "10";
}

export function findBestMatch(program, broadcastUnix, entries) {
  const rawName = (program.name ?? "").trim();
  if (!rawName) return null;

  const progNorm = normalizeForMatch(rawName);
  const fallback = fallbackFromProgramName(rawName);
  const progWorkNorm = fallback.work ? normalizeForMatch(fallback.work) : "";
  const serviceNorm = program.service ? normalizeChannel(program.service) : null;

  const minScore = broadcastUnix != null ? 45.0 : 48.0;
  let bestScore = -Infinity;
  let bestEntry = null;

  for (const entry of entries) {
    const score = scoreCandidate(progNorm, progWorkNorm, serviceNorm, broadcastUnix, entry);
    if (score != null && score >= minScore && score > bestScore) {
      bestScore = score;
      bestEntry = entry;
    }
  }
  return bestEntry;
}

export function scoreCandidate(progNorm, progWorkNorm, serviceNorm, broadcastUnix, entry) {
  const titleNorm = normalizeForMatch(entry.title);
  const shortNorm = normalizeForMatch(entry.short_title);
  if (!titleNorm && !shortNorm) return null;

  const titleSim = bestTitleSimilarity(progNorm, progWorkNorm, titleNorm, shortNorm);

  let timeScore = 0.0;
  let timeWithin30m = false;
  if (broadcastUnix != null && entry.st_time != null) {
    const st = entry.st_time;
    const ed = entry.ed_time;
    let diff;
    if (ed != null && ed >= st && broadcastUnix >= st && broadcastUnix <= ed) {
      diff = 0;
    } else if (ed != null && ed >= st) {
      diff = Math.min(Math.abs(broadcastUnix - st), Math.abs(broadcastUnix - ed));
    } else {
      diff = Math.abs(broadcastUnix - st);
    }

    if (diff === 0) {
      timeScore = 30.0;
      timeWithin30m = true;
    } else if (diff <= 1800) {
      timeScore = 30.0 - (diff / 1800.0) * 25.0;
      timeWithin30m = true;
    } else if (diff <= 7200) {
      timeScore = 0.0;
    } else {
      timeScore = -20.0;
    }
  }

  let chMatch = false;
  if (serviceNorm && entry.ch_name) {
    chMatch = channelsMatch(serviceNorm, normalizeChannel(entry.ch_name));
  }

  if (titleSim < 0.3 && !(titleSim >= 0.15 && timeWithin30m && chMatch)) {
    return null;
  }

  let score = titleSim * 60.0 + timeScore;
  if (chMatch) score += 20.0;

  if (entry.sub_title) {
    const subNorm = normalizeForMatch(entry.sub_title);
    if ([...subNorm].length >= 2 && progNorm.includes(subNorm)) {
      score += 10.0;
    }
  }

  return score;
}

export function bestTitleSimilarity(progNorm, progWorkNorm, titleNorm, shortNorm) {
  let best = 0.0;
  for (const prog of [progNorm, progWorkNorm]) {
    if (!prog) continue;
    for (const target of [titleNorm, shortNorm]) {
      if (!target) continue;
      best = Math.max(best, pairSimilarity(prog, target));
    }
  }
  return best;
}

export function pairSimilarity(a, b) {
  if (!a || !b) return 0.0;
  if (a === b) return 1.0;
  const aLen = [...a].length;
  const bLen = [...b].length;
  if (bLen >= 2 && a.startsWith(b)) return 0.95;
  if (aLen >= 2 && b.startsWith(a)) return 0.9;
  if (bLen >= 2 && a.includes(b)) return 0.85;
  if (aLen >= 2 && b.includes(a)) return 0.8;
  return bigramDice(a, b);
}

export function bigramDice(a, b) {
  const aChars = [...a];
  const bChars = [...b];
  if (aChars.length < 2 || bChars.length < 2) return 0.0;

  const counts = new Map();
  for (let i = 0; i < aChars.length - 1; i++) {
    const key = aChars[i] + aChars[i + 1];
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  let intersection = 0;
  for (let i = 0; i < bChars.length - 1; i++) {
    const key = bChars[i] + bChars[i + 1];
    const c = counts.get(key) ?? 0;
    if (c > 0) {
      counts.set(key, c - 1);
      intersection++;
    }
  }
  const total = aChars.length - 1 + (bChars.length - 1);
  return (2.0 * intersection) / total;
}

export function stripAribMarkers(s) {
  let noEnclosed = "";
  for (const ch of s) {
    const cp = ch.codePointAt(0);
    if ((cp >= 0x1f130 && cp <= 0x1f18f) || (cp >= 0x1f200 && cp <= 0x1f25f)) continue;
    noEnclosed += ch;
  }
  return noEnclosed.replace(BRACKET_MARKER_RE, " ");
}

export function foldFullwidth(s) {
  let out = "";
  for (const ch of s) {
    const cp = ch.codePointAt(0);
    if (cp >= 0xff01 && cp <= 0xff5e) {
      out += String.fromCodePoint(cp - 0xff01 + 0x21);
    } else if (cp === 0x3000) {
      out += " ";
    } else {
      out += ch;
    }
  }
  return out;
}

export function normalizeForMatch(s) {
  return foldFullwidth(stripAribMarkers(s)).replace(STRIP_PUNCT_RE, "").toLowerCase();
}

export function normalizeChannel(s) {
  const compact = foldFullwidth(s)
    .replace(/[\s\-・　_/]/g, "")
    .toLowerCase();

  if (compact.startsWith("tokyomx")) return "tokyomx";
  if (compact.startsWith("bs11")) return "bs11";
  if (compact.startsWith("nhk総合")) return "nhk総合";
  if (compact.startsWith("nhkeテレ") || compact.startsWith("eテレ")) return "nhkeテレ";
  if (compact.startsWith("テレビ東京") || compact.startsWith("テレ東")) return "テレビ東京";
  if (compact.startsWith("日本テレビ") || compact.startsWith("日テレ")) return "日本テレビ";
  if (compact.startsWith("テレビ朝日") || compact.startsWith("テレ朝")) return "テレビ朝日";
  if (compact.startsWith("フジテレビ")) return "フジテレビ";
  if (compact === "tbs" || compact.startsWith("tbs1") || compact.startsWith("tbsテレビ"))
    return "tbs";
  if (compact.startsWith("atx")) return "atx";
  if (compact.startsWith("bs日テレ") || compact.startsWith("bs日本")) return "bs日テレ";
  if (compact.startsWith("bs朝日")) return "bs朝日";
  if (compact.startsWith("bstbs")) return "bstbs";
  if (compact.startsWith("bsテレ東") || compact.startsWith("bsジャパン")) return "bsテレ東";
  if (compact.startsWith("bsフジ")) return "bsフジ";
  if (compact.startsWith("mbs") || compact.includes("毎日放送")) return "mbs";
  if (compact.startsWith("abc") || compact.startsWith("朝日放送")) return "abc";
  if (compact.startsWith("関西テレビ") || compact.startsWith("カンテレ")) return "関西テレビ";
  if (compact.startsWith("読売テレビ") || compact === "ytv") return "読売テレビ";
  return compact;
}

export function channelsMatch(a, b) {
  if (!a || !b) return false;
  return a === b || a.startsWith(b) || b.startsWith(a);
}

/** @returns {import("@marin/host").Enrichment} */
export function fallbackEnrichment(program) {
  return program.name
    ? fallbackFromProgramName(program.name)
    : { work: null, episode: null, tags: [] };
}

export function fallbackFromProgramName(name) {
  const collapsed = foldFullwidth(stripAribMarkers(name)).trim().replace(/\s+/g, " ");
  const m = EPISODE_RE.exec(collapsed);
  if (m) {
    const episode = m[1] ?? m[2] ?? m[3] ?? null;
    const work = collapsed
      .slice(0, m.index)
      .replace(/^[\s「『\-:：]+|[\s「『\-:：]+$/g, "");
    return {
      work: work.length > 0 ? work : null,
      episode,
      tags: [],
    };
  }
  const work = collapsed.split("「")[0].trim();
  return {
    work: work.length > 0 ? work : null,
    episode: null,
    tags: [],
  };
}

export function parseRfc3339Unix(s) {
  const ms = Date.parse(s.trim());
  return Number.isNaN(ms) ? null : Math.floor(ms / 1000);
}

export function jstScheduleStartDate(unixSecs) {
  const JST_OFFSET = 9 * 3600;
  let jstMs = (unixSecs + JST_OFFSET) * 1000;
  const d = new Date(jstMs);
  if (d.getUTCHours() < 5) {
    jstMs -= 86400 * 1000;
  }
  const adj = new Date(jstMs);
  const y = String(adj.getUTCFullYear()).padStart(4, "0");
  const m = String(adj.getUTCMonth() + 1).padStart(2, "0");
  const day = String(adj.getUTCDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}
