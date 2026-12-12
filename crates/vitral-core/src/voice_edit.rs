//! Incremental 16 kHz speech, guarded transcript cleanup and reversible edits.
use crate::ret::is_cjk;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, ops::Range};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpeechSpan {
    pub id: u64,
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub confidence: Option<f32>,
    pub alternatives: Vec<String>,
    pub stable: bool,
    pub locked: bool,
}

const RATE: usize = 16_000;
const FRAME: usize = RATE / 50;
const PAUSE_FRAMES: usize = 15;
const MAX_SECONDS: usize = 300;

pub fn compute_rms_level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let energy: f64 = samples.iter().map(|&s| f64::from(s).powi(2)).sum();
    ((energy / samples.len() as f64).sqrt() / 32768.0) as f32
}

/// Timestamps are absolute from the start of capture, even as the PCM window rolls.
#[derive(Debug)]
pub struct IncrementalVoiceBuffer {
    pcm: VecDeque<i16>,
    max_samples: usize,
    total_samples: u64,
    frame_energy: u64,
    silence_frames: usize,
    speech_active: bool,
    stable_until_ms: u64,
    spans: Vec<SpeechSpan>,
    stable_count: usize,
}

impl Default for IncrementalVoiceBuffer {
    fn default() -> Self {
        Self::new(MAX_SECONDS)
    }
}

impl IncrementalVoiceBuffer {
    pub fn new(max_seconds: usize) -> Self {
        Self {
            pcm: VecDeque::new(),
            max_samples: max_seconds.clamp(1, MAX_SECONDS) * RATE,
            total_samples: 0,
            frame_energy: 0,
            silence_frames: 0,
            speech_active: false,
            stable_until_ms: 0,
            spans: Vec::new(),
            stable_count: 0,
        }
    }

    pub fn pcm_window(&mut self) -> &[i16] {
        self.pcm.make_contiguous()
    }

    pub fn window_start_ms(&self) -> u64 {
        (self.total_samples - self.pcm.len() as u64) / 16
    }

    pub fn stable_until_ms(&self) -> u64 {
        self.stable_until_ms
    }

    pub fn stable_prefix(&self) -> &[SpeechSpan] {
        &self.spans[..self.stable_count]
    }

    pub fn revisable_tail(&self) -> &[SpeechSpan] {
        &self.spans[self.stable_count..]
    }

    fn stabilize(&mut self) {
        for span in &mut self.spans[self.stable_count..] {
            if span.end_ms > self.stable_until_ms {
                break;
            }
            span.stable = true;
            self.stable_count += 1;
        }
    }

    /// Append a new hypothesis or revise one by id. Late previews cannot
    /// overwrite finalized speech, overlap a neighbor or unlock an edit.
    pub fn upsert_span(&mut self, span: SpeechSpan) -> bool {
        let index = self
            .spans
            .iter()
            .position(|old| old.id == span.id)
            .unwrap_or(self.spans.len());
        if span.end_ms <= span.start_ms
            || index < self.stable_count
            || (index > 0 && self.spans[index - 1].end_ms > span.start_ms)
            || self
                .spans
                .get(index + 1)
                .is_some_and(|next| next.start_ms < span.end_ms)
            || span.confidence.is_some_and(|n| !(0.0..=1.0).contains(&n))
        {
            return false;
        }
        if span.stable || span.locked {
            self.stable_until_ms = self.stable_until_ms.max(span.end_ms);
        }
        if index < self.spans.len() {
            self.spans[index] = span;
        } else {
            self.spans.push(span);
        }
        self.stabilize();
        true
    }

    /// Track continuous 20 ms frames across arbitrary microphone packet sizes.
    /// A 300 ms pause after speech seals complete spans in the prefix.
    pub fn push_pcm(&mut self, samples: &[i16]) -> f32 {
        let latest = &samples[samples.len().saturating_sub(self.max_samples)..];
        let discard = (self.pcm.len() + latest.len()).saturating_sub(self.max_samples);
        self.pcm.drain(..discard);
        // Cap the allocation too, including the final growth of the ring.
        let needed = self.pcm.len() + latest.len();
        if needed > self.pcm.capacity() {
            let capacity = needed.max(2 * self.pcm.capacity()).min(self.max_samples);
            self.pcm.reserve_exact(capacity - self.pcm.len());
        }
        self.pcm.extend(latest);
        for &sample in samples {
            self.total_samples += 1;
            self.frame_energy += i64::from(sample).pow(2) as u64;
            if self.total_samples % FRAME as u64 != 0 {
                continue;
            }
            // Use the same quiet-speech floor as ai::trim_silence_vad.
            if self.frame_energy >= 120 * 120 * FRAME as u64 {
                self.speech_active = true;
                self.silence_frames = 0;
            } else if self.speech_active {
                self.silence_frames += 1;
                if self.silence_frames == PAUSE_FRAMES {
                    self.stable_until_ms = self.stable_until_ms.max(self.total_samples / 16);
                    self.speech_active = false;
                    self.stabilize();
                }
            }
            self.frame_energy = 0;
        }
        compute_rms_level(samples)
    }
}

