//! TTML parser for Apple Music / lrc.red / BetterLyrics / AMLL TTML documents.
//!
//! Handles word- and syllable-synced `<span begin="..." end="...">` elements,
//! line-synced `<p begin="...">` elements, and plain documents (`lrc:timing="None"`,
//! `itunes:timing="none"`, or degenerate all-00:00.00 timestamps).
use std::borrow::Cow;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::lrc::{build_from_timed_lines, group_syllables, round3};
use crate::text::{is_meta_line, py_isspace};
use crate::{Line, LyricsResult, Word};

const MAX_TTML_DEPTH: usize = 64;
const MAX_TTML_PARAGRAPHS: usize = 5_000;

/// True when `raw` starts with a TTML `<tt` root (optionally preceded by BOM / XML declaration).
pub fn looks_like_ttml(raw: &str) -> bool {
    let s = raw.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if s.len() >= 3 && s[..3].eq_ignore_ascii_case("<tt") {
        return s.as_bytes().get(3).is_none_or(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/'));
    }
    if s.len() >= 5 && s[..5].eq_ignore_ascii_case("<?xml") {
        if let Some(end) = s.find("?>") {
            let after = s[end + 2..].trim_start();
            return after.len() >= 3 && after[..3].eq_ignore_ascii_case("<tt");
        }
    }
    false
}

/// Parse a TTML clock expression into seconds:
/// `12.5`, `12.5s`, `1:02.345`, `00:01:02.345`.
pub fn parse_clock(raw: &str) -> Option<f64> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    let value = value.strip_suffix('s').or_else(|| value.strip_suffix('S')).unwrap_or(value);
    let parts: Vec<&str> = value.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let (last, rest) = parts.split_last()?;
    let mut seconds: f64 = last.parse().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    for (unit, scale) in rest.iter().rev().zip([60.0, 3600.0]) {
        let n: u32 = unit.parse().ok()?;
        seconds += f64::from(n) * scale;
    }
    seconds.is_finite().then_some(seconds)
}

#[derive(Clone)]
struct SpanFrame {
    skip: bool,
    is_bg: bool,
    begin: Option<f64>,
    end: Option<f64>,
    buf: String,
    emitted_child: bool,
}

#[derive(Clone)]
struct Syllable {
    text: String,
    begin: Option<f64>,
    end: Option<f64>,
}

struct Paragraph {
    begin: Option<f64>,
    end: Option<f64>,
    lead: Vec<Syllable>,
    bg: Vec<Syllable>,
}

impl Paragraph {
    fn push_text(target: &mut Vec<Syllable>, raw: &str, begin: Option<f64>, end: Option<f64>) {
        if raw.is_empty() {
            return;
        }
        let cleaned = raw.replace(['\r', '\n', '\t'], " ");
        if cleaned.chars().all(py_isspace) {
            if let Some(prev) = target.last_mut()
                && !prev.text.chars().last().is_some_and(py_isspace)
            {
                prev.text.push(' ');
            }
            return;
        }
        let starts_ws = cleaned.chars().next().is_some_and(py_isspace);
        let ends_ws = cleaned.chars().last().is_some_and(py_isspace);
        if starts_ws
            && let Some(prev) = target.last_mut()
            && !prev.text.chars().last().is_some_and(py_isspace)
        {
            prev.text.push(' ');
        }
        let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            return;
        }
        let mut text = collapsed;
        if ends_ws {
            text.push(' ');
        }
        target.push(Syllable { text, begin, end });
    }
}

fn attr_value(e: &BytesStart<'_>, local: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        let key_bytes = attr.key.as_ref();
        let key = std::str::from_utf8(key_bytes).ok()?;
        let name = key.rsplit_once(':').map_or(key, |(_, n)| n);
        if name.eq_ignore_ascii_case(local) {
            let val = attr.unescape_value().ok()?;
            return Some(val.into_owned());
        }
    }
    None
}

fn local_name(name: &[u8]) -> Cow<'_, str> {
    let s = String::from_utf8_lossy(name);
    match s.rsplit_once(':') {
        Some((_, local)) => Cow::Owned(local.to_ascii_lowercase()),
        None => Cow::Owned(s.to_ascii_lowercase()),
    }
}

fn is_non_lyric_role(role: &str) -> bool {
    let r = role.trim();
    !r.is_empty() && !r.eq_ignore_ascii_case("x-bg")
}

fn resolve_entity(name: &str) -> Option<String> {
    if let Some(ch) = quick_xml::escape::resolve_xml_entity(name) {
        return Some(ch.to_owned());
    }
    let decoded = if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
    } else if let Some(dec) = name.strip_prefix('#') {
        dec.parse::<u32>().ok().and_then(char::from_u32)
    } else {
        None
    };
    decoded.map(|c| c.to_string())
}

