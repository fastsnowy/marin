//! Japanese EPG titles: one spelling for characters ARIB text writes in several widths, the series
//! and episode parts of a title, and the key the library groups series by.

/// Characters U+FF61 to U+FF9D (half-width katakana and punctuation) as full-width.
const HALF_KANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン";

/// Bracketed words that mark how a programme airs, not what it is: stripped from `()`, `〈〉`,
/// `《》` and `【】` anywhere in a title (`[...]` always is). The single letters are the ones
/// EPGStation and KonomiTV map ARIB's enclosed characters to.
const MARKERS: &[&str] = &[
    "新", "終", "再", "字", "デ", "二", "解", "双", "多", "吹", "映", "生", "無", "料", "無料", "天", "交", "手", "初", "前", "後", "声",
    "販", "配", "秘", "鍵", "ほか",
    "演", "s", "ss", "hv", "sd", "n", "b", "w", "mv", "pv", "p", "ppv", "5.1", "字幕", "字幕版", "吹替", "吹替版", "吹き替え",
    "吹き替え版", "日本語吹替版", "二か国語", "二ヶ国語", "再放送", "リマスター版", "デジタルリマスター版", "hdリマスター版",
    "ノーカット版", "完全版",
];

/// Folds what ARIB EPG text spells in several ways to one, as KonomiTV's `formatString` does:
/// full-width letters, digits and symbols (`ＡＢＣ１２３＃（）`) to ASCII and the ideographic space
/// to a space, except `！？＊～`, which stay full-width (and `!?*~` become them); `♯` to `#`; the
/// wave dash `〜` to `～`; and half-width katakana (`ｶﾞﾝﾀﾞﾑ`) to full-width with the voiced marks
/// composed. `【】「」『』` and other characters stay.
pub fn fold_width(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let code = c as u32;
        let folded = match code {
            0xFF01..=0xFF5E => char::from_u32(code - 0xFF01 + 0x21).unwrap_or(c),
            0x3000 => ' ',
            0x266F => '#',
            0xFF61..=0xFF9D => HALF_KANA.chars().nth((code - 0xFF61) as usize).unwrap_or(c),
            0xFF9E => '゛',
            0xFF9F => '゜',
            _ => c,
        };
        let folded = match folded {
            '!' => '！',
            '?' => '？',
            '*' => '＊',
            '~' | '〜' => '～',
            other => other,
        };
        let composed = match (code, chars.peek()) {
            (0xFF61..=0xFF9D, Some(&'ﾞ')) => voiced(folded),
            (0xFF61..=0xFF9D, Some(&'ﾟ')) => semi_voiced(folded),
            _ => None,
        };
        match composed {
            Some(k) => {
                chars.next();
                out.push(k);
            }
            None => out.push(folded),
        }
    }
    out
}

fn voiced(c: char) -> Option<char> {
    if "カキクケコサシスセソタチツテトハヒフヘホ".contains(c) {
        char::from_u32(c as u32 + 1)
    } else if c == 'ウ' {
        Some('ヴ')
    } else {
        None
    }
}

fn semi_voiced(c: char) -> Option<char> {
    "ハヒフヘホ".contains(c).then(|| char::from_u32(c as u32 + 2)).flatten()
}

/// Frame names a broadcaster puts before a work's title in `「」`: `アニメ「作品」#1` is `作品`.
const FRAMES: &[&str] = &["劇場版アニメ", "劇場アニメ", "アニメ", "映画", "金曜ロードショー", "日5"];