fn numeral(c: char) -> bool {
    c.is_ascii_digit()
        || matches!(c, '０'..='９')
        || "零〇一二两三四五六七八九十百千万亿".contains(c)
}

/// Suppress only whole-transcript Han loops. A repeated code or a loop
/// embedded in otherwise useful speech is never grounds to drop the utterance.
pub fn filter_asr_hallucination(raw: &str) -> (String, bool) {
    let mut content = Vec::new();
    for c in raw.chars() {
        if c.is_whitespace() || "，。！？、,.!?…".contains(c) {
            continue;
        }
        if !is_cjk(c) || numeral(c) {
            return (raw.to_owned(), false);
        }
        content.push(c);
    }
    let repeated = (1..=4)
        .any(|n| content.len() >= 6 * n && content.chunks(n).all(|part| part == &content[..n]));
    if repeated {
        (String::new(), true)
    } else {
        (raw.to_owned(), false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactGuardDiff {
    pub kind: String,
    pub before: String,
    pub after: String,
    pub severity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceCleanupOutcome {
    pub raw_text: String,
    pub cleaned_text: String,
    pub applied_corrections: Vec<(String, String)>,
    pub fact_warnings: Vec<FactGuardDiff>,
    pub changed: bool,
}

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn english_prefix<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let matched = s.get(..word.len())?;
    (matched.eq_ignore_ascii_case(word) && !s[word.len()..].starts_with(word_char))
        .then_some(matched)
}

fn negation(s: &str) -> Option<&str> {
    [
        "不要", "不能", "没有", "并非", "不是", "不许", "不可", "不得", "不会", "无需", "禁止",
        "别", "未", "没", "不",
    ]
    .into_iter()
    .find(|word| s.starts_with(word))
    .or_else(|| {
        [
            "not", "never", "no", "cannot", "can't", "don't", "won't", "isn't", "didn't",
        ]
        .into_iter()
        .find_map(|word| english_prefix(s, word))
    })
}

fn number_len(s: &str) -> usize {
    s.len() - s.trim_start_matches(numeral).len()
}

/// Spoken values have to retain order and duplicates, including Chinese
/// numerals and weekdays. The repair pass uses the same token boundaries.
fn value_prefix(s: &str) -> Option<(&'static str, &str)> {
    for prefix in ["星期", "礼拜", "周"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let day = rest.chars().next()?;
            if "一二三四五六日天".contains(day) {
                return Some(("weekday", &s[..prefix.len() + day.len_utf8()]));
            }
        }
    }
    if let Some(day) = ["今天", "明天", "后天", "昨天", "前天"]
        .into_iter()
        .find(|d| s.starts_with(d))
    {
        return Some(("day", day));
    }
    if s.starts_with(|c: char| c.is_ascii_alphabetic()) {
        let day = [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ]
        .into_iter()
        .find_map(|d| english_prefix(s, d))?;
        return Some(("weekday", day));
    }
    let unsigned = s.strip_prefix(['-', '+', '−']).unwrap_or(s);
    let currency = unsigned.starts_with(['￥', '¥', '$', '€', '£']);
    let digits = if currency {
        unsigned
            .strip_prefix(['￥', '¥', '$', '€', '£'])?
            .trim_start()
    } else {
        unsigned
    };
    let n = number_len(digits);
    if n == 0 {
        return None;
    }
    let mut rest = &digits[n..];
    if let Some(delimiter @ ('-' | '/' | ':' | '：')) = rest.chars().next() {
        let second = &rest[delimiter.len_utf8()..];
        let count = number_len(second);
        let end = &second[count..];
        if count > 0 && matches!(delimiter, ':' | '：') {
            return Some(("time", &s[..s.len() - end.len()]));
        }
        if count > 0 && n == 4 {
            if let Some(last) = end.strip_prefix(delimiter) {
                let len = number_len(last);
                if len > 0 {
                    return Some(("date", &s[..s.len() - last.len() + len]));
                }
            }
        }
    }
    while let Some(tail) = rest.strip_prefix(',') {
        if number_len(tail) != 3 || !tail.starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
        rest = &tail[3..];
    }
    if let Some(tail) = rest.strip_prefix(['.', '．']) {
        let len = number_len(tail);
        if len > 0 {
            rest = &tail[len..];
        }
    }
    for (unit, kind) in [
        ("美元", "money"),
        ("欧元", "money"),
        ("块钱", "money"),
        ("元", "money"),
        ("块", "money"),
        ("点半", "time"),
        ("点钟", "time"),
        ("点", "time"),
        ("时", "time"),
        ("年", "year"),
        ("月", "month"),
        ("日", "day"),
        ("号", "day"),
        ("%", "number"),
        ("％", "number"),
    ] {
        if rest.starts_with(unit) {
            return Some((kind, &s[..s.len() - rest.len() + unit.len()]));
        }
    }
    Some((
        if currency { "money" } else { "number" },
        &s[..s.len() - rest.len()],
    ))
}

fn facts(text: &str) -> [Vec<&str>; 4] {
    let mut facts = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let at_word =
            !ch.is_ascii_alphabetic() || !text[..text.len() - rest.len()].ends_with(word_char);
        if let Some(word) = negation(rest).filter(|_| at_word) {
            facts[3].push(word);
            rest = &rest[word.len()..];
        } else if let Some((kind, word)) = value_prefix(rest).filter(|_| at_word) {
            let index = match kind {
                "number" => 0,
                "money" => 2,
                _ => 1,
            };
            facts[index].push(word);
            rest = &rest[word.len()..];
        } else {
            if let Some(qualifier) = [
                "上周", "下周", "本周", "这周", "上午", "下午", "晚上", "凌晨", "中午",
            ]
            .into_iter()
            .find(|s| rest.starts_with(s))
            {
                facts[1].push(qualifier);
            }
            rest = &rest[ch.len_utf8()..];
        }
    }
    facts
}

fn mentions<'a>(text: &'a str, literals: &[String]) -> Vec<&'a str> {
    let mut matches = Vec::new();
    for literal in literals.iter().filter(|s| !s.is_empty()) {
        for (at, found) in text.match_indices(literal) {
            // Keep attached identifier characters so v1.2.30 cannot pass
            // as v1.2.3, including when embedded in build_v1.2.3.
            let mut start = at;
            let mut end = at + found.len();
            if found.starts_with(word_char) && text[..at].ends_with(word_char) {
                start -= 1;
            }
            if found.ends_with(word_char) {
                // Only adjoining ASCII bytes are needed. Capturing the
                // entire code for each repeated substring can be quadratic.
                let tail = &text[end..];
                if tail.starts_with(word_char) {
                    end += 1;
                } else if tail
                    .strip_prefix('.')
                    .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
                {
                    end += 2;
                }
            }
            matches.push((at, &text[start..end]));
        }
    }
    matches.sort_unstable();
    matches.into_iter().map(|(_, s)| s).collect()
}

