// しょぼいカレンダー (Syoboi Calendar) enricher plugin, on @marin/host.
// Queries `cal.syoboi.jp`, caches the schedule in memory with a TTL, and matches the guide's
// programme by normalized title, broadcast time and channel; falls back to parsing its name.

import { Marin, type Enrichment, type Program } from "@marin/host";
import {
  asInt,
  asString,
  buildEnrichmentFromEntry,
  fallbackEnrichment,
  findBestMatch,
  isDeleted,
  jstScheduleStartDate,
  parseRfc3339Unix,
} from "./match.js";

const cache = new Map();

const MAX_STORAGE_BYTES = 1_048_576;

type Settings = { api_base: string; cache_ttl_minutes: number; enabled_tags: boolean };

let settings = Marin.settings() as Settings;
Marin.on("settings", (values) => {
  settings = values as Settings;
  cache.clear();
});

async function enrich(program: Program): Promise<Enrichment | null> {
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

type Endpoint = { url: string; query: Record<string, string | number>; cacheKey: string };

function buildEndpoint(apiBase: string, broadcastUnix: number | null): Endpoint {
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

async function loadSchedule({ url, query, cacheKey }: Endpoint, nowUnix: number) {
  const ttlSecs = settings.cache_ttl_minutes * 60;
  if (ttlSecs > 0) {
    try {
      const cached = cache.get(cacheKey);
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
        cache.set(cacheKey, payload);
      } else {
        console.warn(`cache entry for ${cacheKey} exceeds 1 MiB (${size} bytes), skipping`);
      }
    } catch (e) {
      console.warn(`writing the cache ${cacheKey} failed: ${e}`);
    }
  }

  return entries;
}

function parseScheduleJson(root: any) {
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

Marin.provideEnricher(enrich);
