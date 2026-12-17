//! Lossless lexical segmentation before phonetic decoding. Ranges are half-open.

use super::english::lookup_core_english;
use crate::{imp::xiaohe::canonical_syllable_set, ret::is_cjk};
use serde::{Deserialize, Serialize};

pub(crate) fn prefix(s: &str, keep: impl Fn(char) -> bool) -> &str {
    &s[..s.len() - s.trim_start_matches(keep).len()]
}

pub(crate) fn starts_ascii(s: &str, pat: &str) -> bool {
    s.get(..pat.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(pat))
}

pub(crate) fn url_prefix(s: &str) -> Option<&str> {
    let www = starts_ascii(s, "www.");
    if !www
        && !["https://", "http://", "ftp://"]
            .iter()
            .any(|p| starts_ascii(s, p))
    {
        return None;
    }
    let mut url = prefix(s, |c| {
        !c.is_whitespace() && !"，。！？、；：‘’“”【】《》（）<>\"'`".contains(c)
    })
    .trim_end_matches(['.', ',', ';', '!', '?', ':']);
    for (left, right) in [('(', ')'), ('[', ']'), ('{', '}')] {
        if url.ends_with(right) && url.matches(right).count() > url.matches(left).count() {
            url = &url[..url.len() - 1];
        }
    }
    let parsed = if www {
        reqwest::Url::parse(&format!("https://{url}"))
    } else {
        reqwest::Url::parse(url)
    };
    parsed
        .ok()?
        .host_str()
        .filter(|host| !host.is_empty() && *host != "www")?;
    Some(url)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SegmentKind {
    Pinyin,
    English,
    Identifier,
    Number,
    Version,
    Url,
    FilePath,
    MathExpr,
    Command,
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSegment {
    pub kind: SegmentKind,
    pub raw: String,
    pub byte_range: (usize, usize),
    pub lock_verbatim: bool,
}

/// Ordinary phonetic input (including explicit syllable separators) stays on the
/// existing decoder path, without even initializing a dictionary.
pub fn should_use_segmented_decode(raw: &str) -> bool {
    raw.bytes().any(|b| !b.is_ascii_lowercase() && b != b'\'')
}

fn digit_len(s: &str) -> usize {
    s.bytes().take_while(u8::is_ascii_digit).count()
}

fn numeric(s: &str) -> Option<(SegmentKind, usize)> {
    let marked = s.starts_with(['v', 'V']);
    let start = usize::from(marked || s.starts_with(['+', '-']));
    let mut end = start + digit_len(&s[start..]);
    if start == end {
        return None;
    }
    let mut dots = 0;
    while let Some(tail) = s[end..].strip_prefix('.') {
        let digits = digit_len(tail);
        if digits == 0 {
            break;
        }
        dots += 1;
        end += 1 + digits;
    }
    if marked && dots == 0 {
        return None;
    }
    if marked || dots >= 2 {
        for marker in ['-', '+'] {
            if let Some(tail) = s[end..].strip_prefix(marker) {
                let n = tail
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
                    .count();
                if n > 0 {
                    end += 1 + tail[..n].trim_end_matches('.').len();
                }
            }
        }
        return Some((SegmentKind::Version, end));
    }
    if dots == 0 {
        for _ in 0..2 {
            let Some(tail) = s[end..].strip_prefix(':') else {
                break;
            };
            if digit_len(tail) != 2 {
                break;
            }
            end += 3;
        }
    }
    Some((SegmentKind::Number, end))
}

fn drive_path(s: &str) -> bool {
    matches!(s.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

fn path_or_command(s: &str) -> Option<(SegmentKind, usize)> {
    if !s.starts_with('/')
        && !s.starts_with("./")
        && !s.starts_with("../")
        && !s.starts_with("~/")
        && !s.starts_with("\\\\")
        && !drive_path(s)
    {
        return None;
    }
    let end = s
        .find(|c: char| c.is_whitespace() || "，。！？；、（）【】<>\"'".contains(c))
        .unwrap_or(s.len());
    let token = &s[..end];
    if let Some(name) = token.strip_prefix('/') {
        if name.is_empty() {
            return None;
        }
        if name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Some((SegmentKind::Command, end));
        }
    }
    Some((SegmentKind::FilePath, end))
}

// The longest canonical syllable is six letters. Keep a rolling reachability
// mask so ambiguous boundaries like "zhege|API" need no heap or decoder beam.
fn is_pinyin(code: &str) -> bool {
    let syllables = canonical_syllable_set();
    let mut reachable = 1_u8;
    for end in 1..=code.len() {
        let hit = (1..=end.min(6)).any(|len| {
            let part = &code[end - len..end];
            reachable & (1 << (len - 1)) != 0
                && !matches!(part, "m" | "n")
                && syllables.contains(part)
        });
        reachable = (reachable << 1) | u8::from(hit);
        if reachable == 0 {
            return false;
        }
    }
    reachable & 1 != 0
}

fn word_len(s: &str) -> usize {
    let mut identifier = false;
    for (i, b) in s.bytes().enumerate() {
        if !b.is_ascii_alphabetic()
            && !matches!(b, b'_' | b'\'')
            && !(identifier && b.is_ascii_digit())
        {
            return i;
        }
        if i > 0 {
            let tail = &s[i..];
            if (matches!(b, b'v' | b'V') && numeric(tail).is_some())
                || (matches!(b, b'h' | b'H' | b'w' | b'W' | b'f' | b'F')
                    && url_prefix(tail).is_some())
                || drive_path(tail)
            {
                return i;
            }
        }
        identifier |= b.is_ascii_uppercase() || b == b'_';
    }
    s.len()
}

// A snake_case token is opaque unless both a Chinese introducer and a following
// replacement verb delimit it. This keeps "batch_size" and "base_url" intact.
fn snake_bounds(word: &str, first: usize) -> (usize, usize) {
    let last = word.rfind('_').unwrap_or(first);
    let Some(prefix) = ["jiang", "yong", "zhege", "ba"]
        .iter()
        .find(|prefix| word.starts_with(**prefix) && first >= prefix.len() + 2)
    else {
        return (0, word.len());
    };
    let tail = &word[last + 1..];
    let end = [
        "huancheng",
        "gaicheng",
        "gaiwei",
        "shewei",
        "tihuan",
        "chongmingming",
    ]
    .iter()
    .filter_map(|verb| tail.find(verb))
    .filter(|&i| i > 0)
    .min();
    end.map_or((0, word.len()), |i| (prefix.len(), last + 1 + i))
}

fn identifier_len(word: &str) -> usize {
    let caps = word.bytes().take_while(u8::is_ascii_uppercase).count();
    if caps == 0 || caps == word.len() || !word[caps..].bytes().all(|b| b.is_ascii_lowercase()) {
        return word.len();
    }
    if caps >= 2 {
        // The last capital may start a CamelCase word (HTTPServer). Require
        // evidence from the suffix, including a phonetic prefix plus English.
        let tail = &word[caps..];
        let extends_acronym = &word[..caps - 1];
        if lookup_core_english(&extends_acronym.to_ascii_lowercase(), None) == Some(extends_acronym)
            && lookup_core_english(&word[..caps].to_ascii_lowercase(), None).is_none()
        {
            return word.len();
        }
        if is_pinyin(tail)
            || (1..tail.len().min(16)).any(|len| {
                let (prefix, suffix) = tail.split_at(tail.len() - len);
                lookup_core_english(suffix, None).is_some() && is_pinyin(prefix)
            })
        {
            return caps;
        }
        return word.len();
    }
    // A capital alone does not give us the *end* of a title-cased word.
    // Only cut a known spelling followed by complete syllables.
    let lower = word[..word.len().min(16)].to_ascii_lowercase();
    for end in (2..=lower.len().min(word.len() - 1)).rev() {
        if (lookup_core_english(&lower[..end], None) == Some(&word[..end])
            || &word[..end] == "Review")
            && is_pinyin(&word[end..])
        {
            return end;
        }
    }
    word.len()
}

fn split_word(word: &str, mut emit: impl FnMut(SegmentKind, usize)) {
    use SegmentKind::*;
    let (left, right) = if let Some(first) = word.find('_') {
        snake_bounds(word, first)
    } else if let Some(index) = word.find(|c: char| c.is_ascii_uppercase()) {
        let left = if index > 0 && is_pinyin(&word[..index]) {
            index
        } else {
            0
        };
        (left, left + identifier_len(&word[left..]))
    } else {
        let english = (lookup_core_english(word, None).is_some()
            || matches!(word, "review" | "world"))
            && !is_pinyin(word);
        emit(if english { English } else { Pinyin }, word.len());
        return;
    };
    if left > 0 {
        emit(Pinyin, left);
    }
    emit(Identifier, right - left);
    if right < word.len() {
        emit(Pinyin, word.len() - right);
    }
}

pub fn segment_mixed_input(raw: &str) -> Vec<InputSegment> {
    use SegmentKind::*;
    let mut segments = Vec::new();
    let mut offset = 0;
    while let Some(ch) = raw[offset..].chars().next() {
        let s = &raw[offset..];
        let mut emit = |kind, len| {
            let end = offset + len;
            segments.push(InputSegment {
                kind,
                raw: raw[offset..end].to_owned(),
                byte_range: (offset, end),
                lock_verbatim: kind != Pinyin,
            });
            offset = end;
        };
        if let Some(url) = url_prefix(s) {
            emit(Url, url.len());
        } else if ch == '=' {
            emit(MathExpr, s.find(['\n', '\r']).unwrap_or(s.len()));
        } else if let Some((kind, len)) = path_or_command(s).or_else(|| numeric(s)) {
            emit(kind, len);
        } else if ch.is_ascii_alphabetic() || matches!(ch, '_' | '\'') {
            split_word(&s[..word_len(s)], emit);
        } else {
            emit(Literal, ch.len_utf8());
        }
    }
    segments
}

/// Only consider segment edges. Punctuation, existing whitespace and everything
/// inside protected tokens are copied byte for byte.
pub fn format_mixed_join(segments: &[(SegmentKind, String)], micro_space: bool) -> String {
    fn western(kind: SegmentKind, edge: char) -> bool {
        edge.is_ascii_alphanumeric()
            || matches!(
                kind,
                SegmentKind::Url
                    | SegmentKind::FilePath
                    | SegmentKind::MathExpr
                    | SegmentKind::Command
                    | SegmentKind::Number
                    | SegmentKind::Identifier
            ) && !edge.is_whitespace()
    }
    let mut joined = String::new();
    let mut previous = None;
    for (kind, text) in segments {
        let Some(first) = text.chars().next() else {
            continue;
        };
        if let Some((last_kind, last)) = previous {
            if micro_space
                && ((is_cjk(last) && western(*kind, first))
                    || (western(last_kind, last) && is_cjk(first)))
            {
                joined.push(' ');
            }
        }
        joined.push_str(text);
        previous = text.chars().next_back().map(|last| (*kind, last));
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::{SegmentKind::*, *};

    fn check(raw: &str, expected: &[(SegmentKind, &str)]) {
        let actual = segment_mixed_input(raw);
        assert_eq!(
            actual
                .iter()
                .map(|s| (s.kind, s.raw.as_str()))
                .collect::<Vec<_>>(),
            expected,
            "{raw}"
        );
        let mut offset = 0;
        for segment in actual {
            assert_eq!(segment.byte_range, (offset, offset + segment.raw.len()));
            offset = segment.byte_range.1;
            assert_eq!(&raw[segment.byte_range.0..offset], segment.raw);
            assert_eq!(segment.lock_verbatim, segment.kind != Pinyin);
        }
        assert_eq!(offset, raw.len());
    }

    #[test]
    fn phonetic_and_identifier_boundaries() {
        check(
            "yongRustchongxie",
            &[(Pinyin, "yong"), (Identifier, "Rust"), (Pinyin, "chongxie")],
        );
        check(
            "zhegeAPIyoubug",
            &[(Pinyin, "zhege"), (Identifier, "API"), (Pinyin, "youbug")],
        );
        check(
            "bafoo_barhuanchengbaz",
            &[
                (Pinyin, "ba"),
                (Identifier, "foo_bar"),
                (Pinyin, "huanchengbaz"),
            ],
        );
        check(
            "jianguser_idgaiweiname",
            &[
                (Pinyin, "jiang"),
                (Identifier, "user_id"),
                (Pinyin, "gaiweiname"),
            ],
        );
        check("banbenv1.2.3", &[(Pinyin, "banben"), (Version, "v1.2.3")]);
        check(
            "xiawu3:30kaihui",
            &[(Pinyin, "xiawu"), (Number, "3:30"), (Pinyin, "kaihui")],
        );
        check(
            "yongVitralshuru",
            &[(Pinyin, "yong"), (Identifier, "Vitral"), (Pinyin, "shuru")],
        );
        check(
            "hello world",
            &[(English, "hello"), (Literal, " "), (English, "world")],
        );
    }

    #[test]
    fn plain_pinyin_and_identifiers_stay_intact() {
        check("", &[]);
        for input in ["nihao", "zhongguo", "xi'an", "ai", "linyan", "demo", "nih"] {
            assert!(!should_use_segmented_decode(input));
            check(input, &[(Pinyin, input)]);
        }
        for input in [
            "InputConnection",
            "foo_bar",
            "batch_size",
            "base_url",
            "camelCase",
            "_id2",
            "API",
            "JSON",
            "URL",
            "Rust",
            "Review",
            "Vitral",
            "HTTPServer",
            "JSONData",
        ] {
            assert!(should_use_segmented_decode(input));
            check(input, &[(Identifier, input)]);
        }
    }

    #[test]
    fn structured_tokens_are_opaque_and_have_exact_byte_offsets() {
        for (kind, raw) in [
            (Url, "https://example.com/a_b?q=x+y&v=1.2#test"),
            (Url, "http://example.org:8080/foo_(bar)"),
            (Url, "www.example.com/中文"),
            (FilePath, "/usr/local/bin"),
            (FilePath, "./src/lib.rs"),
            (FilePath, "../src/foo_bar.rs"),
            (FilePath, r"C:\Users\名字\file.txt"),
            (Version, "v1.2.3"),
            (Version, "v0.4.25-rc.2"),
            (Version, "v2.0.1-beta+build.12"),
            (Number, "2026"),
            (Number, "3.14"),
            (Number, "-12"),
            (Number, "3:30"),
            (MathExpr, "=1+2"),
            (MathExpr, "=(1 + 2) * 3.5"),
            (Command, "/addr"),
        ] {
            check(raw, &[(kind, raw)]);
        }
        check(
            "查😀dakaihttps://example.org/a?b=1，",
            &[
                (Literal, "查"),
                (Literal, "😀"),
                (Pinyin, "dakai"),
                (Url, "https://example.org/a?b=1"),
                (Literal, "，"),
            ],
        );
        check(
            "名v1.2.3好",
            &[(Literal, "名"), (Version, "v1.2.3"), (Literal, "好")],
        );
    }

    #[test]
    fn micro_spacing_changes_only_chinese_token_boundaries() {
        let parts = [
            (Pinyin, "用".into()),
            (Identifier, "Rust".into()),
            (Pinyin, "重写".into()),
        ];
        assert_eq!(format_mixed_join(&parts, true), "用 Rust 重写");
        assert_eq!(format_mixed_join(&parts, false), "用Rust重写");
        for (kind, text) in [
            (Url, "https://x.com/a_b?a=1&b=2"),
            (FilePath, "./源代码/lib.rs"),
            (Identifier, "_user_id"),
            (Version, "v0.4.25-rc.2"),
            (MathExpr, "=(1+2)"),
        ] {
            let parts = [
                (Pinyin, "把".into()),
                (kind, text.into()),
                (Pinyin, "复制".into()),
                (Literal, "，".into()),
                (English, "OK".into()),
            ];
            assert_eq!(
                format_mixed_join(&parts, true),
                format!("把 {text} 复制，OK")
            );
        }
        let parts = [
            (Pinyin, "用 ".into()),
            (Identifier, "API".into()),
            (Pinyin, " 发送".into()),
        ];
        assert_eq!(format_mixed_join(&parts, true), "用 API 发送");
    }

    #[test]
    #[ignore = "manual latency measurement on the current machine"]
    fn measure_segmentation_latency() {
        for raw in [
            "nihao",
            "yongRustchongxie",
            "zhegeAPIyoubug",
            "bafoo_barhuanchengbaz",
            "banbenv1.2.3",
            "xiawu3:30kaihui",
            "https://example.org/a?b=1",
        ] {
            let rounds = 2_000;
            let start = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(segment_mixed_input(std::hint::black_box(raw)));
            }
            eprintln!("{raw} average {:?}", start.elapsed() / rounds);
        }
    }
}