fn diff(kind: &str, before: &[&str], after: &[&str]) -> FactGuardDiff {
    FactGuardDiff {
        kind: kind.into(),
        before: before.join(" / "),
        after: after.join(" / "),
        severity: if matches!(kind, "locked_span" | "negation") {
            "critical"
        } else {
            "high"
        }
        .into(),
    }
}

/// Validate model edits independently of the recognition/cleanup route.
pub fn verify_fact_preservation(
    source: &str,
    edited: &str,
    protected_entities: &[String],
    locked_spans: &[String],
) -> Vec<FactGuardDiff> {
    let mut warnings = Vec::new();
    if source == edited {
        return warnings;
    }
    let before = facts(source);
    let after = facts(edited);
    for (index, kind) in ["number", "date", "money", "negation"]
        .into_iter()
        .enumerate()
    {
        if before[index] != after[index] {
            warnings.push(diff(kind, &before[index], &after[index]));
        }
    }
    warnings.extend(literal_warnings(
        source,
        edited,
        protected_entities,
        locked_spans,
    ));
    warnings
}

fn literal_warnings(
    source: &str,
    edited: &str,
    protected_entities: &[String],
    locked_spans: &[String],
) -> Vec<FactGuardDiff> {
    let mut warnings = Vec::new();
    if source == edited {
        return warnings;
    }
    for (kind, items) in [
        ("protected_entity", protected_entities),
        ("locked_span", locked_spans),
    ] {
        let before = mentions(source, items);
        let after = mentions(edited, items);
        if !before.is_empty() && before != after {
            warnings.push(diff(kind, &before, &after));
        }
    }
    warnings
}

fn pause(c: char) -> bool {
    c.is_whitespace() || "，。！？、,;；.!?…：:".contains(c)
}

fn short_name(name: &str) -> bool {
    (2..=4).contains(&name.chars().count())
        && name.chars().all(is_cjk)
        && !name.contains(['没', '不', '吗', '呢', '的', '了', '吧'])
}

fn repair_tail(mut rest: &str) -> Option<&str> {
    if let Some(tail) = rest
        .strip_prefix("不对")
        .or_else(|| rest.strip_prefix("算了"))
    {
        let tail = tail.trim_start_matches(pause);
        let tail = tail
            .strip_prefix("还是")
            .unwrap_or(tail)
            .trim_start_matches(pause);
        if tail.starts_with("直接发给") || tail.starts_with("发给") {
            return Some(tail);
        }
        return ["改成", "换成", "应该是", "是"]
            .into_iter()
            .find_map(|word| tail.strip_prefix(word))
            .map(|s| s.trim_start_matches(pause));
    }
    for word in ["no", "wait", "make", "it"] {
        rest = rest[english_prefix(rest, word)?.len()..].trim_start_matches(pause);
    }
    Some(rest)
}