fn finalize_word_line(p: &Paragraph, syllables: &[Syllable]) -> Option<Line> {
    let line_start = p.begin.or_else(|| syllables.iter().find_map(|s| s.begin))?;
    let line_end = p.end.unwrap_or(line_start);

    let mut timed: Vec<(String, f64, f64)> = Vec::with_capacity(syllables.len());
    let mut cursor = line_start;
    for (idx, syl) in syllables.iter().enumerate() {
        let start = syl.begin.unwrap_or(cursor);
        let next_start = syllables[idx + 1..].iter().find_map(|s| s.begin);
        let mut end = syl.end.or(next_start).unwrap_or_else(|| line_end.max(start));
        if end < start {
            end = start;
        }
        // Zero-duration untimed trailing chunk (rare plain text inside timed paragraph)
        cursor = end;
        timed.push((syl.text.clone(), start, end));
    }

    let plain: String = timed.iter().map(|(x, _, _)| x.as_str()).collect();
    let trimmed = plain.trim();
    if trimmed.is_empty() || trimmed == "." || is_meta_line(trimmed) {
        return None;
    }

    let mut words: Vec<Word> = group_syllables(&timed);
    if let Some(last) = words.last_mut() {
        last.x = last.x.trim_end().to_owned();
    }
    words.retain(|w| !w.x.is_empty());
    if words.is_empty() {
        return None;
    }
    // Guarantee non-zero sweep duration on the final word when source omits `end`
    let last_end = words.last().map(|w| w.e).unwrap_or(line_start);
    let end = line_end.max(last_end);
    if let Some(last) = words.last_mut()
        && last.e <= last.s
    {
        last.e = round3(end.max(last.s + 0.05));
    }
    Some(Line::words(round3(line_start), round3(end.max(line_start)), words, false))
}

