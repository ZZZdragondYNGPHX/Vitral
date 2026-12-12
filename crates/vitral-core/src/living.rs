//! One editable composition and the last committed sentence in the same editor.
//! Ranges are half-open. A target is relative to the sentence, a patch to its
//! expected_full_text (including any verified editor prefix).

use crate::eng::clues::{filter_candidates_by_clue, ClueQuery};
use crate::eng::quanpin::QuanpinCandidate;
use crate::hw::ids_exta::IdsIndex;
use crate::imp::xiaohe::{matches_quanpin_reading, normalize_syllable, syllable_to_xiaohe};
use pinyin::ToPinyinMulti;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::Range;

pub const MAX_RECENT_AGE_MS: u64 = 60_000;
const HOLE: &str = "〔?〕";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanOrigin {
    #[default]
    Pinyin,
    Handwriting,
    Speech,
    Literal,
    Entity,
    Hole,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpanLock {
    #[default]
    Unlocked,
    UserConfirmed,
    Verbatim,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompositionSpan {
    pub id: u64,
    pub surface: String,
    pub raw_code: String,
    pub syllables: Vec<String>,
    pub alternatives: Vec<String>,
    pub origin: SpanOrigin,
    pub lock: SpanLock,
    pub hole_hint: Option<String>,
}

impl CompositionSpan {
    pub fn new(surface: impl Into<String>, origin: SpanOrigin) -> Self {
        Self {
            surface: surface.into(),
            origin,
            lock: if matches!(origin, SpanOrigin::Literal | SpanOrigin::Entity) {
                SpanLock::Verbatim
            } else {
                SpanLock::Unlocked
            },
            ..Self::default()
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivingComposition {
    pub id: u64,
    pub revision: u64,
    pub editor_id: String,
    pub app_id: String,
    pub spans: Vec<CompositionSpan>,
    pub committed_text: Option<String>,
    pub committed_at_ms: u64,
}

impl LivingComposition {
    pub fn render_surface(&self) -> String {
        self.spans
            .iter()
            .map(|span| span.surface.as_str())
            .collect()
    }

    pub fn has_unfilled_holes(&self) -> bool {
        self.spans
            .iter()
            .any(|span| span.origin == SpanOrigin::Hole)
    }

    fn span_index(&self, id: u64) -> Result<usize, String> {
        self.spans
            .iter()
            .position(|span| span.id == id)
            .ok_or_else(|| "片段已失效".into())
    }

    fn has_text(&self) -> bool {
        self.spans.iter().any(|span| !span.surface.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetroactiveTarget {
    pub span_id: u64,
    pub span_index: usize,
    pub utf8_range: (usize, usize),
    pub utf16_range: (usize, usize),
    pub before_preview: String,
    pub target_text: String,
    pub after_preview: String,
    pub score: f64,
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtomicTextPatch {
    pub composition_id: u64,
    pub expected_revision: u64,
    pub expected_full_text: String,
    pub utf8_range: (usize, usize),
    pub utf16_range: (usize, usize),
    pub expected_span_text: String,
    pub replacement: String,
    pub keep_cursor_at_end: bool,
}

// Multiple occurrences inside a word or a speech span must remain individually
// addressable by build_atomic_patch(span_id, ...). Never persist these handles.
#[derive(Debug, Clone)]
struct Subspan {
    id: u64,
    composition_id: u64,
    revision: u64,
    owner: u64,
    bytes: Range<usize>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct LivingSession {
    pub active: Option<LivingComposition>,
    pub last_committed: Option<LivingComposition>,
    next_id: u64,
    #[serde(skip)]
    subspans: Vec<Subspan>,
}

impl LivingSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-entering the same editor keeps its preedit. An app switch invalidates
    /// the snapshot even if the host reused an editor identifier.
    pub fn begin(&mut self, editor_id: &str, app_id: &str) -> &mut LivingComposition {
        self.invalidate_on_focus_change(editor_id);
        if self
            .active
            .iter()
            .chain(&self.last_committed)
            .any(|c| c.app_id != app_id)
        {
            self.clear();
        }
        let next = &mut self.next_id;
        self.active.get_or_insert_with(|| LivingComposition {
            id: issue_id(next),
            editor_id: editor_id.into(),
            app_id: app_id.into(),
            ..LivingComposition::default()
        })
    }

    fn preedit(&mut self) -> &mut LivingComposition {
        let next = &mut self.next_id;
        let last = self.last_committed.as_ref();
        self.active.get_or_insert_with(|| LivingComposition {
            id: issue_id(next),
            editor_id: last.map(|c| c.editor_id.clone()).unwrap_or_default(),
            app_id: last.map(|c| c.app_id.clone()).unwrap_or_default(),
            ..LivingComposition::default()
        })
    }

    fn current(&self) -> Option<&LivingComposition> {
        self.active
            .as_ref()
            .filter(|c| c.has_text())
            .or(self.last_committed.as_ref())
    }

    pub fn push_span(&mut self, mut span: CompositionSpan) -> u64 {
        if span.id == 0 || span.id <= self.next_id {
            span.id = issue_id(&mut self.next_id);
        } else {
            self.next_id = span.id;
        }
        let id = span.id;
        let composition = self.preedit();
        composition.spans.push(span);
        composition.revision = composition.revision.saturating_add(1);
        id
    }

    /// Replace just the unresolved pinyin tail. Confirmations, other modalities
    /// and holes delimit the decoder's input. Return the consumed byte count so
    /// a partial candidate cannot silently discard the remaining keystrokes.
    pub fn set_spans_from_decode(
        &mut self,
        raw_code: &str,
        decoded: &QuanpinCandidate,
    ) -> Result<usize, String> {
        let raw = raw_code
            .get(..decoded.consumed_len)
            .filter(|s| !s.is_empty() && !decoded.text.is_empty())
            .ok_or("无效的解码范围")?;
        let mut spans = decoded_spans(raw, decoded);
        for span in &mut spans {
            span.id = issue_id(&mut self.next_id);
        }
        let composition = self.preedit();
        let start = composition
            .spans
            .iter()
            .rposition(|s| s.lock != SpanLock::Unlocked || s.origin != SpanOrigin::Pinyin)
            .map_or(0, |index| index + 1);
        composition.spans.truncate(start);
        composition.spans.extend(spans);
        composition.revision = composition.revision.saturating_add(1);
        Ok(raw.len())
    }

    pub fn lock_span(&mut self, span_id: u64, lock: SpanLock) -> Result<(), String> {
        let composition = self.active.as_mut().ok_or("没有预编辑内容")?;
        let index = composition.span_index(span_id)?;
        let span = &mut composition.spans[index];
        if span.lock == lock {
            return Ok(());
        }
        if span.lock == SpanLock::Verbatim || span.origin == SpanOrigin::Hole {
            return Err("原样片段或待填位置不能变更锁定状态".into());
        }
        span.lock = lock;
        composition.revision = composition.revision.saturating_add(1);
        Ok(())
    }

    pub fn insert_hole(&mut self, hint: Option<String>) -> u64 {
        self.push_span(CompositionSpan {
            hole_hint: hint,
            ..CompositionSpan::new(HOLE, SpanOrigin::Hole)
        })
    }

    pub fn fill_hole(
        &mut self,
        span_id: u64,
        surface: impl Into<String>,
        origin: SpanOrigin,
    ) -> Result<(), String> {
        let composition = self.active.as_mut().ok_or("没有预编辑内容")?;
        let index = composition.span_index(span_id)?;
        let old = &composition.spans[index];
        let mut filled = CompositionSpan::new(surface, origin);
        if old.origin != SpanOrigin::Hole
            || old.lock == SpanLock::Verbatim
            || origin == SpanOrigin::Hole
            || filled.surface.trim().is_empty()
            || filled.surface == HOLE
        {
            return Err("无效的回填位置或内容".into());
        }
        filled.id = span_id;
        if filled.lock != SpanLock::Verbatim {
            filled.lock = SpanLock::UserConfirmed;
        }
        composition.spans[index] = filled;
        composition.revision = composition.revision.saturating_add(1);
        Ok(())
    }

    pub fn has_unfilled_holes(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(LivingComposition::has_unfilled_holes)
    }

    pub fn render_surface(&self) -> String {
        self.active
            .as_ref()
            .map(LivingComposition::render_surface)
            .unwrap_or_default()
    }

    /// Record only a complete sentence. The caller supplies the same clock to
    /// expire_recent before accessing a host editor's surrounding text.
    pub fn commit_snapshot(&mut self, now_ms: u64) -> Result<&LivingComposition, String> {
        if self.has_unfilled_holes() {
            return Err("还有待填位置，无法上屏".into());
        }
        let mut composition = self
            .active
            .take_if(|c| c.has_text())
            .ok_or("没有可上屏的内容")?;
        composition.committed_text = Some(composition.render_surface());
        composition.committed_at_ms = now_ms;
        self.subspans.clear();
        Ok(self.last_committed.insert(composition))
    }

    pub fn expire_recent(&mut self, now_ms: u64) {
        if self.last_committed.as_ref().is_some_and(|c| {
            now_ms
                .checked_sub(c.committed_at_ms)
                .is_none_or(|age| age > MAX_RECENT_AGE_MS)
        }) {
            self.last_committed = None;
        }
    }

    pub fn invalidate_on_focus_change(&mut self, editor_id: &str) {
        if self
            .active
            .iter()
            .chain(&self.last_committed)
            .any(|c| c.editor_id != editor_id)
        {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.active = None;
        self.last_committed = None;
        self.subspans.clear();
    }

    /// Whole words use their persistent span IDs. Shorter matches get a
    /// revision-bound ID valid until the next query or change to the sentence.
    pub fn query_retroactive_targets(
        &mut self,
        query_code_or_pinyin: &str,
        clue: Option<&ClueQuery>,
        extra_candidates: &[String],
        ids: Option<&IdsIndex>,
    ) -> Vec<RetroactiveTarget> {
        self.subspans.clear();
        let query = compact_code(query_code_or_pinyin.trim_start_matches(';'));
        let Some(composition) = self.current() else {
            return Vec::new();
        };
        if query.is_empty() {
            return Vec::new();
        }
        let text = composition.render_surface();
        let mut targets = Vec::new();
        let mut next = self.next_id;
        let mut subspans = Vec::new();
        let mut offset = 0;
        for (span_index, span) in composition.spans.iter().enumerate() {
            let start = offset;
            offset += span.surface.len();
            if span.lock == SpanLock::Verbatim
                || span.origin == SpanOrigin::Hole
                || span.surface.is_empty()
            {
                continue;
            }
            for (bytes, score) in match_ranges(span, &query) {
                let span_id = if bytes.len() == span.surface.len() {
                    span.id
                } else {
                    let id = issue_id(&mut next);
                    subspans.push(Subspan {
                        id,
                        composition_id: composition.id,
                        revision: composition.revision,
                        owner: span.id,
                        bytes: bytes.clone(),
                    });
                    id
                };
                let range = start + bytes.start..start + bytes.end;
                let target_text = &text[range.clone()];
                let mut candidates = replacement_candidates(span, &bytes, extra_candidates);
                if let Some(clue) = clue {
                    candidates = filter_candidates_by_clue(&candidates, clue, ids);
                }
                targets.push(RetroactiveTarget {
                    span_id,
                    span_index,
                    utf8_range: (range.start, range.end),
                    utf16_range: utf16_range(&text, &range),
                    before_preview: before(&text[..range.start]).into(),
                    target_text: target_text.into(),
                    after_preview: after(&text[range.end..]).into(),
                    score,
                    candidates,
                });
            }
        }
        self.next_id = next;
        self.subspans = subspans;
        targets.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.utf8_range.cmp(&a.utf8_range))
        });
        targets
    }

    /// Validate all preconditions before updating the in-memory composition.
    /// The host can compare expected_full_text and expected_revision atomically
    /// when applying the returned patch.
    pub fn build_atomic_patch(
        &mut self,
        span_id: u64,
        replacement: impl Into<String>,
        observed_editor_text: Option<&str>,
    ) -> Result<AtomicTextPatch, String> {
        let replacement = replacement.into();
        if replacement.is_empty() {
            return Err("替换内容为空".into());
        }
        let composition = self
            .active
            .as_mut()
            .filter(|c| c.has_text())
            .or(self.last_committed.as_mut())
            .ok_or("没有可回改的句子")?;
        let selection = self.subspans.iter().find(|s| s.id == span_id);
        if selection.is_some_and(|s| {
            s.composition_id != composition.id || s.revision != composition.revision
        }) {
            return Err("回改目标已失效".into());
        }
        let index = composition.span_index(selection.map_or(span_id, |s| s.owner))?;
        let span = &composition.spans[index];
        if span.lock == SpanLock::Verbatim || span.origin == SpanOrigin::Hole {
            return Err("不能修改原样片段或待填位置".into());
        }
        let bytes = selection.map_or(0..span.surface.len(), |s| s.bytes.clone());
        let expected = span
            .surface
            .get(bytes.clone())
            .filter(|s| !s.is_empty())
            .ok_or("无效的回改范围")?;
        let sentence = composition.render_surface();
        if composition
            .committed_text
            .as_ref()
            .is_some_and(|old| old != &sentence)
        {
            return Err("上屏快照与片段不一致".into());
        }
        let observed = observed_editor_text.unwrap_or(&sentence);
        let prefix = observed.strip_suffix(&sentence).ok_or("编辑器句尾已变化")?;
        let offset = prefix.len()
            + composition.spans[..index]
                .iter()
                .map(|s| s.surface.len())
                .sum::<usize>();
        let range = offset + bytes.start..offset + bytes.end;
        if observed.get(range.clone()) != Some(expected) {
            return Err("编辑器目标文本已变化".into());
        }
        let revision = composition
            .revision
            .checked_add(1)
            .ok_or("句子版本已失效")?;
        let patch = AtomicTextPatch {
            composition_id: composition.id,
            expected_revision: composition.revision,
            expected_full_text: observed.to_owned(),
            utf8_range: (range.start, range.end),
            utf16_range: utf16_range(observed, &range),
            expected_span_text: expected.to_owned(),
            replacement,
            keep_cursor_at_end: true,
        };
        let span = &mut composition.spans[index];
        span.surface.replace_range(bytes, &patch.replacement);
        span.lock = SpanLock::UserConfirmed;
        composition.revision = revision;
        if composition.committed_text.is_some() {
            composition.committed_text = Some(composition.render_surface());
        }
        self.subspans.clear();
        Ok(patch)
    }

    /// Terms are already scoped by the caller. Trim the overlap with either
    /// neighbor so that "通知林〔?〕明天" + "林妍明天" suggests only "妍".
    pub fn rank_hole_candidates(
        &self,
        span_id: u64,
        scoped_terms: &[(String, f64)],
        dict_candidates: &[String],
    ) -> Vec<String> {
        let Some(c) = &self.active else {
            return Vec::new();
        };
        let Ok(index) = c.span_index(span_id) else {
            return Vec::new();
        };
        let hole = &c.spans[index];
        if hole.origin != SpanOrigin::Hole {
            return Vec::new();
        }
        let text = c.render_surface();
        let offset = c.spans[..index]
            .iter()
            .map(|s| s.surface.len())
            .sum::<usize>();
        let left = before(&text[..offset]);
        let right = after(&text[offset + hole.surface.len()..]);
        let hint = hole.hole_hint.as_deref().unwrap_or_default().trim();
        let code = compact_code(hint);
        let mut ranked = Vec::new();
        for (term, weight) in scoped_terms
            .iter()
            .map(|(s, w)| (s, Some(*w)))
            .chain(dict_candidates.iter().map(|s| (s, None)))
        {
            let term = term.trim();
            if term.is_empty() || term.contains(HOLE) {
                continue;
            }
            let mut fill = term;
            for (start, _) in left.char_indices() {
                if let Some(rest) = term.strip_prefix(&left[start..]).filter(|s| !s.is_empty()) {
                    fill = rest;
                    break;
                }
            }
            for (end, ch) in right.char_indices().rev() {
                if let Some(rest) = fill
                    .strip_suffix(&right[..end + ch.len_utf8()])
                    .filter(|s| !s.is_empty())
                {
                    fill = rest;
                    break;
                }
            }
            let matched = !hint.is_empty()
                && (fill.contains(hint)
                    || (!code.is_empty() && matches_pronunciation(fill, &code)));
            let overlap = term.chars().count() - fill.chars().count();
            let score = weight.filter(|w| w.is_finite()).unwrap_or_default();
            ranked.push((fill, (matched, overlap, weight.is_some()), score));
        }
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.total_cmp(&a.2)));
        let mut seen = HashSet::new();
        ranked
            .into_iter()
            .filter(|(fill, _, _)| seen.insert(*fill))
            .map(|(fill, _, _)| fill.to_owned())
            .collect()
    }
}

fn issue_id(next: &mut u64) -> u64 {
    *next = next.wrapping_add(1).max(1);
    *next
}

fn before(s: &str) -> &str {
    &s[s.char_indices().rev().nth(3).map_or(0, |(i, _)| i)..]
}

fn after(s: &str) -> &str {
    &s[..s.char_indices().nth(4).map_or(s.len(), |(i, _)| i)]
}

fn utf16_range(text: &str, bytes: &Range<usize>) -> (usize, usize) {
    let start = text[..bytes.start].encode_utf16().count();
    (start, start + text[bytes.clone()].encode_utf16().count())
}

fn compact_code(code: &str) -> String {
    code.split([' ', '\'']).map(normalize_syllable).collect()
}

/// Find exact syllable runs, including alternate readings, without enumerating
/// the Cartesian product of polyphonic characters. Each state is an offset in
/// the query, so the number of possibilities is bounded by its length.
fn phonetic_ranges(text: &str, syllables: &[String], code: &str) -> Vec<Range<usize>> {
    let mut hits = Vec::new();
    let mut states = Vec::<(usize, usize)>::new();
    let mut next = Vec::new();
    let aligned = text.chars().count() == syllables.len();
    for (index, (start, ch)) in text.char_indices().enumerate() {
        states.push((start, 0));
        let mut readings = Vec::new();
        if aligned {
            readings.push(normalize_syllable(&syllables[index]));
        }
        for pinyin in ch.to_pinyin_multi().into_iter().flatten() {
            let plain = normalize_syllable(pinyin.plain());
            if !readings.contains(&plain) {
                readings.push(plain);
            }
        }
        let double: Vec<_> = readings.iter().map(|s| syllable_to_xiaohe(s)).collect();
        for &(from, offset) in &states {
            for syllable in readings.iter().chain(&double) {
                if syllable.is_empty() || !code[offset..].starts_with(syllable) {
                    continue;
                }
                let end = offset + syllable.len();
                if end == code.len() {
                    let range = from..start + ch.len_utf8();
                    if hits.last() != Some(&range) {
                        hits.push(range);
                    }
                } else if !next.contains(&(from, end)) {
                    next.push((from, end));
                }
            }
        }
        states.clear();
        std::mem::swap(&mut states, &mut next);
    }
    hits
}

fn matches_pronunciation(text: &str, code: &str) -> bool {
    phonetic_ranges(text, &[], code)
        .iter()
        .any(|range| range.len() == text.len())
}

fn match_ranges(span: &CompositionSpan, code: &str) -> Vec<(Range<usize>, f64)> {
    let full = 0..span.surface.len();
    if !span.raw_code.is_empty() && compact_code(&span.raw_code) == code {
        return vec![(full, 4.0)];
    }
    if !span.syllables.is_empty() && matches_quanpin_reading(&span.syllables, code) {
        return vec![(full, 3.0)];
    }
    phonetic_ranges(&span.surface, &span.syllables, code)
        .into_iter()
        .map(|bytes| {
            let score = if bytes == full { 2.0 } else { 1.0 };
            (bytes, score)
        })
        .collect()
}

fn replacement_candidates(
    span: &CompositionSpan,
    bytes: &Range<usize>,
    extra: &[String],
) -> Vec<String> {
    let original = &span.surface[bytes.clone()];
    let prefix = &span.surface[..bytes.start];
    let suffix = &span.surface[bytes.end..];
    let mut seen = HashSet::new();
    span.alternatives
        .iter()
        .chain(extra)
        .filter_map(|word| {
            let replacement = word
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix(suffix))
                .or_else(|| {
                    (word.chars().count() == original.chars().count()).then_some(word.as_str())
                })?;
            (!replacement.is_empty() && replacement != original && seen.insert(replacement))
                .then(|| replacement.to_owned())
        })
        .collect()
}

fn decoded_spans(raw: &str, decoded: &QuanpinCandidate) -> Vec<CompositionSpan> {
    // A correction or a non-aligned dictionary entry has no safe internal raw
    // boundary. Preserve that entire edge rather than guessing byte offsets.
    let whole = || {
        vec![CompositionSpan {
            surface: decoded.text.clone(),
            raw_code: raw.into(),
            syllables: decoded.syllables.clone(),
            ..CompositionSpan::default()
        }]
    };
    if decoded.segments.len() < 2
        || decoded.segments.iter().any(String::is_empty)
        || decoded.segments.concat() != decoded.text
        || decoded.text.chars().count() != decoded.syllables.len()
    {
        return whole();
    }
    let lengths: Vec<_> = if matches_quanpin_reading(&decoded.syllables, raw) {
        decoded.syllables.iter().map(String::len).collect()
    } else {
        let codes: Vec<_> = decoded
            .syllables
            .iter()
            .map(|s| syllable_to_xiaohe(s))
            .collect();
        if codes.concat() != raw.replace([' ', '\''], "") {
            return whole();
        }
        codes.iter().map(String::len).collect()
    };
    let mut syllable_start = 0;
    let mut raw_start = 0;
    let mut letters = raw
        .match_indices(|ch: char| ch.is_ascii_alphabetic())
        .peekable();
    let mut spans = Vec::new();
    for segment in &decoded.segments {
        let end = syllable_start + segment.chars().count();
        let count: usize = lengths[syllable_start..end].iter().sum();
        if count == 0 || letters.nth(count - 1).is_none() {
            return whole();
        }
        let raw_end = letters.peek().map_or(raw.len(), |(offset, _)| *offset);
        spans.push(CompositionSpan {
            surface: segment.clone(),
            raw_code: raw[raw_start..raw_end].into(),
            syllables: decoded.syllables[syllable_start..end].to_vec(),
            ..CompositionSpan::default()
        });
        syllable_start = end;
        raw_start = raw_end;
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentence() -> (LivingSession, u64) {
        let mut session = LivingSession::new();
        session.begin("editor1", "chat");
        session.push_span(CompositionSpan::new("麻烦", SpanOrigin::Pinyin));
        let id = session.push_span(CompositionSpan {
            raw_code: "lbyj".into(),
            syllables: vec!["lin".into(), "yan".into()],
            alternatives: vec!["林言".into(), "林妍".into(), "林岩".into()],
            ..CompositionSpan::new("林言", SpanOrigin::Pinyin)
        });
        session.push_span(CompositionSpan::new(
            "明天下午三点前把报价发我",
            SpanOrigin::Speech,
        ));
        (session, id)
    }

    #[test]
    fn preedit_recovers_word_by_reading_or_raw_and_character_by_clue() {
        let (mut session, id) = sentence();
        let original = session.active.clone().expect("preedit");
        let clue = ClueQuery::parse("nv").expect("女");
        for code in ["linyan", "lin'yan", "lbyj", "lín yán"] {
            let targets = session.query_retroactive_targets(code, Some(&clue), &[], None);
            assert_eq!(targets.len(), 1);
            let t = &targets[0];
            assert_eq!(t.span_id, id);
            assert_eq!(t.span_index, 1);
            assert_eq!(t.target_text, "林言");
            assert_eq!(t.utf8_range, (6, 12));
            assert_eq!(t.utf16_range, (2, 4));
            assert_eq!(t.candidates, ["林妍"]);
        }
        let targets = session.query_retroactive_targets(
            ";yan",
            Some(&clue),
            &["妍".into(), "研".into(), "嫣".into()],
            None,
        );
        assert_eq!(targets.len(), 1);
        let t = &targets[0];
        assert_eq!(t.before_preview, "麻烦林");
        assert_eq!(t.target_text, "言");
        assert_eq!(t.after_preview, "明天下午");
        assert_eq!(t.utf8_range, (9, 12));
        assert_eq!(t.utf16_range, (3, 4));
        assert_eq!(t.candidates, ["妍", "嫣"]);
        let patch = session
            .build_atomic_patch(t.span_id, &t.candidates[0], None)
            .expect("valid patch");
        assert_eq!(patch.expected_full_text, original.render_surface());
        assert_eq!(patch.expected_revision, original.revision);
        assert_eq!(patch.expected_span_text, "言");
        assert_eq!(patch.utf8_range, t.utf8_range);
        assert_eq!(patch.utf16_range, t.utf16_range);
        assert!(patch.keep_cursor_at_end);
        let current = session.active.as_ref().expect("preedit");
        assert_eq!(current.revision, original.revision + 1);
        assert_eq!(current.spans[1].lock, SpanLock::UserConfirmed);
        assert_eq!(current.spans[0], original.spans[0]);
        assert_eq!(current.spans[2], original.spans[2]);
        assert_eq!(session.render_surface(), "麻烦林妍明天下午三点前把报价发我");
        assert!(session.build_atomic_patch(t.span_id, "研", None).is_err());
    }

    #[test]
    fn recent_patch_verifies_the_complete_suffix_and_rebases_both_ranges() {
        let (mut session, id) = sentence();
        let committed = session.commit_snapshot(42).expect("complete").clone();
        session.begin("editor1", "chat");
        let targets = session.query_retroactive_targets("linyan", None, &[], None);
        assert_eq!(targets[0].span_id, id);
        for stale in [
            "麻烦林岩明天下午三点前把报价发我",
            "麻烦林言明天下午三点前把报价发她",
            "麻烦林言",
            "",
        ] {
            assert!(session.build_atomic_patch(id, "林妍", Some(stale)).is_err());
            assert_eq!(session.last_committed.as_ref(), Some(&committed));
        }
        let observed = "😀前文 麻烦林言明天下午三点前把报价发我";
        let patch = session
            .build_atomic_patch(id, "林妍", Some(observed))
            .expect("verified suffix");
        assert_eq!(patch.expected_full_text, observed);
        assert_eq!(patch.expected_span_text, "林言");
        assert_eq!(patch.utf8_range, (17, 23));
        assert_eq!(patch.utf16_range, (7, 9));
        assert_eq!(&observed[patch.utf8_range.0..patch.utf8_range.1], "林言");
        let recent = session.last_committed.as_ref().expect("recent");
        assert_eq!(
            recent.committed_text.as_deref(),
            Some("麻烦林妍明天下午三点前把报价发我")
        );
        assert_eq!(recent.revision, committed.revision + 1);
        assert_eq!(recent.spans[1].lock, SpanLock::UserConfirmed);
        assert!(session
            .build_atomic_patch(id, "林燕", Some(observed))
            .is_err());
    }

    #[test]
    fn ambiguous_speech_and_late_results_have_distinct_targets() {
        let mut session = LivingSession::new();
        session.push_span(CompositionSpan::new("提醒😀银行言和言", SpanOrigin::Speech));
        for code in ["hang", "xing"] {
            let hits = session.query_retroactive_targets(code, None, &[], None);
            assert_eq!(hits[0].target_text, "行");
        }
        let hits = session.query_retroactive_targets("yan", None, &[], None);
        assert_eq!(hits.len(), 2);
        assert_ne!(hits[0].span_id, hits[1].span_id);
        assert_eq!(hits[1].before_preview, "醒😀银行");
        assert_eq!(hits[1].utf16_range, (6, 7));
        session
            .build_atomic_patch(hits[1].span_id, "妍", None)
            .expect("selected occurrence");
        assert_eq!(session.render_surface(), "提醒😀银行妍和言");
        let old = session.query_retroactive_targets("yan", None, &[], None)[0].span_id;
        session.push_span(CompositionSpan::new("。", SpanOrigin::Literal));
        assert!(session.build_atomic_patch(old, "研", None).is_err());
        assert!(session
            .query_retroactive_targets("", None, &[], None)
            .is_empty());
        assert!(session
            .query_retroactive_targets("ya", None, &[], None)
            .is_empty());
    }

    #[test]
    fn verbatim_cannot_be_searched_unlocked_or_patched() {
        let (mut session, id) = sentence();
        session.lock_span(id, SpanLock::Verbatim).expect("lock");
        let original = session.active.clone();
        for code in ["lbyj", "linyan", "yan"] {
            assert!(session
                .query_retroactive_targets(code, None, &[], None)
                .is_empty());
        }
        assert!(session.lock_span(id, SpanLock::Unlocked).is_err());
        assert!(session.build_atomic_patch(id, "林妍", None).is_err());
        assert_eq!(session.active, original);
        session.commit_snapshot(20).expect("complete");
        assert!(session.build_atomic_patch(id, "林妍", None).is_err());
    }

    #[test]
    fn a_hole_cannot_escape_to_the_editor_and_refills_only_once() {
        let mut session = LivingSession::new();
        session.push_span(CompositionSpan::new("通知林", SpanOrigin::Speech));
        let hole = session.insert_hole(Some("yan".into()));
        session.push_span(CompositionSpan::new("明天开会", SpanOrigin::Pinyin));
        assert!(session.has_unfilled_holes());
        assert!(session.commit_snapshot(1).is_err());
        assert!(session.build_atomic_patch(hole, "言", None).is_err());
        assert!(session.fill_hole(hole, "", SpanOrigin::Pinyin).is_err());
        assert!(session.fill_hole(hole, "妍", SpanOrigin::Hole).is_err());
        assert_eq!(session.render_surface(), "通知林〔?〕明天开会");
        let terms = [
            ("林言".into(), 8.0),
            ("林妍明天".into(), 4.0),
            ("张".into(), 90.0),
        ];
        assert_eq!(
            session.rank_hole_candidates(hole, &terms, &["嫣".into(), "妍".into()]),
            ["妍", "言", "嫣", "张"]
        );
        session
            .fill_hole(hole, "妍", SpanOrigin::Handwriting)
            .expect("fill");
        assert!(session.fill_hole(hole, "言", SpanOrigin::Speech).is_err());
        assert!(!session.has_unfilled_holes());
        assert!(session.rank_hole_candidates(hole, &terms, &[]).is_empty());
        let committed = session.commit_snapshot(2).expect("complete");
        assert_eq!(
            committed.committed_text.as_deref(),
            Some("通知林妍明天开会")
        );
        assert_eq!(committed.spans[1].id, hole);
        assert_eq!(committed.spans[1].lock, SpanLock::UserConfirmed);
        assert!(committed.spans[1].hole_hint.is_none());
    }

    #[test]
    fn session_keeps_one_sentence_and_invalidates_on_expiry_focus_or_app_change() {
        let (mut session, old) = sentence();
        session.commit_snapshot(100).expect("first");
        let second = session.push_span(CompositionSpan::new("银行", SpanOrigin::Speech));
        assert!(session
            .query_retroactive_targets("yan", None, &[], None)
            .is_empty());
        session.commit_snapshot(200).expect("second");
        assert!(session.build_atomic_patch(old, "林妍", None).is_err());
        session.expire_recent(200 + MAX_RECENT_AGE_MS);
        assert!(session.last_committed.is_some());
        let json = serde_json::to_string(&session).expect("serialize");
        let mut decoded: LivingSession = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded.last_committed, session.last_committed);
        decoded.expire_recent(201 + MAX_RECENT_AGE_MS);
        assert!(decoded.build_atomic_patch(second, "银航", None).is_err());
        decoded = session.clone();
        decoded.begin("editor1", "another-app");
        assert!(decoded.last_committed.is_none());
        session.insert_hole(None);
        session.invalidate_on_focus_change("editor1");
        assert!(session.active.is_some());
        session.invalidate_on_focus_change("editor2");
        assert!(session.active.is_none() && session.last_committed.is_none());
    }

    #[test]
    fn decoder_edges_preserve_raw_keys_and_do_not_replace_protected_prefixes() {
        let mut decoded = QuanpinCandidate {
            scoped_sources: vec![],
            text: "麻烦林言".into(),
            score: 1.0,
            full_span_frecency_bonus: 0.0,
            spatial_edits: 0,
            spatial_guarded: false,
            unsupported_boundaries: 0,
            consumed_len: 0,
            syllables: ["ma", "fan", "lin", "yan"].map(String::from).to_vec(),
            segments: vec!["麻烦".into(), "林言".into()],
        };
        let mut session = LivingSession::new();
        session.push_span(CompositionSpan::new("API", SpanOrigin::Literal));
        session.insert_hole(None);
        for code in ["ma'fan'lin'yan", "mafjlbyj"] {
            decoded.consumed_len = code.len();
            let raw = format!("{code}mingtian");
            assert_eq!(
                session.set_spans_from_decode(&raw, &decoded),
                Ok(code.len())
            );
            assert_eq!(session.render_surface(), "API〔?〕麻烦林言");
            let words = &session.active.as_ref().expect("preedit").spans[2..];
            assert_eq!(words.len(), 2);
            assert_eq!(words[1].surface, "林言");
            assert_eq!(words[1].syllables, ["lin", "yan"]);
            assert_eq!(words[0].raw_code.clone() + &words[1].raw_code, code);
        }
        let original = session.active.clone();
        assert!(session.set_spans_from_decode("n", &decoded).is_err());
        assert_eq!(session.active, original);
        decoded.consumed_len = 4;
        session
            .set_spans_from_decode("mfly", &decoded)
            .expect("abbreviation");
        let words = &session.active.as_ref().expect("preedit").spans[2..];
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].raw_code, "mfly");
    }
}
