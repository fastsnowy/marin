// Reads the work title and episode out of an EPG program name.
// "[新]灯台守のマリン #1「旅立ち」" -> work "灯台守のマリン", episode "1", tags ["新番組"].
// "灯台守のマリン　第９話「霧の夜に」" -> work "灯台守のマリン", episode "9".

const MARKER_RE = /[\[【]([^\]】]{1,3})[\]】]/g;
const EPISODE_RE = /(?:#|＃)\s*([0-9]+(?:\.[0-9]+)?)|第\s*([0-9]+)\s*[話回]/;

export function enrich(_id, program) {
  if (!program.name) {
    return { work: null, episode: null, tags: [] };
  }
  return parse(program.name);
}

function foldDigits(s) {
  return s.replace(/[０-９]/g, (ch) =>
    String.fromCharCode(ch.charCodeAt(0) - 0xff10 + 0x30),
  );
}

function parse(rawName) {
  const name = foldDigits(rawName);
  const tags = [];
  for (const match of name.matchAll(MARKER_RE)) {
    const label = match[1];
    if (label === "新") tags.push("新番組");
    else if (label === "終") tags.push("最終回");
    else if (label === "再") tags.push("再放送");
  }

  const clean = name.replace(MARKER_RE, "");
  const epMatch = EPISODE_RE.exec(clean);
  if (!epMatch) {
    return { work: null, episode: null, tags };
  }
  const episode = epMatch[1] ?? epMatch[2] ?? null;
  const work = clean.slice(0, epMatch.index).replace(/^[\s　]+|[\s　]+$/g, "");
  return {
    work: work.length > 0 ? work : null,
    episode,
    tags,
  };
}