/// Parse a TTML document into a `LyricsResult` attributed to `source`.
/// Returns `None` if the document is invalid or has no usable lyrics.
pub fn parse_ttml(raw: &str, source: &str, duration: f64) -> Option<LyricsResult> {
    let input = raw.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if input.is_empty() {
        return None;
    }
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(false);

    struct ParserState {
        saw_tt: bool,
        timing_none: bool,
        depth: usize,
        in_p: bool,
        cur_p: Option<Paragraph>,
        spans: Vec<SpanFrame>,
        paragraphs: Vec<Paragraph>,
    }

    impl ParserState {
        fn on_start(&mut self, e: &BytesStart<'_>, is_empty: bool) -> Result<(), ()> {
            self.depth += 1;
            if self.depth > MAX_TTML_DEPTH {
                return Err(());
            }
            let qname = e.name();
            let name = local_name(qname.as_ref());
            if name == "tt" {
                self.saw_tt = true;
                if let Some(timing) = attr_value(e, "timing")
                    && timing.trim().eq_ignore_ascii_case("none")
                {
                    self.timing_none = true;
                }
            } else if name == "p" && self.saw_tt && !is_empty {
                if self.paragraphs.len() >= MAX_TTML_PARAGRAPHS {
                    return Err(());
                }
                self.in_p = true;
                self.spans.clear();
                self.cur_p = Some(Paragraph {
                    begin: attr_value(e, "begin").and_then(|v| parse_clock(&v)),
                    end: attr_value(e, "end").and_then(|v| parse_clock(&v)),
                    lead: Vec::new(),
                    bg: Vec::new(),
                });
            } else if self.in_p && name == "span" && !is_empty {
                if let Some(parent) = self.spans.last_mut() {
                    if !parent.buf.is_empty() {
                        if let Some(p) = self.cur_p.as_mut()
                            && !parent.skip
                        {
                            let target = if parent.is_bg { &mut p.bg } else { &mut p.lead };
                            Paragraph::push_text(target, &parent.buf, parent.begin, parent.end);
                        }
                        parent.buf.clear();
                    }
                    parent.emitted_child = true;
                }
                let parent_skip = self.spans.last().is_some_and(|s| s.skip);
                let parent_bg = self.spans.last().is_some_and(|s| s.is_bg);
                let role = attr_value(e, "role").unwrap_or_default();
                let is_bg = parent_bg || role.trim().eq_ignore_ascii_case("x-bg");
                let skip = parent_skip || is_non_lyric_role(&role);
                let begin = attr_value(e, "begin").and_then(|v| parse_clock(&v));
                let end = attr_value(e, "end").and_then(|v| parse_clock(&v));
                self.spans.push(SpanFrame { skip, is_bg, begin, end, buf: String::new(), emitted_child: false });
            } else if self.in_p && name == "br" && !self.spans.last().is_some_and(|s| s.skip) {
                if let Some(frame) = self.spans.last_mut() {
                    frame.buf.push(' ');
                } else if let Some(p) = self.cur_p.as_mut() {
                    Paragraph::push_text(&mut p.lead, " ", None, None);
                }
            }
            if is_empty {
                self.depth = self.depth.saturating_sub(1);
            }
            Ok(())
        }

        fn flush_span(&mut self) {
            let Some(frame) = self.spans.pop() else { return };
            if frame.skip || frame.buf.is_empty() {
                return;
            }
            if let Some(p) = self.cur_p.as_mut() {
                let target = if frame.is_bg { &mut p.bg } else { &mut p.lead };
                let (begin, end) = if frame.emitted_child { (None, None) } else { (frame.begin, frame.end) };
                Paragraph::push_text(target, &frame.buf, begin, end);
            }
        }

        fn push_chunk(&mut self, text: &str) {
            if let Some(frame) = self.spans.last_mut() {
                if !frame.skip {
                    frame.buf.push_str(text);
                }
            } else if let Some(p) = self.cur_p.as_mut() {
                Paragraph::push_text(&mut p.lead, text, None, None);
            }
        }
    }

    let mut st = ParserState {
        saw_tt: false,
        timing_none: false,
        depth: 0,
        in_p: false,
        cur_p: None,
        spans: Vec::new(),
        paragraphs: Vec::new(),
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => st.on_start(&e, false).ok()?,
            Ok(Event::Empty(e)) => st.on_start(&e, true).ok()?,
            Ok(Event::End(e)) => {
                st.depth = st.depth.saturating_sub(1);
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if st.in_p && name == "span" {
                    st.flush_span();
                } else if st.in_p && name == "p" {
                    if let Some(p) = st.cur_p.take() {
                        st.paragraphs.push(p);
                    }
                    st.spans.clear();
                    st.in_p = false;
                }
            }
            Ok(Event::Text(e)) => {
                if st.cur_p.is_some() {
                    let s = e.decode().ok()?;
                    st.push_chunk(&s);
                }
            }
            Ok(Event::CData(e)) => {
                if st.cur_p.is_some() {
                    let s = String::from_utf8_lossy(e.as_ref());
                    st.push_chunk(&s);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if st.cur_p.is_some()
                    && let Ok(name) = e.decode()
                    && let Some(resolved) = resolve_entity(&name)
                {
                    st.push_chunk(&resolved);
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
    }

    let ParserState { saw_tt, timing_none, paragraphs, .. } = st;

    if !saw_tt || paragraphs.is_empty() {
        return None;
    }

    // Plain text fallback (also used when timing is "None" or all timestamps are 0).
    let plain_texts: Vec<String> = paragraphs
        .iter()
        .filter_map(|p| {
            let chosen = if !p.lead.is_empty() { &p.lead } else { &p.bg };
            let text: String = chosen.iter().map(|s| s.text.as_str()).collect();
            let text = text.trim();
            (!text.is_empty() && text != "." && !is_meta_line(text)).then(|| text.to_owned())
        })
        .collect();

    let plain_result = || {
        if plain_texts.is_empty() {
            return None;
        }
        let lines = crate::plain_lines(&plain_texts.join("\n"));
        Some(LyricsResult::found(source, "plain", lines))
    };

    if timing_none {
        return plain_result();
    }

    // Check for degenerate documents where >= 2 timed lines are all pinned at 00:00.00.
    let timed_starts: Vec<i64> = paragraphs
        .iter()
        .filter_map(|p| {
            let chosen = if !p.lead.is_empty() { &p.lead } else { &p.bg };
            if chosen.is_empty() {
                return None;
            }
            p.begin.or_else(|| chosen.iter().find_map(|s| s.begin)).map(|s| (s * 1000.0).round() as i64)
        })
        .collect();
    if timed_starts.len() >= 2 && timed_starts.iter().all(|&ms| ms == 0) {
        return plain_result();
    }

    let has_word_timings = paragraphs.iter().any(|p| {
        let chosen = if !p.lead.is_empty() { &p.lead } else { &p.bg };
        chosen.iter().any(|s| s.begin.is_some())
    });

    if has_word_timings {
        let mut lines: Vec<Line> = Vec::new();
        for p in &paragraphs {
            let chosen = if !p.lead.is_empty() { &p.lead } else { &p.bg };
            if chosen.iter().any(|s| s.begin.is_some()) {
                if let Some(line) = finalize_word_line(p, chosen) {
                    lines.push(line);
                }
            } else if let Some(start) = p.begin {
                let text: String = chosen.iter().map(|s| s.text.as_str()).collect();
                let text = text.trim();
                if !text.is_empty() && text != "." && !is_meta_line(text) {
                    lines.extend(build_from_timed_lines(&[(start, text.to_owned())], duration));
                }
            }
        }
        lines.sort_by(|a, b| a.start().total_cmp(&b.start()));
        if !lines.is_empty() {
            // Only mark as "word" when at least one line actually carries non-interpolated word timings.
            let kind = if lines.iter().any(|l| matches!(l, Line::Words { i: false, .. })) { "word" } else { "line" };
            return Some(LyricsResult::found(source, kind, lines));
        }
    }

    let mut pairs: Vec<(f64, String)> = Vec::new();
    for p in &paragraphs {
        let Some(start) = p.begin else { continue };
        let chosen = if !p.lead.is_empty() { &p.lead } else { &p.bg };
        let text: String = chosen.iter().map(|s| s.text.as_str()).collect();
        let text = text.trim();
        if !text.is_empty() && text != "." && !is_meta_line(text) {
            pairs.push((start, text.to_owned()));
        }
    }
    if !pairs.is_empty() {
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let lines = build_from_timed_lines(&pairs, duration);
        if !lines.is_empty() {
            return Some(LyricsResult::found(source, "line", lines));
        }
    }

    plain_result()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_word_and_syllable_ttml_with_entities_and_skips_romanization() {
        let raw = r#"<?xml version="1.0" encoding="utf-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xmlns:lrc="http://lrc.red/lyric-ttml-internal" lrc:timing="Word">
  <body>
    <div>
      <p begin="0:09.845" end="0:12.105">
        <span begin="0:09.845" end="0:10.056">It&apos;s</span> <span begin="0:10.056" end="0:10.383">won</span><span begin="0:10.383" end="0:10.900">der</span>
        <span ttm:role="x-roman">ignored</span>
        <span ttm:role="x-bg"><span begin="0:10.900" end="0:11.200">(oh)</span></span>
        <span begin="0:11.000" end="0:12.105">A&#39;ight &amp; go</span>
      </p>
    </div>
  </body>
</tt>"#;
        assert!(looks_like_ttml(raw));
        let res = parse_ttml(raw, "lrc.red", 200.0).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("lrc.red", "word"));
        assert_eq!(res.lines.len(), 1);
        let Line::Words { t, e, w, i } = &res.lines[0] else { panic!("expected words") };
        assert!(!i);
        assert_eq!((*t, *e), (9.845, 12.105));
        assert_eq!(w.iter().map(|w| w.x.as_str()).collect::<Vec<_>>(), vec!["It's ", "wonder ", "A'ight & go"]);
        assert_eq!(w[1].p, Some(vec![(3, 10.056, 10.383), (3, 10.383, 10.9)]));
    }

    #[test]
    fn treats_timing_none_and_all_zero_as_plain() {
        let none_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" lrc:timing="None"><body><div><p>Line one</p><p>Line two</p></div></body></tt>"#;
        let res = parse_ttml(none_ttml, "lrc.red", 100.0).unwrap();
        assert_eq!(res.kind, "plain");
        assert_eq!(res.lines.len(), 2);

        let zero_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="0:00.000">One</p><p begin="0:00.000">Two</p></div></body></tt>"#;
        let res = parse_ttml(zero_ttml, "lrc.red", 100.0).unwrap();
        assert_eq!(res.kind, "plain");
    }

    #[test]
    fn parses_line_timed_ttml_and_clock_formats() {
        assert_eq!(parse_clock("27.395"), Some(27.395));
        assert_eq!(parse_clock("3:21.570"), Some(201.57));
        assert_eq!(parse_clock("01:00:00.5"), Some(3600.5));
        assert_eq!(parse_clock("12.5s"), Some(12.5));
        assert_eq!(parse_clock("-1"), None);

        let line_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="1.250" end="3.000">Hello world</p><p begin="3.500">Second</p></div></body></tt>"#;
        let res = parse_ttml(line_ttml, "BetterLyrics", 60.0).unwrap();
        assert_eq!((res.source.as_str(), res.kind.as_str()), ("BetterLyrics", "line"));
        assert_eq!(res.lines.len(), 2);
        assert_eq!(res.lines[0].text(), "Hello world");
    }

    #[test]
    fn rejects_non_ttml_and_excessive_depth() {
        assert!(!looks_like_ttml("<html></html>"));
        assert!(parse_ttml("<html><body>hi</body></html>", "x", 10.0).is_none());
        let deep = format!("<tt><body><div><p>{}{}</p></div></body></tt>", "<span>".repeat(80), "</span>".repeat(80));
        assert!(parse_ttml(&deep, "x", 10.0).is_none());
    }
}
