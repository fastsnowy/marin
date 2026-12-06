import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { describe, it } from "node:test";
import toolkitPlugin from "../examples/program-toolkit.ts";
import {
  base64ToBytes,
  buildMultipartFormData,
  bytesToBase64,
  createJsonCache,
  DiscordIpcOpcode,
  decodeDiscordIpcFrame,
  defineChapterProvider,
  defineCommand,
  defineEnricher,
  defineHook,
  defineOverlay,
  definePanel,
  definePlugin,
  defineProcessor,
  defineSink,
  encodeDiscordIpcFrame,
  extractEpisode,
  extractSeriesTitle,
  foldFullwidth,
  formatJstDate,
  type MarinHostApi,
  normalizeChannelName,
  normalizeHostPath,
  type PlayerContext,
  parseRfc3339Unix,
  stripAribMarkers,
} from "./index.ts";

function installMockMarin(platform = "macos"): Map<string, Uint8Array> {
  const store = new Map<string, Uint8Array>();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  const mock: MarinHostApi = {
    apiVersion: 1,
    app: { version: "0.1.0", platform, pid: 1234 },
    plugin: { id: "dev.test.sdk", name: "SDK Test", version: "0.1.0" },
    log() {},
    crypto: {
      sha256: (input) => new Uint8Array(createHash("sha256").update(input).digest()),
      sha256Hex: (input) => createHash("sha256").update(input).digest("hex"),
      sha256Base64: (input) => createHash("sha256").update(input).digest("base64"),
    },
    storage: {
      get(key) {
        const v = store.get(key);
        return v ? new Uint8Array(v) : null;
      },
      getText(key) {
        const v = store.get(key);
        return v ? decoder.decode(v) : null;
      },
      getJson<T = unknown>(key: string): T | null {
        const v = store.get(key);
        return v ? (JSON.parse(decoder.decode(v)) as T) : null;
      },
      set(key, value) {
        if (typeof value === "string") {
          store.set(key, encoder.encode(value));
        } else if (value instanceof Uint8Array) {
          store.set(key, new Uint8Array(value));
        } else if (ArrayBuffer.isView(value)) {
          store.set(key, new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
        } else {
          store.set(key, new Uint8Array(value));
        }
      },
      setJson(key, value) {
        store.set(key, encoder.encode(JSON.stringify(value)));
      },
      delete(key) {
        return store.delete(key);
      },
      list(prefix = "") {
        const p = prefix ?? "";
        return Array.from(store.keys())
          .filter((k) => k.startsWith(p))
          .sort();
      },
      clear() {
        const n = store.size;
        store.clear();
        return n;
      },
    },
    http: {
      request: () => {
        throw new Error("not implemented in mock");
      },
      get: () => {
        throw new Error("not implemented in mock");
      },
      head: () => {
        throw new Error("not implemented in mock");
      },
      post: () => {
        throw new Error("not implemented in mock");
      },
      put: () => {
        throw new Error("not implemented in mock");
      },
      patch: () => {
        throw new Error("not implemented in mock");
      },
      delete: () => {
        throw new Error("not implemented in mock");
      },
    },
    ws: {
      connect: () => 1,
      send() {},
      recv: () => null,
      close: () => true,
      isOpen: () => false,
    },
    ipc: {
      connect: () => 1,
      write: () => 0,
      read: () => null,
      close: () => true,
      isOpen: () => false,
    },
    guide: {
      services: () => [],
      nowNext: () => [],
      programs: () => [],
      search: () => [],
    },
    ui: {
      notify() {},
      saveFile() {},
    },
    clipboard: {
      writeText() {},
    },
    player: {
      pause() {},
      resume() {},
      togglePause() {},
      seekMs() {},
      seekRelativeMs() {},
      nextChapter() {},
      prevChapter() {},
      nextChannel() {},
      prevChannel() {},
      tune() {},
      capture() {},
      toggleRecording() {},
      refreshChapters() {},
      refreshEnrichment() {},
      openUrl() {},
    },
  };

  Object.defineProperty(globalThis, "marin", {
    value: mock,
    configurable: true,
    writable: true,
  });
  return store;
}

describe("define builders", () => {
  it("returns handler and plugin objects unchanged", () => {
    const processor = defineProcessor({
      accepts: () => ["rgb8"],
      process: () => {},
    });
    const enricher = defineEnricher({ enrich: () => ({ work: "マリン" }) });
    const sink = defineSink({ send: () => {} });
    const overlay = defineOverlay({ render: () => [] });
    const panel = definePanel({ render: () => ({ title: "Panel" }) });
    const command = defineCommand({ run: () => {} });
    const hook = defineHook({ onEvent: () => {} });
    const chapter = defineChapterProvider({ provide: () => [] });

    const plugin = definePlugin<{ enabled?: boolean }>({
      configure() {},
      dispose() {},
      processors: { p: processor },
      enrichers: { e: enricher },
      sinks: { s: sink },
      overlays: { o: overlay },
      panels: { pnl: panel },
      commands: { cmd: command },
      hooks: { hk: hook },
      chapters: { ch: chapter },
    });

    assert.equal(plugin.processors?.p, processor);
    assert.equal(plugin.enrichers?.e, enricher);
    assert.equal(plugin.sinks?.s, sink);
    assert.equal(plugin.overlays?.o, overlay);
    assert.equal(plugin.panels?.pnl, panel);
    assert.equal(plugin.commands?.cmd, command);
    assert.equal(plugin.hooks?.hk, hook);
    assert.equal(plugin.chapters?.ch, chapter);
  });
});

describe("createJsonCache", () => {
  it("stores, reads within TTL, expires after TTL, and scopes clear to prefix", () => {
    const store = installMockMarin();
    marin.storage.setJson("unrelated-key", { keep: true });

    const cache = createJsonCache<{ items: string[] }>("schedule", 60);
    assert.equal(cache.key("2026-12-06"), "schedule-2026-12-06");

    assert.equal(cache.get("2026-12-06", 1000), null);
    assert.equal(cache.set("2026-12-06", { items: ["A", "B"] }, 1000), true);
    assert.deepEqual(cache.get("2026-12-06", 1000), { items: ["A", "B"] });
    assert.deepEqual(cache.get("2026-12-06", 1059), { items: ["A", "B"] });
    assert.equal(cache.get("2026-12-06", 1060), null);
    assert.equal(cache.get("2026-12-06", 999), null);

    cache.set("2026-12-07", { items: ["C"] }, 1000);
    assert.equal(cache.delete("2026-12-06"), true);
    assert.equal(cache.delete("2026-12-06"), false);

    assert.equal(cache.clear(), 1);
    assert.equal(store.has("unrelated-key"), true);
  });

  it("refuses entries over 1 MiB and disables caching when ttlSeconds <= 0", () => {
    const store = installMockMarin();
    const cache = createJsonCache<string>("blob", 300);

    const tooLarge = "あ".repeat(400_000); // > 1.2 MB UTF-8
    assert.equal(cache.set("huge", tooLarge, 100), false);
    assert.equal(store.size, 0);

    const disabled = createJsonCache<string>("off", 0);
    assert.equal(disabled.set("k", "v", 100), false);
    assert.equal(disabled.get("k", 100), null);
  });

  it("sanitizes invalid characters and caps storage key length at 128", () => {
    installMockMarin();
    const cache = createJsonCache<number>("my/cache_", 60);
    const key = cache.key(`${".hidden/key:".repeat(15)}`);
    assert.equal(key.length, 128);
    assert.match(key, /^[A-Za-z0-9._-]+$/);
    assert.equal(key.startsWith("."), false);
  });
});

describe("ARIB and Japanese broadcast title helpers", () => {
  it("strips enclosed ARIB symbols and short bracketed markers", () => {
    assert.equal(
      stripAribMarkers("🈟[新]灯台守のマリン #01「はじまりの光」［字］🈑"),
      "灯台守のマリン #01「はじまりの光」",
    );
    assert.equal(stripAribMarkers("「名探偵」スペシャル[SS][無料]"), "「名探偵」スペシャル");
    assert.equal(stripAribMarkers("【推しの子】 #01"), "【推しの子】 #01");
  });

  it("folds fullwidth ASCII and ideographic space", () => {
    assert.equal(foldFullwidth("ＴＯＫＹＯ　ＭＸ１　＃１２！"), "TOKYO MX1 #12!");
  });

  it("extracts series titles across EPG formats", () => {
    const cases: Array<[string, string]> = [
      ["[新]灯台守のマリン #01「はじまりの光」[字]", "灯台守のマリン"],
      ["🈟灯台守のマリン ＃０１「はじまりの光」🈑", "灯台守のマリン"],
      ["アニメ テスト作品 第12話[終]", "アニメ テスト作品"],
      ["【アニメ】テスト作品　＃１２　サブタイトル", "テスト作品"],
      ["［新］ドラマ「特別編」［字］［デ］", "ドラマ"],
      ["連続ドラマ 第十二回「再会」", "連続ドラマ"],
      ["Drama Show EP12 The End", "Drama Show"],
      ["Drama Show Episode 3", "Drama Show"],
      ["テスト作品(5)[再]", "テスト作品"],
      ["ニュース7", "ニュース7"],
      ["STEP UP 英会話", "STEP UP 英会話"],
      ["【推しの子】 #01", "【推しの子】"],
      ["「名探偵」スペシャル[SS][無料]", "「名探偵」スペシャル"],
      ["  タイトル　 -  #3", "タイトル"],
      ["#01", "#01"],
      ["[字]", "[字]"],
      ["映画　ザ・テスト【吹替版】", "映画 ザ・テスト"],
    ];

    for (const [raw, expected] of cases) {
      assert.equal(extractSeriesTitle(raw), expected, `input: ${raw}`);
    }
  });

  it("extracts episode suffixes or returns null", () => {
    assert.equal(
      extractEpisode("[新]灯台守のマリン #01「はじまりの光」[字]"),
      "#01「はじまりの光」",
    );
    assert.equal(extractEpisode("アニメ テスト作品 第12話[終]"), "第12話");
    assert.equal(extractEpisode("ニュース7"), null);
  });

  it("normalizes Japanese station names", () => {
    assert.equal(normalizeChannelName("ＴＯＫＹＯ　ＭＸ１"), "tokyomx");
    assert.equal(normalizeChannelName("BS11イレブン"), "bs11");
    assert.equal(normalizeChannelName("NHK総合1・東京"), "nhk総合");
    assert.equal(normalizeChannelName("ＮＨＫＥテレ１東京"), "nhkeテレ");
    assert.equal(normalizeChannelName("テレ東"), "テレビ東京");
    assert.equal(normalizeChannelName("日テレ1"), "日本テレビ");
    assert.equal(normalizeChannelName("テレ朝"), "テレビ朝日");
    assert.equal(normalizeChannelName("TBS1"), "tbs");
    assert.equal(normalizeChannelName("カンテレ"), "関西テレビ");
    assert.equal(normalizeChannelName("YTV"), "読売テレビ");
  });
});

describe("date and RFC 3339 helpers", () => {
  it("parses RFC 3339 timestamps including offsets and nanoseconds", () => {
    assert.equal(parseRfc3339Unix("2026-12-06T00:00:00Z"), 1_796_515_200);
    assert.equal(parseRfc3339Unix("2026-12-06T09:00:00+09:00"), 1_796_515_200);
    assert.equal(parseRfc3339Unix("2026-12-06 09:00:00.987654321+09:00"), 1_796_515_200);
    assert.equal(parseRfc3339Unix("2024-02-29T12:00:00Z"), 1_709_208_000);
    assert.equal(parseRfc3339Unix("2025-02-29T12:00:00Z"), null);
    assert.equal(parseRfc3339Unix("not-a-timestamp"), null);
    assert.equal(parseRfc3339Unix(""), null);
  });

  it("formats JST dates with optional late-night dayBoundaryHour", () => {
    // 2026-12-06T02:30:00+09:00 (2026-12-05T17:30:00Z)
    const lateNight = parseRfc3339Unix("2026-12-06T02:30:00+09:00");
    assert.notEqual(lateNight, null);
    assert.equal(formatJstDate(lateNight as number), "2026-12-06");
    assert.equal(formatJstDate(lateNight as number, 5), "2026-12-05");

    // 2026-12-06T05:00:00+09:00 stays on 2026-12-06 even with boundary=5
    const fiveAm = parseRfc3339Unix("2026-12-06T05:00:00+09:00");
    assert.equal(formatJstDate(fiveAm as number, 5), "2026-12-06");

    assert.throws(() => formatJstDate(Number.NaN), RangeError);
  });
});

describe("normalizeHostPath", () => {
  it("normalizes Windows extended-length drive and UNC paths", () => {
    assert.equal(
      normalizeHostPath("\\\\?\\C:\\Users\\marin\\Captures\\a.png", "windows"),
      "C:/Users/marin/Captures/a.png",
    );
    assert.equal(
      normalizeHostPath("\\\\?\\UNC\\server\\share\\a.png", "windows"),
      "\\\\server\\share\\a.png",
    );
    assert.equal(normalizeHostPath("/Users/marin/a.png", "macos"), "/Users/marin/a.png");

    installMockMarin("windows");
    assert.equal(normalizeHostPath("D:\\Videos\\capture.png"), "D:/Videos/capture.png");
  });
});

describe("Base64 helpers", () => {
  it("round-trips binary data of all lengths", () => {
    for (const len of [0, 1, 2, 3, 4, 31, 256]) {
      const input = new Uint8Array(len);
      for (let i = 0; i < len; i++) input[i] = (i * 73 + 19) & 0xff;
      const encoded = bytesToBase64(input);
      const decoded = base64ToBytes(encoded);
      assert.deepEqual(decoded, input, `length ${len}`);
    }
    assert.deepEqual(base64ToBytes("  a G V s \n b G 8 = "), new TextEncoder().encode("hello"));
    assert.throws(() => base64ToBytes("a==="));
    assert.throws(() => base64ToBytes("ab=c"));
    assert.throws(() => base64ToBytes("ab$c"));
  });
});

describe("buildMultipartFormData", () => {
  it("encodes text and binary file parts without corrupting bytes", () => {
    const pngSignature = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const { contentType, body } = buildMultipartFormData(
      [
        {
          name: "payload_json",
          value: JSON.stringify({ content: "キャプチャ保存" }),
          contentType: "application/json",
        },
        {
          name: "files[0]",
          filename: 'capture "01".png',
          contentType: "image/png",
          value: pngSignature,
        },
      ],
      "testBoundary123",
    );

    assert.equal(contentType, "multipart/form-data; boundary=testBoundary123");
    const rawText = new TextDecoder("latin1").decode(body);
    assert.match(rawText, /Content-Disposition: form-data; name="payload_json"\r\n/);
    assert.match(rawText, /Content-Type: application\/json\r\n\r\n/);
    assert.match(
      rawText,
      /Content-Disposition: form-data; name="files\[0\]"; filename="capture \\"01\\"\.png"\r\nContent-Type: image\/png\r\n\r\n/,
    );
    assert.equal(rawText.endsWith("\r\n--testBoundary123--\r\n"), true);

    // Locate PNG magic bytes inside the binary body
    let foundPng = false;
    for (let i = 0; i <= body.length - pngSignature.length; i++) {
      if (pngSignature.every((b, idx) => body[i + idx] === b)) {
        foundPng = true;
        break;
      }
    }
    assert.equal(foundPng, true);
    assert.throws(() => buildMultipartFormData([], "bad\r\nboundary"));
  });
});

describe("Discord IPC framing", () => {
  it("encodes and decodes pipelined frames and handles partial buffers", () => {
    const handshake = encodeDiscordIpcFrame(DiscordIpcOpcode.HANDSHAKE, {
      v: 1,
      client_id: "1234567890",
    });
    const activity = encodeDiscordIpcFrame(DiscordIpcOpcode.FRAME, {
      cmd: "SET_ACTIVITY",
      args: { pid: 42, activity: { details: "灯台守のマリン #07" } },
      nonce: "n-1",
    });

    // Incomplete header and incomplete body return null
    assert.equal(decodeDiscordIpcFrame(handshake.subarray(0, 4)), null);
    assert.equal(decodeDiscordIpcFrame(handshake.subarray(0, handshake.byteLength - 1)), null);

    // Pipelined buffer with two back-to-back frames
    const combined = new Uint8Array(handshake.byteLength + activity.byteLength);
    combined.set(handshake, 0);
    combined.set(activity, handshake.byteLength);

    const first = decodeDiscordIpcFrame(combined);
    assert.notEqual(first, null);
    assert.equal(first?.opcode, DiscordIpcOpcode.HANDSHAKE);
    assert.deepEqual(first?.payload, { v: 1, client_id: "1234567890" });
    assert.equal(first?.bytesConsumed, handshake.byteLength);

    const second = decodeDiscordIpcFrame(combined.subarray(first?.bytesConsumed ?? 0));
    assert.notEqual(second, null);
    assert.equal(second?.opcode, DiscordIpcOpcode.FRAME);
    assert.deepEqual(second?.payload, {
      cmd: "SET_ACTIVITY",
      args: { pid: 42, activity: { details: "灯台守のマリン #07" } },
      nonce: "n-1",
    });
    assert.equal(second?.bytesConsumed, activity.byteLength);
  });
});

describe("program-toolkit reference example", () => {
  it("exercises overlay, panel, command, and hook worlds", async () => {
    installMockMarin();
    await toolkitPlugin.configure?.({
      overlay_corner: "bottom-left",
      max_recent_captures: 3,
      notify_on_program_change: true,
    });

    const ctx: PlayerContext = {
      extensionId: "inspector",
      plugin: marin.plugin,
      app: marin.app,
      program: {
        name: "[新]灯台守のマリン #07「霧の夜に」",
        service: "NHK総合1・東京",
        broadcastTime: "2026-12-06T21:00:00+09:00",
        description: "霧の夜に灯台を守る物語。",
        extended: {},
        genres: ["アニメ／特撮"],
        startAt: "2026-12-06T21:00:00+09:00",
        durationMs: 1_800_000,
        serviceId: 1024,
        networkId: 32736,
        eventId: 7,
        channelType: "GR",
      },
      nextProgram: null,
      enrichment: {
        work: "灯台守のマリン",
        episode: "7",
        subtitle: "霧の夜に",
        tags: ["アニメ"],
        extra: {},
      },
      playback: {
        mode: "live",
        paused: false,
        positionMs: 450_000,
        durationMs: 1_800_000,
        serviceItemId: 3273601024,
        recording: true,
        source: "http://mirakurun:40772/api/services/3273601024/stream",
      },
      captionText: "字幕テスト",
      chapters: [{ startMs: 0, endMs: 90_000, kind: "main", title: "OP" }],
    };

    const items = await toolkitPlugin.overlays?.["status-badge"]?.render(ctx);
    assert.equal(items?.length, 1);
    assert.equal(items?.[0]?.corner, "bottom-left");
    assert.equal(items?.[0]?.text, "灯台守のマリン");

    await toolkitPlugin.hooks?.["activity-tracker"]?.onEvent(
      {
        type: "capture-saved",
        path: "/tmp/capture-01.png",
        meta: {
          work: "灯台守のマリン",
          episode: "7",
          subtitle: "霧の夜に",
          tags: ["アニメ"],
          extra: {},
          program: ctx.program?.name ?? null,
          service: "NHK総合1・東京",
          source: "http://localhost:40772/api/services/3273601024/stream",
          pts90k: 90_000,
          broadcastTime: "2026-12-06T21:00:00+09:00",
          capturedAt: "2026-12-06T21:07:30+09:00",
          width: 1920,
          height: 1080,
        },
      },
      ctx,
    );

    await toolkitPlugin.panels?.inspector?.onAction?.(
      "save-note",
      { id: "note", value: "神回" },
      ctx,
    );

    const view = await toolkitPlugin.panels?.inspector?.render(ctx);
    assert.equal(view?.title, "灯台守のマリン");
    assert.equal((view?.badges?.length ?? 0) >= 2, true);
    assert.equal(view?.inputs?.length, 2);
    assert.equal(view?.items?.length, 1);
    assert.equal((view?.actions?.length ?? 0) >= 3, true);
    assert.equal(view?.links?.length, 1);
    assert.equal(
      view?.rows?.some((r) => r.label === "Note" && r.value === "神回"),
      true,
    );

    await toolkitPlugin.commands?.["copy-summary"]?.run(ctx);
  });
});