/// Match a value in the last clause, preserving intervening words such as
/// “开会” in “周三开会，不对，改成周四”. Ambiguous clauses stay verbatim.
fn repair<'a>(left: &str, cue: &'a str) -> Option<(Range<usize>, &'a str, &'a str)> {
    let rhs = repair_tail(cue)?;
    let left = left.trim_end_matches(pause);
    let clause = left
        .rsplit(['，', '。', '！', '？', '；', ',', ';', '!', '?', '\n'])
        .next()?;
    let offset = left.len() - clause.len();
    if clause.contains(['不', '未', '没', '别'])
        || clause.contains("并非")
        || clause
            .split(|c: char| !word_char(c) && c != '\'')
            .any(|word| negation(word).is_some())
    {
        return None;
    }
    if let Some(name) = rhs
        .strip_prefix("直接发给")
        .or_else(|| rhs.strip_prefix("发给"))
    {
        let (prefix, old) = clause.rsplit_once("发给")?;
        let new = name.split(pause).next()?;
        if !short_name(old) || !short_name(new) {
            return None;
        }
        let start = prefix
            .strip_suffix('先')
            .or_else(|| prefix.strip_suffix("直接"))
            .unwrap_or(prefix)
            .len();
        let end = rhs.len() - name.len() + new.len();
        return Some((offset + start..left.len(), &rhs[..end], &rhs[end..]));
    }

    let (kind, replacement) = value_prefix(rhs)?;
    let mut rest = clause;
    let mut target = None;
    while let Some(c) = rest.chars().next() {
        let pos = left.len() - rest.len();
        if let Some((old_kind, value)) = value_prefix(rest) {
            target = (old_kind == kind && !left[..pos].ends_with(word_char))
                .then_some(pos..pos + value.len());
            rest = &rest[value.len()..];
        } else {
            rest = &rest[c.len_utf8()..];
        }
    }
    let target = target?;
    let suffix = &left[target.end..];
    if suffix.chars().count() > 8 || !suffix.chars().all(is_cjk) {
        return None;
    }
    let after = &rhs[replacement.len()..];
    Some((
        target,
        replacement,
        after.strip_prefix(suffix).unwrap_or(after),
    ))
}

