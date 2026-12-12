//! Scoped terms and user-authorized facts. Style learning retains only running means.
use crate::{profile::safe_text, ret::is_cjk};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyPolicy {
    pub is_password: bool,
    pub no_personalized_learning: bool,
    pub is_private_app: bool,
    pub pure_offline: bool,
    pub allow_remote_ai: bool,
}

impl PrivacyPolicy {
    // Match EngineState::is_active_privacy_app even when the field flag is
    // supplied independently of the application's privacy setting.
    pub fn can_read_context(&self) -> bool {
        !self.is_password && !self.is_private_app && !self.no_personalized_learning
    }
    pub fn can_read_selection(&self) -> bool {
        self.can_read_context()
    }
    pub fn can_use_personal_memory(&self) -> bool {
        self.can_read_context()
    }
    pub fn can_learn(&self) -> bool {
        self.can_use_personal_memory()
    }
    pub fn can_persist(&self) -> bool {
        self.can_learn()
    }
    pub fn can_call_remote_ai(&self) -> bool {
        self.allow_remote_ai && !self.pure_offline && self.can_read_context()
    }
    pub fn can_use_continuum(&self) -> bool {
        !self.pure_offline && self.can_read_context()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    #[default]
    Global,
    App(String),
    Project(String),
    Session(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermSourceRef {
    pub id: String,
    pub scope: MemoryScope,
}

impl From<&ScopedTerm> for TermSourceRef {
    fn from(term: &ScopedTerm) -> Self {
        Self { id: term.id.clone(), scope: term.scope.clone() }
    }
}

impl MemoryScope {
    fn valid(&self) -> bool {
        match self {
            Self::Global => true,
            Self::App(id) | Self::Project(id) | Self::Session(id) => safe_text(id),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermSource {
    ExplicitCorrection,
    ManualEntry,
    ImportedLexicon,
    #[default]
    ConfirmedSelection,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScopedTerm {
    pub id: String,
    pub canonical: String,
    pub aliases: Vec<String>,
    pub readings: Vec<String>,
    pub scope: MemoryScope,
    pub source: TermSource,
    pub confirmed_count: u32,
    pub locked: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub revision: u64,
    pub deleted: bool,
}

impl ScopedTerm {
    fn valid(&self) -> bool {
        safe_text(&self.id)
            && self.scope.valid()
            && (safe_text(&self.canonical) || (self.deleted && self.canonical.is_empty()))
            && self
                .aliases
                .iter()
                .chain(&self.readings)
                .all(|s| safe_text(s))
    }

    fn manual(&self) -> bool {
        matches!(
            self.source,
            TermSource::ManualEntry | TermSource::ExplicitCorrection
        )
    }

    fn tombstone(&mut self) {
        self.deleted = true;
        self.canonical.clear();
        self.aliases.clear();
        self.readings.clear();
    }

    fn matches(&self, query: &str, pinyin: &str) -> bool {
        query.is_empty()
            || self.canonical.to_ascii_lowercase().contains(query)
            || self
                .aliases
                .iter()
                .any(|a| a.to_ascii_lowercase().contains(query))
            || (!pinyin.is_empty() && self.readings.iter().any(|r| compact(r).contains(pinyin)))
    }

    // A tombstone terminates this identity. A fresh explicit entry gets a new
    // identity. An automatic observation cannot supersede a manual decision.
    fn merge_key(&self) -> (bool, bool, bool, u64, u64, &Self) {
        (
            self.deleted,
            self.locked,
            self.manual(),
            self.revision,
            self.updated_at_ms,
            self,
        )
    }
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '\'')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MemoryFact {
    pub id: String,
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
    pub scope: MemoryScope,
    pub source: String,
    pub updated_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub deleted: bool,
}

impl MemoryFact {
    fn valid(&self) -> bool {
        safe_text(&self.id)
            && self.scope.valid()
            && [&self.title, &self.content, &self.source]
                .iter()
                .all(|s| safe_text(s) || (self.deleted && s.is_empty()))
            && self.tags.iter().all(|s| safe_text(s))
    }

    fn tombstone(&mut self) {
        self.deleted = true;
        self.title.clear();
        self.content.clear();
        self.tags.clear();
        self.source.clear();
    }
}

/// Each ratio is the fraction of commits exhibiting that feature. Equal
/// weighting prevents one long paste from dominating the app's fingerprint.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppStyleFingerprint {
    pub sample_count: u64,
    pub avg_char_len: f32,
    pub cjk_punct_ratio: f32,
    pub english_mix_ratio: f32,
    pub newline_ratio: f32,
    pub polite_marker_ratio: f32,
    pub question_ratio: f32,
    pub manual_tone_override: Option<String>,
}

impl AppStyleFingerprint {
    fn valid(&self) -> bool {
        self.manual_tone_override.as_deref().is_none_or(safe_text)
            && self.avg_char_len.is_finite()
            && self.avg_char_len >= 0.0
            && [
                self.cjk_punct_ratio,
                self.english_mix_ratio,
                self.newline_ratio,
                self.polite_marker_ratio,
                self.question_ratio,
            ]
            .into_iter()
            .all(|n| (0.0..=1.0).contains(&n))
    }

    pub fn observe_committed_text(
        &mut self,
        app_id: &str,
        text: &str,
        policy: &PrivacyPolicy,
    ) -> bool {
        if !policy.can_learn() || !safe_text(app_id) || !safe_text(text) {
            return false;
        }
        self.sample_count = self.sample_count.saturating_add(1);
        let n = self.sample_count as f32;
        self.avg_char_len += (text.chars().count() as f32 - self.avg_char_len) / n;
        let mixed = text.chars().any(is_cjk) && text.bytes().any(|b| b.is_ascii_alphabetic());
        let polite = ["请", "您", "谢谢", "感谢", "麻烦", "辛苦", "敬请"]
            .iter()
            .any(|s| text.contains(s));
        for (mean, present) in [
            (
                &mut self.cjk_punct_ratio,
                text.contains(['，', '。', '！', '？', '、', '；', '：', '“', '”']),
            ),
            (&mut self.english_mix_ratio, mixed),
            (&mut self.newline_ratio, text.contains('\n')),
            (&mut self.polite_marker_ratio, polite),
            (
                &mut self.question_ratio,
                text.contains(['?', '？']) || text.ends_with(['吗', '么']),
            ),
        ] {
            *mean += (u8::from(present) as f32 - *mean) / n;
        }
        true
    }

    pub fn derived_tone(&self) -> &str {
        if let Some(tone) = &self.manual_tone_override {
            return tone;
        }
        if self.sample_count == 0 {
            "尚无样本"
        } else if self.polite_marker_ratio >= 0.5 {
            if self.avg_char_len >= 24.0 {
                "正式礼貌长句"
            } else {
                "简洁礼貌短句"
            }
        } else if self.english_mix_ratio >= 0.4 {
            if self.avg_char_len <= 32.0 {
                "简洁技术中英混排"
            } else {
                "详细技术中英混排"
            }
        } else if self.newline_ratio >= 0.5 {
            "分行分段叙述"
        } else if self.question_ratio >= 0.5 {
            "口语询问为主"
        } else if self.avg_char_len <= 16.0 {
            "口语轻量短句"
        } else if self.cjk_punct_ratio >= 0.5 {
            "完整中文书面表达"
        } else {
            "口语长句叙述"
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScopedMemoryStore {
    #[serde(serialize_with = "persistent_terms")]
    terms: BTreeMap<String, ScopedTerm>,
    #[serde(serialize_with = "persistent_facts")]
    facts: BTreeMap<String, MemoryFact>,
    app_styles: BTreeMap<String, AppStyleFingerprint>,
    active_project: Option<String>,
    app_project_bindings: BTreeMap<String, String>,
    revision: u64,
    #[serde(skip)]
    active_session: Option<(String, Option<String>, String)>,
}

fn persistent_terms<S: Serializer>(
    terms: &BTreeMap<String, ScopedTerm>,
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_map(
        terms
            .iter()
            .filter(|(_, t)| !matches!(t.scope, MemoryScope::Session(_))),
    )
}

fn persistent_facts<S: Serializer>(
    facts: &BTreeMap<String, MemoryFact>,
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_map(
        facts
            .iter()
            .filter(|(_, f)| !matches!(f.scope, MemoryScope::Session(_))),
    )
}

impl<'de> Deserialize<'de> for ScopedMemoryStore {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Snapshot {
            terms: BTreeMap<String, ScopedTerm>,
            facts: BTreeMap<String, MemoryFact>,
            app_styles: BTreeMap<String, AppStyleFingerprint>,
            active_project: Option<String>,
            app_project_bindings: BTreeMap<String, String>,
            revision: u64,
        }
        let data = Snapshot::deserialize(d)?;
        if !data
            .terms
            .iter()
            .all(|(k, t)| k == &t.id && t.valid() && !matches!(t.scope, MemoryScope::Session(_)))
            || !data.facts.iter().all(|(k, f)| {
                k == &f.id && f.valid() && !matches!(f.scope, MemoryScope::Session(_))
            })
            || !data
                .app_styles
                .iter()
                .all(|(app, style)| safe_text(app) && style.valid())
            || !data.active_project.as_deref().is_none_or(safe_text)
            || !data
                .app_project_bindings
                .iter()
                .all(|(app, p)| safe_text(app) && safe_text(p))
        {
            return Err(serde::de::Error::custom("invalid memory snapshot"));
        }
        Ok(Self {
            revision: data
                .terms
                .values()
                .fold(data.revision, |rev, t| rev.max(t.revision)),
            terms: data.terms,
            facts: data.facts,
            app_styles: data.app_styles,
            active_project: data.active_project,
            app_project_bindings: data.app_project_bindings,
            active_session: None,
        })
    }
}

/// All consumers use the same resolved app, project and foreground session.
struct Context<'a> {
    app: &'a str,
    project: Option<&'a str>,
    session: Option<&'a str>,
    now_ms: u64,
}

impl Context<'_> {
    fn rank(&self, scope: &MemoryScope, deleted: bool, expires: Option<u64>) -> Option<u8> {
        if deleted || expires.is_some_and(|end| end <= self.now_ms) {
            return None;
        }
        match scope {
            MemoryScope::Session(s) if self.session == Some(s.as_str()) => Some(3),
            MemoryScope::Project(p) if self.project == Some(p.as_str()) => Some(2),
            MemoryScope::App(a) if self.app == a => Some(1),
            MemoryScope::Global => Some(0),
            _ => None,
        }
    }
}

impl ScopedMemoryStore {
    pub fn terms(&self) -> &BTreeMap<String, ScopedTerm> {
        &self.terms
    }
    pub fn facts(&self) -> &BTreeMap<String, MemoryFact> {
        &self.facts
    }
    pub fn app_styles(&self) -> &BTreeMap<String, AppStyleFingerprint> {
        &self.app_styles
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    fn advance(&mut self) -> u64 {
        self.revision = self.revision.saturating_add(1);
        self.revision
    }

    pub fn observe_committed_text(
        &mut self,
        app_id: &str,
        text: &str,
        policy: &PrivacyPolicy,
    ) -> bool {
        if let Some(style) = self.app_styles.get_mut(app_id) {
            if !style.observe_committed_text(app_id, text, policy) {
                return false;
            }
        } else {
            let mut style = AppStyleFingerprint::default();
            if !style.observe_committed_text(app_id, text, policy) {
                return false;
            }
            self.app_styles.insert(app_id.into(), style);
        }
        self.advance();
        true
    }

    pub fn set_manual_tone(&mut self, app_id: &str, tone: Option<&str>) -> bool {
        if !safe_text(app_id) || tone.is_some_and(|s| !safe_text(s)) {
            return false;
        }
        self.app_styles
            .entry(app_id.into())
            .or_default()
            .manual_tone_override = tone.map(str::to_owned);
        self.advance();
        true
    }

    pub fn set_active_project(&mut self, project: Option<&str>) -> bool {
        if project.is_some_and(|s| !safe_text(s)) {
            return false;
        }
        self.active_project = project.map(str::to_owned);
        self.advance();
        true
    }

    pub fn bind_app_to_project(&mut self, app_id: &str, project: Option<&str>) -> bool {
        if !safe_text(app_id) || project.is_some_and(|s| !safe_text(s)) {
            return false;
        }
        if let Some(project) = project {
            self.app_project_bindings
                .insert(app_id.into(), project.into());
        } else {
            self.app_project_bindings.remove(app_id);
        }
        self.advance();
        true
    }

    pub fn resolve_project(&self, app_id: &str) -> Option<&str> {
        self.app_project_bindings
            .get(app_id)
            .map(String::as_str)
            .or(self.active_project.as_deref())
    }

    /// The host supplies a unique editor session id. No session matches by default.
    pub fn set_active_session(
        &mut self,
        app_id: &str,
        project: Option<&str>,
        session: Option<&str>,
    ) -> bool {
        let next = session
            .filter(|id| safe_text(id) && safe_text(app_id) && project.is_none_or(safe_text))
            .map(|id| {
                let project = project
                    .or_else(|| self.resolve_project(app_id))
                    .map(str::to_owned);
                (app_id.into(), project, id.into())
            });
        if next != self.active_session {
            if let Some((_, _, old)) = self.active_session.take() {
                let expired = MemoryScope::Session(old);
                self.terms.retain(|_, t| t.scope != expired);
                self.facts.retain(|_, f| f.scope != expired);
            }
            self.active_session = next;
        }
        session.is_none() || self.active_session.is_some()
    }

    fn context<'a>(&'a self, app: &'a str, project: Option<&'a str>, now_ms: u64) -> Context<'a> {
        let project = project.or_else(|| self.resolve_project(app));
        let session = self
            .active_session
            .as_ref()
            .filter(|(a, p, _)| a == app && p.as_deref() == project)
            .map(|(_, _, id)| id.as_str());
        Context {
            app,
            project,
            session,
            now_ms,
        }
    }

    pub fn upsert_term(&mut self, mut term: ScopedTerm) -> bool {
        if !term.valid() {
            return false;
        }
        if let Some(old) = self.terms.get(&term.id) {
            if old.deleted
                || old.scope != term.scope
                || (!term.deleted
                    && ((old.locked && !term.locked) || (old.manual() && !term.manual())))
            {
                return false;
            }
        }
        if term.deleted {
            term.tombstone();
        }
        self.revision = self.revision.max(term.revision);
        term.revision = self.advance();
        self.terms.insert(term.id.clone(), term);
        true
    }

    pub fn upsert_fact(&mut self, mut fact: MemoryFact) -> bool {
        if !fact.valid()
            || self.facts.get(&fact.id).is_some_and(|old| {
                old.deleted || old.scope != fact.scope || old.updated_at_ms > fact.updated_at_ms
            })
        {
            return false;
        }
        if fact.deleted {
            fact.tombstone();
        }
        self.facts.insert(fact.id.clone(), fact);
        self.advance();
        true
    }

    /// Return the identity for undo. Repeated corrections retain earlier spellings.
    pub fn record_explicit_correction(
        &mut self,
        wrong: &str,
        correct: &str,
        reading: &str,
        scope: MemoryScope,
        now_ms: u64,
    ) -> Option<String> {
        let (wrong, correct, reading) = (wrong.trim(), correct.trim(), reading.trim());
        if !safe_text(wrong)
            || !safe_text(correct)
            || wrong == correct
            || (!reading.is_empty() && !safe_text(reading))
            || !scope.valid()
        {
            return None;
        }
        let existing = self.terms.values().find(|t| {
            t.scope == scope
                && !t.deleted
                && t.canonical == correct
                && t.expires_at_ms.is_none_or(|end| end > now_ms)
        });
        let mut term = if let Some(existing) = existing {
            existing.clone()
        } else {
            // Opaque ids let a tombstone discard the personal text entirely.
            let key = serde_json::to_vec(&(&scope, correct, now_ms)).ok()?;
            let hash = crate::sync::sha256_hex(&key);
            let id = format!(
                "term.{}.{}.{}.{}",
                &hash[..8],
                &hash[8..16],
                &hash[16..24],
                &hash[24..32]
            );
            ScopedTerm {
                id,
                scope,
                canonical: correct.into(),
                created_at_ms: now_ms,
                ..Default::default()
            }
        };
        if !term.aliases.iter().any(|a| a == wrong) {
            term.aliases.push(wrong.into());
        }
        if !reading.is_empty() && !term.readings.iter().any(|r| compact(r) == compact(reading)) {
            term.readings.push(reading.to_ascii_lowercase());
        }
        term.source = TermSource::ExplicitCorrection;
        term.locked = true;
        term.confirmed_count = term.confirmed_count.saturating_add(1);
        term.updated_at_ms = now_ms;
        let id = term.id.clone();
        self.upsert_term(term).then_some(id)
    }

    pub(crate) fn confirm_sources(&mut self, sources: &[TermSourceRef], now: u64) -> bool {
        let mut changed = false;
        for (i, source) in sources.iter().enumerate() {
            if source.scope == MemoryScope::Global || sources[..i].contains(source) { continue; }
            if let Some(term) = self.terms.get_mut(&source.id).filter(|t|
                !t.deleted && t.scope == source.scope && t.expires_at_ms.is_none_or(|end| end > now)) {
                term.confirmed_count = term.confirmed_count.saturating_add(1);
                term.updated_at_ms = now;
                changed = true;
            }
        }
        if changed { self.advance(); }
        changed
    }

    pub fn lock_term(&mut self, id: &str, now_ms: u64) -> bool {
        let Some(term) = self.terms.get_mut(id).filter(|t| !t.deleted) else {
            return false;
        };
        term.locked = true;
        term.updated_at_ms = now_ms;
        self.revision = self.revision.saturating_add(1);
        term.revision = self.revision;
        true
    }

    pub fn delete_term(&mut self, id: &str) -> bool {
        let Some(term) = self.terms.get_mut(id).filter(|t| !t.deleted) else {
            return false;
        };
        term.tombstone();
        self.revision = self.revision.saturating_add(1);
        term.revision = self.revision;
        true
    }

    pub fn purge_expired(&mut self, now_ms: u64) -> usize {
        let mut removed = 0;
        for t in self.terms.values_mut() {
            if !t.deleted && t.expires_at_ms.is_some_and(|end| end <= now_ms) {
                t.tombstone();
                self.revision = self.revision.saturating_add(1);
                t.revision = self.revision;
                t.updated_at_ms = now_ms;
                removed += 1;
            }
        }
        for f in self.facts.values_mut() {
            if !f.deleted && f.expires_at_ms.is_some_and(|end| end <= now_ms) {
                f.tombstone();
                f.updated_at_ms = now_ms;
                self.revision = self.revision.saturating_add(1);
                removed += 1;
            }
        }
        removed
    }

    fn ranked_terms(&self, ctx: &Context<'_>, query: &str) -> Vec<(u8, &ScopedTerm)> {
        let query = query.trim().to_ascii_lowercase();
        let pinyin = compact(&query);
        let mut terms: Vec<_> = self
            .terms
            .values()
            .filter_map(|t| {
                let rank = ctx.rank(&t.scope, t.deleted, t.expires_at_ms)?;
                t.matches(&query, &pinyin).then_some((rank, t))
            })
            .collect();
        terms.sort_by_key(|(rank, t)| {
            Reverse((
                *rank,
                t.locked,
                t.manual(),
                // A new explicit correction supersedes an older frequent alias.
                (t.source == TermSource::ExplicitCorrection)
                    .then_some((t.updated_at_ms, t.revision)),
                t.confirmed_count,
                t.updated_at_ms,
                t.revision,
            ))
        });
        terms
    }

    pub fn recall_terms_for_context(
        &self,
        app_id: &str,
        project: Option<&str>,
        query_pinyin_or_text: &str,
        now_ms: u64,
    ) -> Vec<&ScopedTerm> {
        let ctx = self.context(app_id, project, now_ms);
        self.ranked_terms(&ctx, query_pinyin_or_text)
            .into_iter()
            .map(|(_, t)| t)
            .collect()
    }

    pub fn export_asr_hotwords_and_aliases(
        &self,
        app_id: &str,
        project: Option<&str>,
        now_ms: u64,
        limit: usize,
    ) -> (Vec<String>, Vec<(String, String)>) {
        let mut hotwords = Vec::new();
        let mut aliases = Vec::new();
        let mut spellings = BTreeSet::new();
        let mut redirected = BTreeSet::new();
        // A lower-ranked alias must never override an already selected spelling.
        for t in self.recall_terms_for_context(app_id, project, "", now_ms) {
            if redirected.contains(&t.canonical) {
                continue;
            }
            if !spellings.contains(&t.canonical) {
                if hotwords.len() == limit {
                    continue;
                }
                spellings.insert(&t.canonical);
                hotwords.push(t.canonical.clone());
            }
            for alias in &t.aliases {
                if !spellings.contains(alias) && redirected.insert(alias) {
                    aliases.push((alias.clone(), t.canonical.clone()));
                }
            }
        }
        (hotwords, aliases)
    }

    pub fn export_protected_entities(
        &self,
        app_id: &str,
        project: Option<&str>,
        now_ms: u64,
    ) -> Vec<String> {
        self.export_asr_hotwords_and_aliases(app_id, project, now_ms, usize::MAX)
            .0
    }

    /// Return insertable text, matching fact titles, tags and content as well as term readings.
    pub fn search_facts_and_terms(
        &self,
        query: &str,
        app_id: &str,
        project: Option<&str>,
        now_ms: u64,
    ) -> Vec<String> {
        let ctx = self.context(app_id, project, now_ms);
        let mut hits: Vec<_> = self
            .ranked_terms(&ctx, query)
            .into_iter()
            .map(|(rank, t)| (rank, &t.canonical))
            .collect();
        let query = query.trim().to_ascii_lowercase();
        hits.extend(self.facts.values().filter_map(|f| {
            let rank = ctx.rank(&f.scope, f.deleted, f.expires_at_ms)?;
            [&f.title, &f.content]
                .into_iter()
                .chain(&f.tags)
                .any(|value| value.to_ascii_lowercase().contains(&query))
                .then_some((rank, &f.content))
        }));
        hits.sort_by_key(|(rank, _)| Reverse(*rank));
        let mut seen = BTreeSet::new();
        hits.into_iter()
            .filter(|(_, text)| seen.insert(*text))
            .map(|(_, text)| text.clone())
            .collect()
    }

    /// Merge snapshots without importing another device's foreground app/session.
    /// Counters are snapshots, so replaying the same observations is idempotent.
    pub fn merge_remote(&mut self, remote: &ScopedMemoryStore) {
        for (id, t) in &remote.terms {
            if !matches!(t.scope, MemoryScope::Session(_))
                && self
                    .terms
                    .get(id)
                    .is_none_or(|old| old.scope == t.scope && t.merge_key() > old.merge_key())
            {
                self.terms.insert(id.clone(), t.clone());
            }
        }
        for (id, f) in &remote.facts {
            if !matches!(f.scope, MemoryScope::Session(_))
                && self.facts.get(id).is_none_or(|old| {
                    old.scope == f.scope
                        && (f.deleted, f.updated_at_ms, f) > (old.deleted, old.updated_at_ms, old)
                })
            {
                self.facts.insert(id.clone(), f.clone());
            }
        }
        for (app, incoming) in &remote.app_styles {
            let local = self.app_styles.entry(app.clone()).or_default();
            let manual = local
                .manual_tone_override
                .clone()
                .or_else(|| incoming.manual_tone_override.clone());
            if incoming.sample_count > local.sample_count {
                local.clone_from(incoming);
            }
            local.manual_tone_override = manual;
        }
        self.revision = self.revision.max(remote.revision);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_matrix() {
        for flags in 0..32 {
            let policy = PrivacyPolicy {
                is_password: flags & 1 != 0,
                no_personalized_learning: flags & 2 != 0,
                is_private_app: flags & 4 != 0,
                pure_offline: flags & 8 != 0,
                allow_remote_ai: flags & 16 != 0,
            };
            let local = flags & 7 == 0;
            assert_eq!(
                [
                    policy.can_read_context(),
                    policy.can_read_selection(),
                    policy.can_use_personal_memory(),
                    policy.can_learn(),
                    policy.can_persist()
                ],
                [local; 5]
            );
            assert_eq!(
                policy.can_call_remote_ai(),
                local && !policy.pure_offline && policy.allow_remote_ai
            );
            assert_eq!(policy.can_use_continuum(), local && !policy.pure_offline);
            let mut s = ScopedMemoryStore::default();
            assert_eq!(s.observe_committed_text("chat", "你好", &policy), local);
            assert_eq!(s.app_styles().is_empty(), !local);
        }
        assert!(!PrivacyPolicy::default().can_call_remote_ai());
    }

    fn term(id: &str, scope: MemoryScope) -> ScopedTerm {
        ScopedTerm {
            id: id.into(),
            canonical: id.into(),
            scope,
            readings: vec!["lin yan".into()],
            ..Default::default()
        }
    }

    fn fact(id: &str, scope: MemoryScope) -> MemoryFact {
        MemoryFact {
            id: id.into(),
            scope,
            title: "项目会议".into(),
            content: "一楼会议室".into(),
            tags: vec!["评审".into()],
            source: "manual".into(),
            ..Default::default()
        }
    }

    #[test]
    fn correction_drives_all_modalities_without_cross_project_aliases() {
        let mut s = ScopedMemoryStore::default();
        assert!(s.set_active_project(Some("法务")));
        assert!(s.bind_app_to_project("draw", Some("设计")));
        assert_eq!(s.resolve_project("draw"), Some("设计"));
        assert_eq!(s.resolve_project("chat"), Some("法务"));
        let design = MemoryScope::Project("设计".into());
        let id = s.record_explicit_correction("林言", "林妍", "lin yan", design.clone(), 1);
        assert!(id.is_some());
        assert_eq!(
            s.record_explicit_correction("林岩", "林妍", "LinYan", design.clone(), 2),
            id
        );
        assert!(s
            .record_explicit_correction(
                "林妍",
                "林言",
                "lin yan",
                MemoryScope::Project("法务".into()),
                3
            )
            .is_some());
        assert!(s.upsert_fact(fact("meeting", design)));
        for q in ["林言", "林妍", "LIN'yan", "lin yan"] {
            let terms = s.recall_terms_for_context("draw", None, q, 5);
            assert_eq!(terms.len(), 1);
            assert_eq!(terms[0].canonical, "林妍");
            assert_eq!(terms[0].confirmed_count, 2);
            assert!(terms[0].locked);
            assert_eq!(terms[0].readings, ["lin yan"]);
            assert_eq!(s.search_facts_and_terms(q, "draw", None, 5), ["林妍"]);
        }
        let (words, aliases) = s.export_asr_hotwords_and_aliases("draw", None, 5, 8);
        assert_eq!(words, ["林妍"]);
        assert_eq!(
            aliases,
            [
                ("林言".into(), "林妍".into()),
                ("林岩".into(), "林妍".into())
            ]
        );
        assert_eq!(
            crate::voice_edit::clean_and_self_correct("通知林言", &aliases, &words, &[])
                .cleaned_text,
            "通知林妍"
        );
        assert_eq!(
            s.export_protected_entities("draw", Some("法务"), 5),
            ["林言"]
        );
        assert_eq!(s.export_protected_entities("chat", None, 5), ["林言"]);
        assert_eq!(
            s.search_facts_and_terms("评审", "draw", None, 5),
            ["一楼会议室"]
        );
        assert!(s.search_facts_and_terms("评审", "chat", None, 5).is_empty());
        assert!(s
            .export_asr_hotwords_and_aliases("draw", None, 5, 0)
            .1
            .is_empty());
    }

    #[test]
    fn scope_rank_lock_conflicts_and_transient_session() -> Result<(), serde_json::Error> {
        let mut s = ScopedMemoryStore::default();
        for (name, scope, locked) in [
            ("全局", MemoryScope::Global, true),
            ("应用", MemoryScope::App("chat".into()), true),
            ("项目", MemoryScope::Project("设计".into()), false),
            ("锁定", MemoryScope::Project("设计".into()), true),
            ("会话词", MemoryScope::Session("editor".into()), false),
        ] {
            assert!(s.upsert_term(ScopedTerm {
                locked,
                aliases: vec!["同音".into()],
                ..term(name, scope)
            }));
        }
        assert!(s.upsert_fact(fact("session_fact", MemoryScope::Session("editor".into()))));
        assert!(s.set_active_session("chat", Some("设计"), Some("editor")));
        let (hotwords, aliases) = s.export_asr_hotwords_and_aliases("chat", Some("设计"), 3, 8);
        assert_eq!(hotwords, ["会话词", "锁定", "项目", "应用", "全局"]);
        assert_eq!(aliases, [("同音".into(), "会话词".into())]);
        assert_eq!(
            s.export_protected_entities("chat", Some("法务"), 3),
            ["应用", "全局"]
        );
        assert_eq!(
            s.export_protected_entities("mail", Some("设计"), 3),
            ["锁定", "项目", "全局"]
        );
        let json = serde_json::to_string(&s)?;
        assert!(!json.contains("会话词") && !json.contains("session_fact"));
        let mut copy: ScopedMemoryStore = serde_json::from_str(&json)?;
        copy.merge_remote(&s);
        assert_eq!(copy.terms().len(), 4);
        assert!(copy.facts().is_empty());
        assert!(s.set_active_session("chat", Some("法务"), Some("editor")));
        assert_eq!(s.terms().len(), 4);
        assert!(s.facts().is_empty());
        Ok(())
    }

    #[test]
    fn merge_resolves_equal_clocks_without_crossing_scopes() {
        let scope = MemoryScope::Project("设计".into());
        let mut local = ScopedMemoryStore::default();
        let mut remote = ScopedMemoryStore::default();
        let old = ScopedTerm {
            updated_at_ms: 4,
            ..term("name", scope.clone())
        };
        assert!(local.upsert_term(old.clone()));
        assert!(remote.upsert_term(ScopedTerm {
            canonical: "林妍".into(),
            updated_at_ms: 5,
            ..old.clone()
        }));
        assert_eq!(local.revision(), remote.revision());
        local.merge_remote(&remote);
        assert_eq!(local.terms()["name"].canonical, "林妍");
        let mut other = ScopedMemoryStore::default();
        assert!(other.upsert_term(ScopedTerm {
            updated_at_ms: 5,
            canonical: "林岩".into(),
            ..old.clone()
        }));
        let mut reverse = other.clone();
        reverse.merge_remote(&local);
        local.merge_remote(&other);
        assert_eq!(local.terms(), reverse.terms());
        let mut collision = ScopedMemoryStore::default();
        assert!(collision.upsert_term(ScopedTerm {
            revision: 40,
            scope: MemoryScope::Project("法务".into()),
            ..old
        }));
        local.merge_remote(&collision);
        assert_eq!(local.terms()["name"].scope, scope);
    }

    #[test]
    fn duplicate_canonicals_keep_nonconflicting_aliases() {
        let mut store = ScopedMemoryStore::default();
        for (scope, wrong, correct) in [
            (MemoryScope::App("chat".into()), "林言", "林妍"),
            (MemoryScope::Global, "林岩", "林妍"),
            (MemoryScope::Global, "林妍", "林言"),
        ] {
            assert!(store
                .record_explicit_correction(wrong, correct, "lin yan", scope, 42)
                .is_some());
        }
        let (words, aliases) = store.export_asr_hotwords_and_aliases("chat", None, 50, 1);
        assert_eq!(words, ["林妍"]);
        assert_eq!(
            aliases,
            [
                ("林言".into(), "林妍".into()),
                ("林岩".into(), "林妍".into())
            ]
        );
        let app = MemoryScope::App("chat".into());
        assert!(store
            .record_explicit_correction("林言", "林妍", "lin yan", app.clone(), 51)
            .is_some());
        assert!(store
            .record_explicit_correction("林言", "林颜", "lin yan", app, 52)
            .is_some());
        let (_, aliases) = store.export_asr_hotwords_and_aliases("chat", None, 53, 8);
        assert!(aliases.contains(&("林言".into(), "林颜".into())));
        assert!(!aliases.contains(&("林言".into(), "林妍".into())));
    }

    #[test]
    fn tombstones_expiry_and_manual_rules_survive_replay() {
        let mut s = ScopedMemoryStore::default();
        assert!(s.upsert_term(ScopedTerm {
            expires_at_ms: Some(10),
            ..term("短期", MemoryScope::Global)
        }));
        assert!(s.upsert_fact(MemoryFact {
            expires_at_ms: Some(10),
            ..fact("expired", MemoryScope::Global)
        }));
        assert!(s.upsert_term(ScopedTerm {
            locked: true,
            source: TermSource::ManualEntry,
            ..term("手工", MemoryScope::Global)
        }));
        let mut automatic = ScopedMemoryStore::default();
        assert!(automatic.upsert_term(ScopedTerm {
            canonical: "统计".into(),
            revision: 20,
            ..term("手工", MemoryScope::Global)
        }));
        assert!(!s.upsert_term(term("手工", MemoryScope::Global)));
        s.merge_remote(&automatic);
        automatic.merge_remote(&s);
        assert_eq!(s.terms()["手工"].canonical, "手工");
        assert_eq!(automatic.terms(), s.terms());
        assert_eq!(s.search_facts_and_terms("", "", None, 9).len(), 3);
        assert_eq!(s.search_facts_and_terms("", "", None, 10), ["手工"]);
        assert_eq!(s.purge_expired(10), 2);
        assert_eq!(s.purge_expired(11), 0);
        assert!(s.delete_term("手工"));
        assert!(!s.delete_term("手工"));
        let rev = s.revision();
        s.merge_remote(&automatic);
        automatic.merge_remote(&s);
        assert_eq!(rev, s.revision());
        assert!(automatic
            .terms()
            .values()
            .all(|t| t.deleted && t.canonical.is_empty()));
        assert!(automatic.facts()["expired"].deleted);
        assert!(automatic.search_facts_and_terms("", "", None, 0).is_empty());
    }

    #[test]
    fn reject_sensitive_write_fields_and_untrusted_snapshots() {
        let mut s = ScopedMemoryStore::default();
        let secret = "token=123";
        assert!(s
            .record_explicit_correction(secret, "林妍", "", MemoryScope::Global, 1)
            .is_none());
        assert!(!s.upsert_term(ScopedTerm {
            readings: vec![secret.into()],
            ..term("词", MemoryScope::Global)
        }));
        assert!(!s.upsert_term(term("词", MemoryScope::Project(secret.into()))));
        assert!(!s.upsert_fact(MemoryFact {
            tags: vec![secret.into()],
            ..fact("safe", MemoryScope::Global)
        }));
        assert!(!s.set_manual_tone("chat", Some(secret)));
        assert!(!s.bind_app_to_project("chat", Some(secret)));
        assert!(!s.observe_committed_text("chat", secret, &PrivacyPolicy::default()));
        assert_eq!(s.revision(), 0);
        assert!(
            serde_json::from_str::<ScopedMemoryStore>(r#"{"active_project":"token=123"}"#).is_err()
        );
    }

    #[test]
    fn style_has_running_aggregates_only_and_respects_manual_tone() -> Result<(), serde_json::Error>
    {
        let mut s = ScopedMemoryStore::default();
        let policy = PrivacyPolicy::default();
        let raw = "请您确认明天上午的项目会议是否方便调整到周四下午，谢谢！";
        assert!(s.observe_committed_text("mail", raw, &policy));
        assert_eq!(s.app_styles()["mail"].derived_tone(), "正式礼貌长句");
        assert!(s.observe_committed_text("editor", "检查 Rust API", &policy));
        assert_eq!(s.app_styles()["editor"].derived_tone(), "简洁技术中英混排");
        assert!(s.observe_committed_text("chat", "好呀", &policy));
        assert_eq!(s.app_styles()["chat"].derived_tone(), "口语轻量短句");
        assert!(s.set_manual_tone("chat", Some("专业表达")));
        assert!(s.observe_committed_text("chat", "走\n吗？", &policy));
        let style = &s.app_styles()["chat"];
        assert_eq!(style.sample_count, 2);
        assert_eq!(style.avg_char_len, 3.);
        assert_eq!(style.question_ratio, 0.5);
        assert_eq!(style.newline_ratio, 0.5);
        assert_eq!(style.cjk_punct_ratio, 0.5);
        assert_eq!(style.derived_tone(), "专业表达");
        let json = serde_json::to_string(&s)?;
        assert!(!json.contains("明天上午") && !json.contains("Rust") && !json.contains("好呀"));
        let mut other: ScopedMemoryStore = serde_json::from_str(&json)?;
        assert!(other.set_manual_tone("chat", None));
        assert!(other.observe_committed_text("chat", "好的", &policy));
        s.merge_remote(&other);
        s.merge_remote(&other);
        assert_eq!(s.app_styles()["chat"].sample_count, 3);
        assert_eq!(s.app_styles()["chat"].derived_tone(), "专业表达");
        Ok(())
    }
}
