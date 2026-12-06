// しょぼいカレンダー (Syoboi Calendar) enricher plugin.
// Queries `cal.syoboi.jp` JSON endpoints, caches the schedule in plugin storage with a
// configurable TTL, and matches EPG ProgramInfo by normalized title similarity, broadcast
// time proximity, and channel name. Falls back to parsing `program.name` on offline/miss.

import { Plugin } from "marin";
import {
  asInt,
  asString,
  buildEnrichmentFromEntry,
  fallbackEnrichment,
  findBestMatch,
  isDeleted,
  jstScheduleStartDate,
  parseRfc3339Unix,
} from "./src/match.js";

const DEFAULT_API_BASE = "https://cal.syoboi.jp";
const DEFAULT_CACHE_TTL_MINUTES = 60;
const MAX_STORAGE_BYTES = 1_048_576;

let settings = {
  api_base: DEFAULT_API_BASE,
  cache_ttl_minutes: DEFAULT_CACHE_TTL_MINUTES,
  enabled_tags: true,
};

function configure(raw) {
  const apiBase =
    typeof raw.api_base === "string" && raw.api_base.trim().replace(/\/+$/, "").length > 0
      ? raw.api_base.trim().replace(/\/+$/, "")
      : DEFAULT_API_BASE;
  const ttl =
    typeof raw.cache_ttl_minutes === "number" && Number.isFinite(raw.cache_ttl_minutes)
      ? Math.max(0, Math.trunc(raw.cache_ttl_minutes))
      : DEFAULT_CACHE_TTL_MINUTES;
  const enabledTags = typeof raw.enabled_tags === "boolean" ? raw.enabled_tags : true;
  settings = {
    api_base: apiBase,
    cache_ttl_minutes: ttl,
    enabled_tags: enabledTags,
  };
}

async function enrich(program) {
  const broadcastUnix = program.broadcastTime ? parseRfc3339Unix(program.broadcastTime) : null;
  const endpoint = buildEndpoint(settings.api_base, broadcastUnix);
  const nowUnix = Math.floor(Date.now() / 1000) || broadcastUnix || 0;

  const entries = await loadSchedule(endpoint, nowUnix);
  if (entries) {
    const matched = findBestMatch(program, broadcastUnix, entries);
    if (matched) {
      return buildEnrichmentFromEntry(matched, program, settings.enabled_tags);
    }
    console.debug(
      `no Syoboi Calendar match for ${JSON.stringify(program.name)} (checked ${entries.length} entries)`,
    );
  }
  return fallbackEnrichment(program);
}

function buildEndpoint(apiBase, broadcastUnix) {
  if (broadcastUnix != null) {
    const startDate = jstScheduleStartDate(broadcastUnix);
    return {
      url: `${apiBase}/json.php`,
      query: { Req: "ProgramByDate", Start: startDate, Days: 2 },
      cacheKey: `syobocal-date-${startDate}`,
    };
  }
  return {
    url: `${apiBase}/rss2.php`,
    query: { alt: "json" },
    cacheKey: "syobocal-rss2-latest",
  };
}

async function loadSchedule({ url, query, cacheKey }, nowUnix) {
  const ttlSecs = settings.cache_ttl_minutes * 60;
  if (ttlSecs > 0) {
    try {
      const cached = marin.storage.getJson(cacheKey);
      if (
        cached &&
        typeof cached.fetched_at === "number" &&
        Array.isArray(cached.entries) &&
        nowUnix >= cached.fetched_at &&
        nowUnix - cached.fetched_at < ttlSecs
      ) {
        return cached.entries;
      }
    } catch (e) {
      console.warn(`reading the cache ${cacheKey} failed: ${e}`);
    }
  }

  let resp;
  try {
    const target = new URL(url);
    for (const [k, v] of Object.entries(query)) target.searchParams.append(k, String(v));
    resp = await fetch(target, {
      headers: {
        accept: "application/json",
        "user-agent": "marin-syobocal-enricher/0.2.0",
      },
    });
  } catch (e) {
    console.warn(`syobocal fetch failed: ${e}`);
    return null;
  }

  if (!resp.ok) {
    console.warn(`syobocal returned HTTP ${resp.status} for ${url}`);
    return null;
  }

  let entries;
  try {
    entries = parseScheduleJson(await resp.json());
  } catch (e) {
    console.warn(`syobocal JSON parse failed: ${e}`);
    return null;
  }

  if (ttlSecs > 0) {
    try {
      const payload = { fetched_at: nowUnix, entries };
      const size = new TextEncoder().encode(JSON.stringify(payload)).length;
      if (size <= MAX_STORAGE_BYTES) {
        marin.storage.setJson(cacheKey, payload);
      } else {
        console.warn(`cache entry for ${cacheKey} exceeds 1 MiB (${size} bytes), skipping`);
      }
    } catch (e) {
      console.warn(`writing the cache ${cacheKey} failed: ${e}`);
    }
  }

  return entries;
}

function parseScheduleJson(root) {
  let rawItems = [];
  if (root && typeof root === "object" && !Array.isArray(root)) {
    if ("Programs" in root) {
      const p = root.Programs;
      if (Array.isArray(p)) rawItems = p;
      else if (p && typeof p === "object") rawItems = Object.values(p);
      else if (p != null) throw new Error("unexpected Programs field type");
    } else if ("items" in root) {
      const items = root.items;
      if (Array.isArray(items)) rawItems = items;
      else if (items != null) throw new Error("unexpected items field type");
    } else {
      throw new Error("missing Programs or items in Syoboi Calendar response");
    }
  } else if (Array.isArray(root)) {
    rawItems = root;
  } else {
    throw new Error("unexpected Syoboi Calendar root JSON");
  }

  const entries = [];
  for (const item of rawItems) {
    if (!item || typeof item !== "object" || isDeleted(item.Deleted)) continue;
    const title = asString(item.Title);
    if (!title) continue;
    const count = asString(item.Count);
    entries.push({
      title,
      short_title: asString(item.ShortTitle) ?? "",
      sub_title: asString(item.SubTitle) ?? "",
      count: count && count.length > 0 ? count : null,
      st_time: asInt(item.StTime),
      ed_time: asInt(item.EdTime),
      ch_name: asString(item.ChName) ?? "",
      cat: asString(item.Cat) ?? "",
      flag: Math.max(0, asInt(item.Flag) ?? 0),
    });
  }
  return entries;
}

export default class SyobocalEnricher extends Plugin {
  onload() {
    configure(this.settings);
    this.addEnricher({ id: "syobocal", name: "しょぼいカレンダーから作品名・話数を補完", enrich });
  }

  onSettingsChange(raw) {
    configure(raw);
  }
}