/// The series name of an EPG title, width-folded ([`fold_width`]): broadcast markers (`[新]`,
/// `［字］`, `(再)`, `〈吹〉`, `🈑`, `【...】` at either end or naming a marker), a leading frame
/// name (`アニメ　作品`, `アニメ「作品」`; `劇場版「作品」` is `劇場版 作品`), the episode number
/// and everything after it (`#12`, `♯12`, `第12話`, `第壱話`, `EP12`, `Episode 12`, `(12)`,
/// `「subtitle」`, `▽`, `◆`) are removed and whitespace collapsed. A season (`第2期`, `Season 2`)
/// stays part of the series. Falls back to the folded input when nothing would be left.
pub fn extract_series_title(raw: &str) -> String {
    let folded = fold_width(raw);
    let stripped = strip_markers(&folded);
    if let Some(work) = framed_work(&stripped) {
        return work;
    }
    let unframed = strip_frame_word(&stripped);
    let base = match episode_start(unframed) {
        Some(cut) => &unframed[..cut],
        None => unframed,
    };
    let base = strip_lenticular(base);
    let base = base.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '-' | ':' | '/' | '・'));
    let title = collapse_whitespace(base);
    if title.is_empty() { collapse_whitespace(&folded) } else { title }
}

/// `アニメ「作品」...` as `作品` and `劇場版「作品」...` as `劇場版 作品`: the work in the brackets
/// right after a frame name.
fn framed_work(s: &str) -> Option<String> {
    let s = s.trim_start();
    let (frame, rest) = std::iter::once("劇場版").chain(FRAMES.iter().copied()).find_map(|f| Some((f, s.strip_prefix(f)?.trim_start())))?;
    let close = match rest.chars().next()? {
        '「' => '」',
        '『' => '』',
        _ => return None,
    };
    let inner = &rest['「'.len_utf8()..];
    let work = collapse_whitespace(&inner[..inner.find(close)?]);
    match (work.is_empty(), frame) {
        (true, _) => None,
        (false, "劇場版") => Some(format!("劇場版 {work}")),
        (false, _) => Some(work),
    }
}

/// `アニメ　作品 #1` without `アニメ` and the space after it. Other frame names stay: `映画　作品`
/// is often the work's whole title.
fn strip_frame_word(s: &str) -> &str {
    s.trim_start()
        .strip_prefix("アニメ")
        .filter(|rest| rest.starts_with(char::is_whitespace) && !rest.trim().is_empty())
        .unwrap_or(s)
}

/// The episode part of an EPG title that [`extract_series_title`] removes, e.g.
/// `#01「はじまりの光」` or `第12話`, width-folded and without broadcast markers.
pub fn extract_episode(raw: &str) -> Option<String> {
    let stripped = strip_markers(&fold_width(raw));
    let cut = episode_start(&stripped)?;
    let episode = collapse_whitespace(&stripped[cut..]);
    (!episode.is_empty()).then_some(episode)
}

/// What the library groups series by: two series names with one key are one series. The name is
/// width-folded and lowercased, a season is spelled one way (`第2期`, `第二期`, `2期`,
/// `Season 2`, `2nd Season` and `シーズン2` alike), and spaces and punctuation (`・`, `〜`, `!`)
/// are dropped, so `ＳＴＥＰ　ＵＰ！` and `Step Up` match.
pub fn series_key(series: &str) -> String {
    let folded = fold_width(series).to_lowercase();
    let seasoned = canonical_seasons(&folded);
    let key: String = seasoned.chars().filter(|c| c.is_alphanumeric()).collect();
    if key.is_empty() { seasoned.split_whitespace().collect() } else { key }
}