fn self_correct(mut rest: &str, changes: &mut Vec<(String, String)>) -> String {
    let mut text = String::with_capacity(rest.len());
    while let Some(ch) = rest.chars().next() {
        if (matches!(ch, '不' | '算') || (matches!(ch, 'n' | 'N') && text.ends_with(pause)))
            && !text.is_empty()
        {
            if let Some((target, new, tail)) = repair(&text, rest) {
                text.truncate(text.trim_end_matches(pause).len());
                changes.push((text[target.clone()].into(), new.into()));
                text.replace_range(target, new);
                rest = tail;
                continue;
            }
        }
        text.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    text
}

/// Longest exact spelling first. Never re-scan an inserted canonical form.
fn apply_aliases(
    source: &str,
    aliases: &[(String, String)],
    changes: &mut Vec<(String, String)>,
) -> String {
    if aliases.is_empty() {
        return source.into();
    }
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(ch) = rest.chars().next() {
        let mut best: Option<(&String, &String)> = None;
        for (from, to) in aliases {
            if from.is_empty()
                || to.is_empty()
                || from == to
                || !rest.starts_with(from)
                || best.is_some_and(|(s, _)| s.len() >= from.len())
                || (from.starts_with(word_char)
                    && source[..source.len() - rest.len()].ends_with(word_char))
                || (from.ends_with(word_char) && rest[from.len()..].starts_with(word_char))
            {
                continue;
            }
            best = Some((from, to));
        }
        if let Some((from, to)) = best {
            out.push_str(to);
            changes.push((from.clone(), to.clone()));
            rest = &rest[from.len()..];
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

pub fn clean_and_self_correct(
    raw: &str,
    alias_map: &[(String, String)],
    protected_entities: &[String],
    locked_spans: &[String],
) -> VoiceCleanupOutcome {
    let raw_text = raw.to_owned();
    let (filtered, _) = filter_asr_hallucination(raw);
    let mut applied_corrections = Vec::new();
    let intended = self_correct(&filtered, &mut applied_corrections);
    let light = crate::ai::cleanup_spoken_transcript(&intended);
    let light = light.trim_start_matches('呃');
    let light = if light.is_empty() { &intended } else { light };
    let mut cleaned_text = apply_aliases(light, alias_map, &mut applied_corrections);
    // A spoken value repair explicitly authorizes the new value. It does
    // not authorize changes to locked text or protected spellings.
    let mut fact_warnings = verify_fact_preservation(&intended, &cleaned_text, &[], &[]);
    fact_warnings.extend(literal_warnings(
        raw,
        &cleaned_text,
        protected_entities,
        locked_spans,
    ));
    if !fact_warnings.is_empty() {
        cleaned_text.clone_from(&raw_text);
        applied_corrections.clear();
    }
    VoiceCleanupOutcome {
        changed: cleaned_text != raw_text,
        raw_text,
        cleaned_text,
        applied_corrections,
        fact_warnings,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceEditOp {
    UndoLast,
    DeleteLastChars(usize),
    ReplaceText { target: String, replacement: String },
    SetPunctuation(char),
    InsertNewline,
    KeepFirstParagraph,
    TransformTone(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedEdit {
    pub op: VoiceEditOp,
    pub expected_source: String,
    pub result_text: String,
    pub description: String,
    pub inverse_text: String,
}

fn deletion_count(text: &str) -> Option<usize> {
    if text.bytes().all(|c| c.is_ascii_digit()) {
        return text.parse().ok().filter(|&n| n > 0);
    }
    if text == "两" {
        return Some(2);
    }
    [
        "一", "二", "三", "四", "五", "六", "七", "八", "九", "十", "十一", "十二", "十三", "十四",
        "十五", "十六", "十七", "十八", "十九", "二十",
    ]
    .iter()
    .position(|&n| n == text)
    .map(|i| i + 1)
}

fn draft_name(text: &str) -> Option<&str> {
    let end = text.trim_end_matches(pause);
    let labeled = [
        "名字叫",
        "名字是",
        "姓名是",
        "姓名",
        "名字",
        "联系人",
        "收件人",
        "发给",
        "交给",
        "转给",
        "通知",
        "联系",
        "叫",
    ]
    .into_iter()
    .filter_map(|label| end.rsplit_once(label).map(|(_, tail)| tail))
    .min_by_key(|tail| tail.len());
    let name = if let Some(tail) = labeled {
        tail.trim_start_matches([' ', ':', '：'])
            .split(pause)
            .next()?
    } else {
        // Without an explicit label, only accept a standalone short name.
        if end.chars().count() > 3 {
            return None;
        }
        end
    };
    short_name(name).then_some(name)
}

fn parse_op(command: &str, draft: &str) -> Option<VoiceEditOp> {
    use VoiceEditOp::*;
    let command = command.trim().trim_end_matches('。').trim_end();
    match command {
        "撤回刚才那句" => Some(UndoLast),
        "改成问句" => Some(SetPunctuation('？')),
        "改成感叹句" => Some(SetPunctuation('！')),
        "另起一行" => Some(InsertNewline),
        "只保留第一段" => Some(KeepFirstParagraph),
        "改得正式一点" => Some(TransformTone("正式".into())),
        "改得简短一点" => Some(TransformTone("简短".into())),
        _ => {
            if let Some(n) = command
                .strip_prefix("删除最后")
                .or_else(|| command.strip_prefix("删掉最后"))
            {
                return Some(DeleteLastChars(deletion_count(
                    n.strip_suffix("个字")?.trim(),
                )?));
            }
            let (target, replacement) = if let Some(rest) = command.strip_prefix('把') {
                rest.split_once("改成")
                    .or_else(|| rest.split_once("换成"))?
            } else {
                let replacement = command.strip_prefix("名字换成")?;
                (draft_name(draft)?, replacement)
            };
            let (target, replacement) = (target.trim(), replacement.trim());
            if target.is_empty()
                || replacement.is_empty()
                || target == replacement
                || [target, replacement].iter().any(|s| {
                    s.contains(['，', '。', '？', '?', '！', '!', ';', '；', '\n'])
                        || s.contains("换成")
                        || s.contains("改成")
                })
                || replacement.ends_with(['吗', '呢', '吧'])
                || replacement.ends_with("好不好")
            {
                return None;
            }
            Some(ReplaceText {
                target: target.into(),
                replacement: replacement.into(),
            })
        }
    }
}

fn last_sentence_start(draft: &str) -> usize {
    let body = draft.trim_end_matches(|c: char| c.is_whitespace() || "。.!！?？".contains(c));
    body.char_indices()
        .rev()
        .find_map(|(at, c)| {
            let after = at + c.len_utf8();
            ("。！？!?\n".contains(c)
                || (c == '.' && body[after..].starts_with(char::is_whitespace)))
            .then_some(after)
        })
        .unwrap_or(0)
}

fn intersects_lock(text: &str, range: &Range<usize>, locks: &[String]) -> bool {
    locks.iter().filter(|s| !s.is_empty()).any(|lock| {
        // Include overlapping occurrences (for example "aaa" within "aaaa").
        text[..range.end]
            .char_indices()
            .rev()
            .take_while(|(at, _)| at.saturating_add(lock.len()) > range.start)
            .any(|(at, _)| text[at..].starts_with(lock))
    })
}

/// Only whole commands produce a proposal. The host must compare
/// expected_source before applying it and guard the eventual AI response
/// for TransformTone, which deliberately has no speculative result.
pub fn parse_and_plan_voice_edit(
    command: &str,
    current_draft: &str,
    locked_spans: &[String],
) -> Option<ProposedEdit> {
    use VoiceEditOp::*;
    let draft = current_draft;
    let op = parse_op(command, draft)?;
    let end = draft.len();
    let (range, replacement, description) = match &op {
        UndoLast => (
            last_sentence_start(draft)..end,
            String::new(),
            "撤回末句".into(),
        ),
        DeleteLastChars(n) => {
            let (start, _) = draft.char_indices().rev().nth(n - 1)?;
            (start..end, String::new(), format!("删除最后{n}个字"))
        }
        ReplaceText {
            target,
            replacement,
        } => {
            let mut matches = draft.match_indices(target);
            let (at, _) = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            (
                at..at + target.len(),
                replacement.clone(),
                format!("把{target}改成{replacement}"),
            )
        }
        SetPunctuation(mark) => {
            let trimmed = draft.trim_end();
            let body = trimmed.trim_end_matches(['。', '！', '？', '.', '?', '!', ',', '，']);
            if body.is_empty() {
                return None;
            }
            (
                body.len()..trimmed.len(),
                mark.to_string(),
                format!("句末改为{mark}"),
            )
        }
        InsertNewline => (end..end, "\n".into(), "另起一行".into()),
        KeepFirstParagraph => {
            let first = draft.lines().next()?;
            if first.trim().is_empty() {
                return None;
            }
            (first.len()..end, String::new(), "只保留第一段".into())
        }
        TransformTone(tone) => {
            if draft.trim().is_empty() {
                return None;
            }
            (end..end, String::new(), format!("改得{tone}一点"))
        }
    };
    if intersects_lock(draft, &range, locked_spans) {
        return None;
    }
    let mut result_text = draft.to_owned();
    result_text.replace_range(range, &replacement);
    if result_text == draft && !matches!(op, TransformTone(_)) {
        return None;
    }
    Some(ProposedEdit {
        op,
        expected_source: draft.into(),
        result_text,
        description,
        inverse_text: draft.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(id: u64, start_ms: u64, end_ms: u64, text: &str) -> SpeechSpan {
        SpeechSpan {
            id,
            text: text.into(),
            start_ms,
            end_ms,
            ..Default::default()
        }
    }

    #[test]
    fn real_rms_and_bounded_window() {
        assert_eq!(compute_rms_level(&[]), 0.0);
        assert_eq!(compute_rms_level(&[0; 1024]), 0.0);
        assert_eq!(compute_rms_level(&[i16::MIN]), 1.0);
        assert_eq!(compute_rms_level(&[-16384, 16384]), 0.5);
        assert!((compute_rms_level(&[i16::MIN, 0]) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        let mut buffer = IncrementalVoiceBuffer::new(1);
        assert_eq!(IncrementalVoiceBuffer::default().max_samples * 2, 9_600_000);
        assert_eq!(buffer.push_pcm(&vec![16384; 2 * RATE]), 0.5);
        assert_eq!(buffer.window_start_ms(), 1000);
        buffer.push_pcm(&[0; FRAME]);
        let pcm = buffer.pcm_window();
        assert_eq!(pcm.len(), RATE);
        assert_eq!(pcm.first(), Some(&16384));
        assert_eq!(&pcm[RATE - FRAME..], &[0; FRAME]);
        assert_eq!(buffer.window_start_ms(), 1020);
        assert!(buffer.pcm.capacity() <= RATE);
    }

    #[test]
    fn pause_is_packet_independent_and_late_results_cannot_rewrite_stable_or_locked_spans() {
        let pcm = [
            vec![1024; FRAME * 5],
            vec![0; FRAME * 15],
            vec![512; FRAME * 6],
        ]
        .concat();
        for size in [1, 211, FRAME, pcm.len()] {
            let mut buffer = IncrementalVoiceBuffer::default();
            assert!(buffer.upsert_span(span(1, 0, 100, "周三")));
            assert!(buffer.upsert_span(span(2, 400, 520, "开")));
            for packet in pcm.chunks(size) {
                buffer.push_pcm(packet);
            }
            assert_eq!(buffer.stable_until_ms(), 400);
            assert_eq!(buffer.stable_prefix().len(), 1);
            assert!(buffer.stable_prefix()[0].stable);
            assert!(!buffer.upsert_span(span(1, 0, 100, "周四")));
            assert!(!buffer.upsert_span(span(2, 50, 600, "重叠")));
            assert!(buffer.upsert_span(span(2, 400, 520, "开会")));
            assert_eq!(buffer.revisable_tail()[0].text, "开会");
            assert!(buffer.upsert_span(SpeechSpan {
                locked: true,
                ..span(2, 400, 520, "会议")
            }));
            assert!(!buffer.upsert_span(span(2, 400, 520, "会意")));
            assert!(buffer.revisable_tail().is_empty());
        }
    }

    #[test]
    fn filter_only_clear_han_loops_after_preserving_raw() {
        for code in [
            "111111",
            "000000",
            "AAAAAA",
            "AB12AB12AB12",
            "一一一一一一",
            "呃呃呃呃呃",
            "好的好的好的好的好的",
            "收到，呃呃呃呃呃呃，继续",
        ] {
            assert_eq!(filter_asr_hallucination(code), (code.into(), false));
        }
        for raw in [
            "呃呃呃呃呃呃",
            "好的好的好的好的好的好的",
            "好的，好的，好的，好的，好的，好的。",
        ] {
            assert_eq!(filter_asr_hallucination(raw), (String::new(), true));
            let result = clean_and_self_correct(raw, &[], &[], &[]);
            assert_eq!(result.raw_text, raw);
            assert!(result.cleaned_text.is_empty());
            assert!(result.changed);
        }
        for code in ["111111", "000000", "AAAAAA"] {
            assert_eq!(
                clean_and_self_correct(code, &[], &[], &[]).cleaned_text,
                code
            );
        }
    }

    #[test]
    fn punctuated_and_unpunctuated_repairs_preserve_the_surrounding_clause() {
        for (raw, expected) in [
            ("会议定在周三不对改成周四", "会议定在周四"),
            ("会议定在周三。不对，改成周四", "会议定在周四"),
            ("周三开会，不对，改成周四", "周四开会"),
            ("下午三点算了改成四点", "下午四点"),
            (
                "那个方案先发给小王，算了，还是直接发给林妍",
                "那个方案直接发给林妍",
            ),
            ("先发给小王算了直接发给林妍", "直接发给林妍"),
            (
                "send it Tuesday no wait make it Thursday",
                "send it Thursday",
            ),
            (
                "Send it Tuesday, no, wait, make it Thursday.",
                "Send it Thursday.",
            ),
            ("呃，嗯，周三不对改成周四不对改成周五。", "周五。"),
            (
                "会议安排在星期三，不对，是周四开会。",
                "会议安排在周四开会。",
            ),
        ] {
            let result = clean_and_self_correct(raw, &[], &[], &[]);
            assert_eq!(result.raw_text, raw);
            assert_eq!(result.cleaned_text, expected, "{raw} -> {result:?}");
            assert!(!result.applied_corrections.is_empty());
            assert!(result.fact_warnings.is_empty());
            assert!(result.changed);
        }
    }

    #[test]
    fn no_repairs_in_negated_or_ambiguous_dictation() {
        assert_eq!(
            clean_and_self_correct("呃我们讨论一下", &[], &[], &[]).cleaned_text,
            "我们讨论一下"
        );
        for raw in [
            "不是周三而是周四",
            "不要改成",
            "周三不要改成周四",
            "不要周三不对改成周四",
            "不能先发给小王算了直接发给林妍",
            "没有定在周三，不对，改成周四",
            "周三不对改成四点",
            "今天开会，不对，是等通知。",
            "do not send Tuesday no wait make it Thursday",
        ] {
            let result = clean_and_self_correct(raw, &[], &[], &[]);
            assert!(!result.changed, "{raw} -> {result:?}");
            assert_eq!(result.cleaned_text, raw);
        }
    }

    #[test]
    fn exact_aliases_are_non_cascading_and_guarded() {
        let aliases = [
            ("林言".into(), "林妍".into()),
            ("林妍".into(), "林岩".into()),
            ("林言之".into(), "林研之".into()),
            ("API".into(), "接口".into()),
        ];
        let result = clean_and_self_correct("林言之找林言 OpenAPI", &aliases, &[], &[]);
        assert_eq!(result.cleaned_text, "林研之找林妍 OpenAPI");
        assert_eq!(result.applied_corrections.len(), 2);
        for (protect, lock, expected) in [
            (vec!["林言".into()], vec![], "protected_entity"),
            (vec![], vec!["联系林言".into()], "locked_span"),
        ] {
            let result = clean_and_self_correct("联系林言", &aliases, &protect, &lock);
            assert_eq!(result.cleaned_text, "联系林言");
            assert!(result.applied_corrections.is_empty());
            assert!(result.fact_warnings.iter().any(|w| w.kind == expected));
        }
        let result = clean_and_self_correct("周三不对改成周四", &[], &[], &["周三".into()]);
        assert!(!result.changed);
        assert_eq!(result.fact_warnings[0].kind, "locked_span");
    }

    #[test]
    fn guard_checks_multiplicity_dates_currency_negation_and_exact_version() {
        for (original, edited, lock) in [
            ("build_v1.2.3", "build_v1.2.30", "v1.2.3"),
            ("build_alpha", "build_beta", "alpha"),
            ("v1.2.3", "v1.2.3.1", "v1.2.3"),
            ("Alpha和Alpha", "Alpha", "Alpha"),
        ] {
            assert!(
                verify_fact_preservation(original, edited, &[], &[lock.into()])
                    .iter()
                    .any(|w| w.kind == "locked_span"),
                "{original} -> {edited}"
            );
        }
        let before = "林妍说周三不能支付￥1,200.50，编号42，版本v1.2.3";
        let after = "林言说周四可以支付￥1,300.50，编号43，版本v1.2.30";
        let warnings =
            verify_fact_preservation(before, after, &["林妍".into()], &["v1.2.3".into()]);
        for kind in [
            "number",
            "date",
            "money",
            "negation",
            "protected_entity",
            "locked_span",
        ] {
            assert!(
                warnings
                    .iter()
                    .any(|w| w.kind == kind && w.before != w.after),
                "{kind}: {warnings:?}"
            );
        }
        for (a, b, kind) in [
            ("周三周三", "周三", "date"),
            ("2026-05-01", "2026-05-02", "date"),
            ("九月十号", "九月十一号", "date"),
            ("一百元", "一千元", "money"),
            ("5元", "$5", "money"),
            ("预算-15.5", "预算15.5", "number"),
            ("123、456", "456、123", "number"),
            ("共2个", "共2个另加3个", "number"),
        ] {
            assert!(
                verify_fact_preservation(a, b, &[], &[])
                    .iter()
                    .any(|w| w.kind == kind),
                "{a}"
            );
        }
        for neg in [
            "不要", "不能", "没有", "并非", "not", "never", "NOT", "don't",
        ] {
            assert!(
                verify_fact_preservation(&format!("{neg} ship"), "ship", &[], &[])
                    .iter()
                    .any(|w| w.kind == "negation"),
                "{neg}"
            );
        }
        assert!(verify_fact_preservation("notable note", "note", &[], &[]).is_empty());
        assert!(verify_fact_preservation(
            "林妍，周三支付50元",
            "请林妍周三支付50元。",
            &["林妍".into()],
            &["50元".into()]
        )
        .is_empty());
    }

    #[test]
    fn edit_commands_keep_a_reversible_snapshot() {
        for (command, source, expected) in [
            ("撤回刚才那句", "第一句。第二句！", "第一句。"),
            ("撤回刚才那句", "使用v1.2.3。", ""),
            ("删除最后2个字", "中文🙂字", "中文"),
            ("删掉最后三个字", "再说一遍吧", "再说"),
            (
                "删除最后二十个字",
                "一二三四五六七八九十一二三四五六七八九十",
                "",
            ),
            ("把周三改成周四", "周三开会", "周四开会"),
            ("把 API 换成 接口", "调用 API", "调用 接口"),
            ("名字换成林妍", "请发给小王。", "请发给林妍。"),
            ("名字换成林妍", "林言", "林妍"),
            ("改成问句", "可以。", "可以？"),
            ("改成感叹句", "可以？", "可以！"),
            ("另起一行", "开始", "开始\n"),
            ("只保留第一段", "起始\r\n\r\n次段", "起始"),
        ] {
            let Some(plan) = parse_and_plan_voice_edit(command, source, &[]) else {
                panic!("missing plan for {command}")
            };
            assert_eq!(plan.expected_source, source);
            assert_eq!(plan.inverse_text, source);
            assert_eq!(plan.result_text, expected, "{command}");
            assert!(!plan.description.is_empty());
        }
        for (command, style) in [("改得正式一点", "正式"), ("改得简短一点", "简短")]
        {
            let plan = parse_and_plan_voice_edit(command, "讨论", &[]);
            assert!(plan.is_some_and(
                |p| p.op == VoiceEditOp::TransformTone(style.into()) && p.result_text == "讨论"
            ));
        }
    }

    #[test]
    fn refuse_ambiguous_commands_and_any_destructive_overlap_with_locked_spans() {
        assert!(parse_and_plan_voice_edit("名字换成林妍", "明天开会", &[]).is_none());
        assert!(parse_and_plan_voice_edit("删除最后一个字", "aaaa", &["aaa".into()]).is_none());
        for command in [
            "把v1.2.3改成v2",
            "把1.2换成3",
            "把版本v1.2.3改成代码",
            "删除最后1个字",
            "撤回刚才那句",
            "只保留第一段",
        ] {
            assert!(
                parse_and_plan_voice_edit(command, "开头\n版本v1.2.3", &["v1.2.3".into()])
                    .is_none(),
                "{command}"
            );
        }
        for command in [
            "他说明天另起一行",
            "不要把周三改成周四",
            "把周三改成周四好吗",
            "把周三改成",
            "把改成周四",
            "删除最后0个字",
            "删除最后十个字",
            "把周五换成周四",
            "改成问句可以吗",
        ] {
            assert!(
                parse_and_plan_voice_edit(command, "周三开会", &[]).is_none(),
                "{command}"
            );
        }
        assert!(parse_and_plan_voice_edit("把周三改成周四", "周三和周三", &[]).is_none());
        assert!(
            parse_and_plan_voice_edit("把周三改成周四", "周三发v1.2.3", &["v1.2.3".into()])
                .is_some()
        );
    }
}