/// Rewrites each season expression in `s` (already folded and lowercased) as `season<n>`.
fn canonical_seasons(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if let Some((n, len)) = season_at(&s[i..]) {
            out.push_str(&format!(" season{n} "));
            i += len;
            continue;
        }
        let c = s[i..].chars().next().expect("in bounds");
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// A season expression at the start of `s`: its number and byte length.
fn season_at(s: &str) -> Option<(u32, usize)> {
    // 第2期 / 第二期 / 2期 / 第2シーズン
    let (body, prefix) = s.strip_prefix('第').map_or((s, 0), |rest| (rest, '第'.len_utf8()));
    if let Some((n, len)) = leading_number(body) {
        let rest = &body[len..];
        for suffix in ["期", "シーズン"] {
            // A bare kanji `一期` is a word (`一期一会`); `2期` and `第二期` are seasons.
            let bare_ok = suffix == "期" && body.starts_with(|c: char| c.is_ascii_digit());
            if rest.starts_with(suffix) && (prefix > 0 || bare_ok) {
                return Some((n, prefix + len + suffix.len()));
            }
        }
        // 2nd season / 2nd シーズン
        let ordinal = ["st", "nd", "rd", "th"].into_iter().find(|o| rest.starts_with(o) && prefix == 0);
        if let Some(o) = ordinal {
            let after = &rest[o.len()..];
            let spaced = after.len() - after.trim_start().len();
            for word in ["season", "シーズン"] {
                if after.trim_start().starts_with(word) {
                    return Some((n, len + o.len() + spaced + word.len()));
                }
            }
        }
    }
    // season 2 / シーズン2
    if prefix == 0 {
        for word in ["season", "シーズン"] {
            if let Some(after) = s.strip_prefix(word) {
                let spaced = after.len() - after.trim_start_matches([' ', '.']).len();
                if let Some((n, len)) = leading_number(&after[spaced..]) {
                    return Some((n, word.len() + spaced + len));
                }
            }
        }
    }
    None
}

/// Arabic digits, or kanji numerals up to 99 (`二`, `十二`, `二十`), at the start of `s`: the
/// value and the byte length.
fn leading_number(s: &str) -> Option<(u32, usize)> {
    let digits = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if digits > 0 {
        return s[..digits].parse().ok().map(|n| (n, digits));
    }
    let kanji = |c: char| "〇一二三四五六七八九".find(c).map(|i| (i / '一'.len_utf8()) as u32);
    let mut value = 0;
    let mut pending: Option<u32> = None;
    let mut len = 0;
    for c in s.chars() {
        if c == '十' {
            value += pending.take().unwrap_or(1) * 10;
        } else if let Some(d) = kanji(c) {
            if pending.is_some() {
                break;
            }
            pending = Some(d);
        } else {
            break;
        }
        len += c.len_utf8();
    }
    (len > 0).then(|| (value + pending.unwrap_or(0), len))
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

fn is_marker(content: &str) -> bool {
    let content = content.trim().to_lowercase();
    MARKERS.contains(&content.as_str())
}

/// Removes broadcast markers anywhere, as EPGStation's `deleteBrackets` and EDCB's `$Title2$` do:
/// every `[...]` / `［...］`,
/// `(...)`, `（...）`, `〈...〉`, `《...》` and `【...】` naming a marker, and the enclosed
/// letters and ideographs ARIB text uses for them (`🈑`, `🅂`, `㊙`, `⚿`, U+1F100–1F1E5 and
/// U+1F200–1F2FF).
fn strip_markers(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if matches!(c as u32, 0x1F100..=0x1F1E5 | 0x1F200..=0x1F2FF | 0x3299 | 0x26BF) {
            out.push(' ');
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let close = match c {
            '[' => Some(']'),
            '［' => Some('］'),
            '(' => Some(')'),
            '（' => Some('）'),
            '〈' => Some('〉'),
            '《' => Some('》'),
            '【' => Some('】'),
            _ => None,
        };
        if let Some(close) = close {
            let inner = &rest[c.len_utf8()..];
            if let Some(end) = inner.find(close) {
                let content = &inner[..end];
                let square = matches!(c, '[' | '［');
                let any = square && !content.is_empty() && !content.contains(['[', '［']);
                if any || is_marker(content) {
                    out.push(' ');
                    rest = &inner[end + close.len_utf8()..];
                    continue;
                }
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// Byte offset where the episode part of a title starts, if any, and only after some title text.
fn episode_start(s: &str) -> Option<usize> {
    let starts_episode = |i: usize, c: char| -> bool {
        let after = &s[i + c.len_utf8()..];
        match c {
            '#' | '＃' => after.trim_start().chars().next().is_some_and(is_digit),
            '第' => {
                let numeral_end = after
                    .find(|c: char| !(is_digit(c) || "〇一二三四五六七八九十百千壱弐参拾".contains(c)))
                    .unwrap_or(after.len());
                numeral_end > 0 && after[numeral_end..].chars().next().is_some_and(|c| "話回夜章部弾幕巻集".contains(c))
            }
            '「' | '『' | '▽' | '▼' | '◇' | '◆' | '■' | '□' => true,
            '(' | '（' => {
                let digits_end = after.find(|c: char| !is_digit(c)).unwrap_or(after.len());
                digits_end > 0 && after[digits_end..].starts_with([')', '）'])
            }
            'E' | 'e' => {
                let prev_alnum = s[..i].chars().next_back().is_some_and(|p| p.is_ascii_alphanumeric());
                if prev_alnum {
                    return false;
                }
                let word = &s[i..];
                let rest = if word.len() >= 7 && word[..7].eq_ignore_ascii_case("episode") {
                    &word[7..]
                } else if word.len() >= 2 && word[..2].eq_ignore_ascii_case("ep") {
                    &word[2..]
                } else {
                    return false;
                };
                rest.trim_start_matches([' ', '.', '#']).chars().next().is_some_and(is_digit)
            }
            _ => false,
        }
    };
    s.char_indices().find(|&(i, c)| !s[..i].trim().is_empty() && starts_episode(i, c)).map(|(i, _)| i)
}

/// Removes `【...】` from either end unless that would leave nothing (`【推しの子】` is a title).
fn strip_lenticular(s: &str) -> &str {
    let mut s = s.trim();
    loop {
        if let Some(rest) = s.strip_prefix('【')
            && let Some(end) = rest.find('】')
        {
            let after = rest[end + '】'.len_utf8()..].trim();
            if !after.is_empty() {
                s = after;
                continue;
            }
        }
        if let Some(rest) = s.strip_suffix('】')
            && let Some(open) = rest.rfind('【')
        {
            let before = rest[..open].trim();
            if !before.is_empty() {
                s = before;
                continue;
            }
        }
        return s;
    }
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_width_kana_table_covers_its_range() {
        assert_eq!(HALF_KANA.chars().count(), 0xFF9D - 0xFF61 + 1);
    }

    #[test]
    fn widths_fold_to_one_spelling() {
        assert_eq!(fold_width("ＳＴＥＰ　ＵＰ！　＃１２（再）?"), "STEP UP！ #12(再)？");
        assert_eq!(fold_width("♯3 a~b〜c～d *"), "#3 a～b～c～d ＊");
        assert_eq!(fold_width("ｶﾞﾝﾀﾞﾑ ﾊﾟﾗﾚﾙ ｳﾞｨﾗ ｱｲｳ"), "ガンダム パラレル ヴィラ アイウ");
        assert_eq!(fold_width("ｱﾞ ﾞ"), "ア゛ ゛");
        assert_eq!(fold_width("【推しの子】「題」"), "【推しの子】「題」");
    }

    #[test]
    fn series_titles_from_real_epg_names() {
        let cases = [
            ("[新]灯台守のマリン #01「はじまりの光」[字]", "灯台守のマリン"),
            ("アニメ テスト作品 第12話[終]", "テスト作品"),
            ("【アニメ】テスト作品　＃１２　サブタイトル", "テスト作品"),
            ("［新］ドラマ「特別編」［字］［デ］", "ドラマ"),
            ("連続ドラマ 第十二回「再会」", "連続ドラマ"),
            ("Drama Show EP12 The End", "Drama Show"),
            ("Drama Show Episode 3", "Drama Show"),
            ("テスト作品(5)[再]", "テスト作品"),
            ("ニュース7", "ニュース7"),
            ("STEP UP 英会話", "STEP UP 英会話"),
            ("【推しの子】 #01", "【推しの子】"),
            ("「名探偵」スペシャル[SS][無料]", "「名探偵」スペシャル"),
            ("  タイトル　 -  #3", "タイトル"),
            ("#01", "#01"),
            ("[字]", "[字]"),
            ("映画　ザ・テスト【吹替版】", "映画 ザ・テスト"),
            ("ＳＴＥＰ　ＵＰ　英会話（再）", "STEP UP 英会話"),
            ("映画〈吹〉ザ・テスト（字幕版）", "映画 ザ・テスト"),
            ("テスト作品【再】【字】 #3", "テスト作品"),
            ("テスト作品🈑🈞 #3", "テスト作品"),
            ("ﾃｽﾄ作品 第2期 #3", "テスト作品 第2期"),
            ("作品 Season 2 Episode 3", "作品 Season 2"),
            ("作品(仮)", "作品(仮)"),
            // KonomiTV, EPGStation and EDCB conventions.
            ("作品 ♯12「題」", "作品"),
            ("作品[ドラマ特区][字幕放送]", "作品"),
            ("作品㊙⚿🈀 #1", "作品"),
            ("作品(販)(ほか)", "作品"),
            ("作品!? 第壱話", "作品！？"),
            ("作品 ◆特集", "作品"),
            // Frame names (xpadev, denpa).
            ("アニメ「テスト作品」#3「題」", "テスト作品"),
            ("金曜ロードショー『テスト作品』[字]", "テスト作品"),
            ("劇場版「テスト作品」", "劇場版 テスト作品"),
            ("【字】アニメ　ＧＩＡＮＴ　ＫＩＬＬＩＮＧ「＃０６」", "GIANT KILLING"),
            ("アニメ もしドラ（１０）「みなみは」", "もしドラ"),
            ("映画 ザ・テスト", "映画 ザ・テスト"),
            ("アニメ", "アニメ"),
        ];
        for (raw, expected) in cases {
            assert_eq!(extract_series_title(raw), expected, "{raw}");
        }
    }

    #[test]
    fn episode_part() {
        assert_eq!(extract_episode("[新]灯台守のマリン #01「はじまりの光」[字]").as_deref(), Some("#01「はじまりの光」"));
        assert_eq!(extract_episode("アニメ テスト作品 第12話[終]").as_deref(), Some("第12話"));
        assert_eq!(extract_episode("テスト作品　＃１２（再）").as_deref(), Some("#12"));
        assert_eq!(extract_episode("ニュース7"), None);
    }

    #[test]
    fn spellings_of_one_series_share_a_key() {
        let same = [
            ["ＳＴＥＰ　ＵＰ！", "Step Up", "step-up"],
            ["作品 第2期", "作品 第二期", "作品2期"],
            ["作品 Season 2", "作品 2nd Season", "作品 シーズン2"],
            ["作品〜副題〜", "作品～副題～", "作品 ~副題~"],
            ["ﾃｽﾄ・ｼﾘｰｽﾞ", "テスト シリーズ", "テストシリーズ"],
            ["作品 第十二期", "作品 Season12", "作品 12th season"],
        ];
        for group in same {
            let keys: Vec<String> = group.iter().map(|t| series_key(t)).collect();
            assert!(keys.iter().all(|k| *k == keys[0]), "{group:?} -> {keys:?}");
        }
        assert_ne!(series_key("作品 第2期"), series_key("作品 第3期"));
        assert_ne!(series_key("作品 第2期"), series_key("作品"));
        assert_ne!(series_key("作品2"), series_key("作品 第2期"));
        assert_ne!(series_key("一期一会"), series_key("Season 1 一会"));
        assert_eq!(series_key("!!!"), "！！！");
    }

    #[test]
    fn kanji_numerals() {
        for (s, n) in [("二", 2), ("十", 10), ("十二", 12), ("二十", 20), ("二十三", 23), ("12", 12)] {
            assert_eq!(leading_number(s).map(|(n, _)| n), Some(n), "{s}");
        }
        assert_eq!(leading_number("期"), None);
    }
}
