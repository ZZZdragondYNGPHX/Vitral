//! Target-owned, in-memory collaboration. Pairing material is exchanged out of band.
//! Network messages can propose text but only a local accept_offer can release it.
use crate::clip_ocr::OcrBlock;
use crate::error::VitralError;
use crate::sync::{
    base64_decode, base64_encode, decrypt_envelope_auto, encrypt_envelope_v2, V2_MAGIC,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

const PAIR_TTL_MS: u64 = 120_000;
const EVENT_LIMIT: usize = 64;
pub(crate) const FRAME_LIMIT: usize = 512 * 1024;
const MESSAGE_PURPOSE: &str = "continuum_message";
const DRAFT_PURPOSE: &str = "continuum_draft";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuumCapability {
    VoiceMic,
    HandwritingPad,
    OcrScanner,
    DraftHandoff,
    ClueAssist,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceGrant {
    pub device_id: String,
    pub device_name: String,
    pub shared_secret_hex: String,
    pub capabilities: Vec<ContinuumCapability>,
    pub paired_at_ms: u64,
    pub revoked: bool,
}

impl std::fmt::Debug for PairedDeviceGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairedDeviceGrant")
            .field("device_id", &self.device_id)
            .field("capabilities", &self.capabilities)
            .field("revoked", &self.revoked)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuumSessionState {
    Pending,
    Active,
    OfferReady,
    AwaitingCommit,
    Committed,
    Cancelled,
    Expired,
}

impl ContinuumSessionState {
    pub(crate) fn live(self) -> bool {
        matches!(self, Self::Pending | Self::Active | Self::OfferReady | Self::AwaitingCommit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorBinding {
    pub editor_id: String,
    pub editor_epoch: u64,
    pub app_id: String,
    pub is_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContinuumPayload {
    PreviewText {
        text: String,
        revision: u64,
        stable_prefix: String,
    },
    StrokeBatch {
        strokes: Vec<(f32, f32, u64)>,
        pen_up: bool,
        target_slot: Option<usize>,
    },
    AudioChunk {
        sample_rate: u32,
        pcm_b64: String,
        rms_level: f32,
    },
    OcrCapture {
        blocks: Vec<OcrBlock>,
        full_text: String,
    },
    ClueHint {
        clue_text: String,
        radical: Option<char>,
    },
    FinalOffer {
        commit_id: String,
        text: String,
        revision: u64,
    },
}

impl ContinuumPayload {
    fn allowed(&self, cap: ContinuumCapability) -> bool {
        use ContinuumCapability::*;
        match self {
            Self::PreviewText { .. } | Self::FinalOffer { .. } => {
                matches!(cap, VoiceMic | HandwritingPad | OcrScanner)
            }
            Self::StrokeBatch { .. } => cap == HandwritingPad,
            Self::AudioChunk { .. } => cap == VoiceMic,
            Self::OcrCapture { .. } => cap == OcrScanner,
            Self::ClueHint { .. } => cap == ClueAssist,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuumSession {
    pub session_id: String,
    pub target_device_id: String,
    pub peer_device_id: String,
    pub capability: ContinuumCapability,
    pub binding: EditorBinding,
    pub state: ContinuumSessionState,
    pub last_seq: u64,
    pub latest_preview: String,
    pub pending_offer: Option<(String, String)>,
    pub committed_ids: Vec<String>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftHandoff {
    pub draft_id: String,
    pub revision: u64,
    pub base_revision: u64,
    pub owner_device: String,
    pub text: String,
    /// Half-open Unicode character offsets.
    pub locked_spans: Vec<(usize, usize)>,
    pub language: String,
    pub updated_at_ms: u64,
    pub expires_at_ms: u64,
    #[serde(default)]
    pub conflict_copy: Option<Box<DraftHandoff>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContinuumEvent {
    Message {
        session_id: String,
        seq: u64,
        payload: ContinuumPayload,
    },
    Draft {
        session_id: String,
        seq: u64,
        draft_id: String,
        revision: u64,
    },
}

impl ContinuumEvent {
    fn session_id(&self) -> &str {
        match self {
            Self::Message { session_id, .. } | Self::Draft { session_id, .. } => session_id,
        }
    }

    fn preview(&self) -> bool {
        matches!(
            self,
            Self::Message {
                payload: ContinuumPayload::PreviewText { .. },
                ..
            }
        )
    }
}

#[derive(Serialize, Deserialize)]
struct Packet {
    session_id: String,
    peer_device_id: String,
    envelope: String,
}

fn denied() -> VitralError {
    VitralError::Integrity("continuum authorization failed".into())
}

fn random_id<const N: usize>() -> Result<String, VitralError> {
    let mut random = [0u8; N];
    getrandom::getrandom(&mut random)
        .map_err(|e| VitralError::Internal(format!("continuum CSPRNG: {e}")))?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

impl PairedDeviceGrant {
    fn check(&self, capability: ContinuumCapability) -> Result<(), VitralError> {
        if self.revoked
            || !self.capabilities.contains(&capability)
            || self.shared_secret_hex.len() != 64
            || !self
                .shared_secret_hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(denied());
        }
        Ok(())
    }

    fn seal(
        &self,
        session_id: &str,
        purpose: &str,
        value: impl Serialize,
    ) -> Result<Vec<u8>, VitralError> {
        let aad = serde_json::to_string(&(session_id, &self.device_id)).map_err(|_| denied())?;
        let plain = serde_json::to_vec(&value).map_err(|e| VitralError::Parse(e.to_string()))?;
        let envelope = encrypt_envelope_v2(&plain, Some(&self.shared_secret_hex), purpose, &aad)?;
        let bytes = serde_json::to_vec(&Packet {
            session_id: session_id.into(),
            peer_device_id: self.device_id.clone(),
            envelope: base64_encode(&envelope),
        })
        .map_err(|e| VitralError::Parse(e.to_string()))?;
        if bytes.len() > FRAME_LIMIT {
            return Err(VitralError::InvalidArgument(
                "continuum frame too large".into(),
            ));
        }
        Ok(bytes)
    }

    /// Use the grant issued by the target to this sending device.
    pub fn seal_message(
        &self,
        session_id: &str,
        seq: u64,
        payload: &ContinuumPayload,
    ) -> Result<Vec<u8>, VitralError> {
        let cap = self
            .capabilities
            .iter()
            .find(|&&cap| payload.allowed(cap))
            .ok_or_else(denied)?;
        self.check(*cap)?;
        self.seal(session_id, MESSAGE_PURPOSE, (seq, payload))
    }

    pub fn seal_draft(
        &self,
        session_id: &str,
        seq: u64,
        draft: &DraftHandoff,
    ) -> Result<Vec<u8>, VitralError> {
        self.check(ContinuumCapability::DraftHandoff)?;
        if draft.owner_device != self.device_id {
            return Err(denied());
        }
        self.seal(session_id, DRAFT_PURPOSE, (seq, draft))
    }
}

pub(crate) struct HandwritingInput {
    pub seq: u64,
    strokes: Vec<Vec<crate::hw::StrokePoint>>,
    pen_up: bool,
}

impl HandwritingInput {
    pub fn recognize(&self, paths: crate::models::ModelPaths) -> Result<String, VitralError> {
        use crate::hw::{HandwritingPayload, HandwritingSession, HwDecodeContext, HwMode};
        let mut hw = HandwritingSession::default();
        hw.set_model_paths(paths);
        hw.begin(HwMode::PhoneticLookup);
        for (i, points) in self.strokes.iter().enumerate() {
            hw.push_stroke(points, self.pen_up || i + 1 < self.strokes.len())?;
        }
        let result = hw.end_with_context(&HwDecodeContext {
            retention: &Default::default(), imported: &crate::imp::ImportedLexiconIndex::new(None),
            gram: None, tier3: None, offline_guard: None,
        })?;
        let HandwritingPayload::Mode1(result) = result else { unreachable!() };
        Ok(result.candidates.into_iter().next().map(|c| c.ch).unwrap_or_default())
    }
}

struct SessionRecord {
    session: ContinuumSession,
    revision: Option<u64>,
    opened: Instant,
    ticket_key: Option<String>,
    strokes: Vec<Vec<crate::hw::StrokePoint>>,
    pen_up: bool,
}

impl SessionRecord {
    fn finish(&mut self, state: ContinuumSessionState) {
        self.ticket_key = None;
        self.strokes.clear();
        self.session.state = state;
        self.session.pending_offer = None;
        self.session.latest_preview.clear();
    }

    fn expire(&mut self, now_ms: u64) {
        let s = &self.session;
        if s.state.live()
            && (now_ms >= s.expires_at_ms
                || self.opened.elapsed().as_millis()
                    >= u128::from(s.expires_at_ms - s.created_at_ms))
        {
            self.finish(ContinuumSessionState::Expired);
        }
    }
}

pub struct ContinuumManager {
    device_id: String,
    lan_guard: Option<crate::offline_guard::OfflineGuard>,
    challenge: Option<(String, u64, Instant)>,
    pub(crate) grants: HashMap<String, PairedDeviceGrant>,
    sessions: HashMap<String, SessionRecord>,
    drafts: HashMap<String, DraftHandoff>,
    draft_sessions: HashMap<String, String>,
    events: VecDeque<ContinuumEvent>,
}

impl ContinuumManager {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            lan_guard: None,
            challenge: None,
            grants: HashMap::new(),
            sessions: HashMap::new(),
            drafts: HashMap::new(),
            draft_sessions: HashMap::new(),
            events: VecDeque::new(),
        }
    }

    pub(crate) fn for_receiver(device_id: &str, guard: &crate::offline_guard::OfflineGuard) -> Self {
        let mut manager = Self::new(device_id);
        manager.lan_guard = Some(guard.clone());
        manager
    }

    fn check_policy(&mut self) -> Result<(), VitralError> {
        if self.lan_guard.as_ref().is_some_and(|guard| guard.is_pure_offline()) {
            self.cancel_on_focus_or_policy("offline");
            return Err(VitralError::PureOfflineViolation("continuum".into()));
        }
        Ok(())
    }

    /// Display only on the target. A newer challenge invalidates the previous one.
    pub fn create_pairing_challenge(&mut self, now_ms: u64) -> Result<String, VitralError> {
        self.check_policy()?;
        let code = random_id::<16>()?;
        self.challenge = Some((code.clone(), now_ms, Instant::now()));
        Ok(code)
    }

    /// Local approval only. The returned secret must travel over a trusted pairing channel.
    pub fn accept_pairing(
        &mut self,
        challenge: &str,
        device_id: &str,
        device_name: &str,
        capabilities: Vec<ContinuumCapability>,
        now_ms: u64,
    ) -> Result<PairedDeviceGrant, VitralError> {
        self.check_policy()?;
        let (expected, created, started) = self.challenge.as_ref().ok_or_else(denied)?;
        if challenge != expected
            || now_ms < *created
            || now_ms - created >= PAIR_TTL_MS
            || started.elapsed().as_millis() >= u128::from(PAIR_TTL_MS)
            || device_id.trim().is_empty()
            || device_id == self.device_id
            || capabilities.is_empty()
        {
            return Err(denied());
        }
        let grant = PairedDeviceGrant {
            device_id: device_id.into(),
            device_name: device_name.into(),
            shared_secret_hex: random_id::<32>()?,
            capabilities,
            paired_at_ms: now_ms,
            revoked: false,
        };
        self.challenge = None;
        self.revoke_device(device_id);
        self.grants.insert(device_id.into(), grant.clone());
        Ok(grant)
    }

    pub fn revoke_device(&mut self, device_id: &str) -> bool {
        let Some(grant) = self.grants.get_mut(device_id) else {
            return false;
        };
        grant.revoked = true;
        grant.shared_secret_hex.clear();
        for record in self.sessions.values_mut() {
            if record.session.peer_device_id == device_id && record.session.state.live() {
                record.finish(ContinuumSessionState::Cancelled);
            }
        }
        self.events
            .retain(|event| self.sessions[event.session_id()].session.peer_device_id != device_id);
        self.drafts
            .retain(|_, draft| draft.owner_device != device_id);
        true
    }

    pub fn session(&self, id: &str) -> Option<&ContinuumSession> {
        self.sessions.get(id).map(|r| &r.session)
    }

    pub fn open_session(
        &mut self,
        binding: EditorBinding,
        peer_device_id: &str,
        capability: ContinuumCapability,
        ttl_ms: u64,
        now_ms: u64,
        pure_offline: bool,
    ) -> Result<ContinuumSession, VitralError> {
        self.check_policy()?;
        if pure_offline || binding.is_sensitive {
            self.cancel_on_focus_or_policy("restricted editor or offline");
            if pure_offline {
                return Err(VitralError::PureOfflineViolation("continuum".into()));
            }
            return Err(denied());
        }
        self.grants
            .get(peer_device_id)
            .ok_or_else(denied)?
            .check(capability)?;
        if self.device_id.trim().is_empty() || binding.editor_id.trim().is_empty() || ttl_ms == 0 {
            return Err(VitralError::InvalidArgument(
                "invalid continuum target or TTL".into(),
            ));
        }
        let expires_at_ms = now_ms
            .checked_add(ttl_ms)
            .ok_or_else(|| VitralError::InvalidArgument("continuum TTL overflow".into()))?;
        self.prune(now_ms);
        self.sessions
            .retain(|_, record| record.session.state.live());
        let session = ContinuumSession {
            session_id: random_id::<16>()?,
            target_device_id: self.device_id.clone(),
            peer_device_id: peer_device_id.into(),
            capability,
            binding,
            state: ContinuumSessionState::Pending,
            last_seq: 0,
            latest_preview: String::new(),
            pending_offer: None,
            committed_ids: Vec::new(),
            created_at_ms: now_ms,
            expires_at_ms,
        };
        self.sessions.insert(
            session.session_id.clone(),
            SessionRecord {
                session: session.clone(),
                revision: None,
                opened: Instant::now(),
                ticket_key: None,
                strokes: vec![],
                pen_up: true,
            },
        );
        Ok(session)
    }

    pub(crate) fn session_grant(&self, id: &str, peer: &str) -> Result<PairedDeviceGrant, VitralError> {
        let record = self.sessions.get(id).ok_or_else(denied)?;
        if record.session.peer_device_id != peer { return Err(denied()); }
        let mut grant = self.grants.get(peer).ok_or_else(denied)?.clone();
        if let Some(key) = &record.ticket_key {
            grant.shared_secret_hex.clone_from(key);
        }
        Ok(grant)
    }

    pub(crate) fn ticket(&mut self, id: &str, base_url: &str, name: &str, now: u64)
        -> Result<serde_json::Value, VitralError>
    {
        self.check_policy()?;
        self.prune(now);
        let record = self.sessions.get_mut(id).ok_or_else(denied)?;
        let session = &record.session;
        if session.state != ContinuumSessionState::Pending { return Err(denied()); }
        let mut grant = self.grants.get(&session.peer_device_id).ok_or_else(denied)?.clone();
        grant.check(session.capability)?;
        // Reissuing before the first frame invalidates every previous delivery code.
        grant.shared_secret_hex = random_id::<32>()?;
        grant.capabilities = vec![session.capability];
        record.ticket_key = Some(grant.shared_secret_hex.clone());
        Ok(serde_json::json!({"base_url":base_url,"device_name":name,"grant":grant,"session":session,
            "session_id":id,"target_device_id":session.target_device_id,"binding":session.binding,
            "expires_at_ms":session.expires_at_ms}))
    }

    pub(crate) fn active_sessions(&mut self, now: u64) -> Vec<&ContinuumSession> {
        self.prune(now);
        self.sessions.values().map(|r| &r.session).filter(|s| s.state.live()).collect()
    }

    pub(crate) fn check_binding(&mut self, id: &str, editor: &str, epoch: u64, now: u64) -> Result<(), VitralError> {
        self.prune(now);
        let binding = &self.session(id).ok_or_else(denied)?.binding;
        if binding.editor_id != editor || binding.editor_epoch != epoch || binding.is_sensitive {
            return Err(denied());
        }
        Ok(())
    }

    pub(crate) fn cancel_session(&mut self, id: &str) -> bool {
        let Some(record) = self.sessions.get_mut(id).filter(|r| r.session.state.live()) else { return false };
        record.finish(ContinuumSessionState::Cancelled);
        self.events.retain(|event| event.session_id() != id);
        let bound_drafts: Vec<_> = self
            .draft_sessions
            .iter()
            .filter_map(|(draft_id, sid)| (sid == id).then_some(draft_id.clone()))
            .collect();
        for draft_id in bound_drafts {
            self.draft_sessions.remove(&draft_id);
            self.drafts.remove(&draft_id);
        }
        true
    }

    pub(crate) fn take_session_events(&mut self, id: &str) -> Vec<ContinuumEvent> {
        let mut selected = Vec::new();
        let mut others = VecDeque::new();
        for event in self.events.drain(..) {
            if event.session_id() == id { selected.push(event); } else { others.push_back(event); }
        }
        self.events = others;
        selected
    }

    fn prune(&mut self, now_ms: u64) {
        for record in self.sessions.values_mut() {
            record.expire(now_ms);
        }
        self.drafts.retain(|draft_id, draft| {
            now_ms < draft.expires_at_ms
                && self
                    .draft_sessions
                    .get(draft_id)
                    .is_none_or(|sid| self.sessions.get(sid).is_some_and(|r| r.session.state.live()))
        });
        self.draft_sessions
            .retain(|draft_id, _| self.drafts.contains_key(draft_id));
        self.events.retain(|event| {
            self.sessions[event.session_id()].session.state.live()
                && !matches!(event, ContinuumEvent::Draft { draft_id, .. } if !self.drafts.contains_key(draft_id))
        });
    }

    pub fn cancel_on_focus_or_policy(&mut self, _reason: &str) {
        self.challenge = None;
        self.events.clear();
        self.drafts
            .retain(|_, draft| draft.owner_device == self.device_id);
        self.draft_sessions
            .retain(|draft_id, _| self.drafts.contains_key(draft_id));
        for record in self.sessions.values_mut() {
            if record.session.state.live() {
                record.finish(ContinuumSessionState::Cancelled);
            }
        }
    }

    pub fn take_events(&mut self, now_ms: u64) -> Vec<ContinuumEvent> {
        if self.check_policy().is_err() {
            return Vec::new();
        }
        self.prune(now_ms);
        self.events.drain(..).collect()
    }

    fn authorize(
        &mut self,
        id: &str,
        peer: &str,
        seq: u64,
        now_ms: u64,
    ) -> Result<ContinuumCapability, VitralError> {
        self.check_policy()?;
        if self.events.len() >= EVENT_LIMIT - 1 {
            self.prune(now_ms);
        }
        let record = self.sessions.get_mut(id).ok_or_else(denied)?;
        record.expire(now_ms);
        let session = &record.session;
        if session.peer_device_id != peer
            || seq <= session.last_seq
            || now_ms < session.created_at_ms
            || !matches!(
                session.state,
                ContinuumSessionState::Pending | ContinuumSessionState::Active
            ) && !(session.capability == ContinuumCapability::HandwritingPad
                && session.state == ContinuumSessionState::OfferReady)
        {
            return Err(denied());
        }
        self.grants
            .get(peer)
            .ok_or_else(denied)?
            .check(session.capability)?;
        Ok(session.capability)
    }

    fn reserve_event(&self, preview: bool) -> Result<(), VitralError> {
        // Reserve a slot for a fresh preview. Lossless messages can retry the same sequence.
        if !preview && (self.events.len() >= EVENT_LIMIT ||
            (self.events.len() == EVENT_LIMIT - 1 && !self.events.iter().any(ContinuumEvent::preview))) {
            return Err(VitralError::Io("continuum inbox full".into()));
        }
        Ok(())
    }

    /// Trusted local entry point. A network receiver must use ingest_authenticated instead.
    /// Returns false for a stale preview. It consumes the sequence but never overwrites newer text.
    pub fn ingest_message(
        &mut self,
        session_id: &str,
        peer_device_id: &str,
        seq: u64,
        payload: ContinuumPayload,
        now_ms: u64,
    ) -> Result<bool, VitralError> {
        let cap = self.authorize(session_id, peer_device_id, seq, now_ms)?;
        if !payload.allowed(cap) {
            return Err(denied());
        }
        let record = self.sessions.get_mut(session_id).ok_or_else(denied)?;
        match &payload {
            ContinuumPayload::PreviewText { revision, .. }
                if record.revision.is_some_and(|r| *revision <= r) =>
            {
                record.session.last_seq = seq;
                return Ok(false);
            }
            ContinuumPayload::FinalOffer {
                commit_id,
                revision,
                ..
            } if commit_id.trim().is_empty() || record.revision.is_some_and(|r| *revision < r) => {
                return Err(denied())
            }
            _ => {}
        }
        if let ContinuumPayload::StrokeBatch { strokes, pen_up, .. } = &payload {
            if strokes.iter().any(|(x,y,_)| !x.is_finite() || !y.is_finite())
                || strokes.len() + record.strokes.iter().map(Vec::len).sum::<usize>() > 16384
                || (record.pen_up && (strokes.is_empty() || record.strokes.len() >= 128)) {
                return Err(denied());
            }
            if record.pen_up { record.strokes.push(Vec::new()); }
            record.strokes.last_mut().ok_or_else(denied)?.extend(strokes.iter().map(|&(x,y,timestamp_ms)|
                crate::hw::StrokePoint { x, y, timestamp_ms }));
            record.pen_up = *pen_up;
            record.session.last_seq = seq;
            record.session.pending_offer = None;
            record.session.state = ContinuumSessionState::Active;
            return Ok(true);
        }
        let preview = matches!(payload, ContinuumPayload::PreviewText { .. });
        self.reserve_event(preview)?;
        if preview || matches!(payload, ContinuumPayload::FinalOffer { .. }) {
            self.events.retain(|event| event.session_id() != session_id || !event.preview());
        }
        if self.events.len() == EVENT_LIMIT {
            let index = self.events.iter().position(ContinuumEvent::preview).expect("preview slot");
            self.events.remove(index);
        }
        let record = self.sessions.get_mut(session_id).ok_or_else(denied)?;
        let session = &mut record.session;
        session.state = ContinuumSessionState::Active;
        session.last_seq = seq;
        match &payload {
            ContinuumPayload::PreviewText { text, revision, .. } => {
                record.revision = Some(*revision);
                session.latest_preview.clone_from(text);
            }
            ContinuumPayload::FinalOffer {
                commit_id,
                text,
                revision,
            } => {
                record.revision = Some(*revision);
                session.pending_offer = Some((commit_id.clone(), text.clone()));
                session.state = ContinuumSessionState::OfferReady;
            }
            _ => {}
        }
        self.events.push_back(ContinuumEvent::Message {
            session_id: session_id.into(),
            seq,
            payload,
        });
        Ok(true)
    }

    pub(crate) fn handwriting_input(&self, id: &str) -> Option<HandwritingInput> {
        let record = self.sessions.get(id)?;
        let s = &record.session;
        (s.state == ContinuumSessionState::Active && !record.strokes.is_empty()
            && record.revision != Some(s.last_seq)).then(|| HandwritingInput {
                seq: s.last_seq, strokes: record.strokes.clone(), pen_up: record.pen_up,
            })
    }

    pub(crate) fn publish_handwriting(&mut self, id: &str, seq: u64, text: String)
        -> Result<Vec<ContinuumEvent>, VitralError>
    {
        let record = self.sessions.get_mut(id).ok_or_else(denied)?;
        let session = &mut record.session;
        if session.last_seq != seq || session.state != ContinuumSessionState::Active
            || record.revision == Some(seq) || text.is_empty() { return Ok(vec![]); }
        let message = |payload| ContinuumEvent::Message { session_id: id.into(), seq, payload };
        let mut events = vec![message(ContinuumPayload::PreviewText {
            text: text.clone(), revision: seq, stable_prefix: String::new(),
        })];
        if record.pen_up {
            let commit_id = random_id::<16>()?;
            session.pending_offer = Some((commit_id.clone(), text.clone()));
            session.state = ContinuumSessionState::OfferReady;
            events.push(message(ContinuumPayload::FinalOffer { commit_id, text: text.clone(), revision: seq }));
        }
        record.revision = Some(seq);
        session.latest_preview = text;
        Ok(events)
    }

    /// No network action maps to this method. TTL is also enforced by the monotonic local clock.
    pub fn accept_offer(
        &mut self,
        session_id: &str,
        commit_id: &str,
        current_editor_id: &str,
        current_epoch: u64,
    ) -> Result<String, VitralError> {
        self.check_policy()?;
        let record = self.sessions.get_mut(session_id).ok_or_else(denied)?;
        record.expire(0);
        let s = &mut record.session;
        if s.state != ContinuumSessionState::OfferReady
            || s.binding.editor_id != current_editor_id
            || s.binding.editor_epoch != current_epoch
            || s.committed_ids.iter().any(|id| id == commit_id)
            || s.pending_offer
                .as_ref()
                .is_none_or(|(id, _)| id != commit_id)
        {
            return Err(denied());
        }
        s.state = ContinuumSessionState::AwaitingCommit;
        self.events.retain(|event| event.session_id() != session_id);
        Ok(s.pending_offer.as_ref().expect("verified local offer").1.clone())
    }

    pub fn commit_ack(&mut self, id: &str, commit_id: &str, applied: bool) -> Result<bool, VitralError> {
        self.commit_ack_with_status(id, commit_id, applied, false)
    }

    pub(crate) fn commit_ack_with_status(
        &mut self,
        id: &str,
        commit_id: &str,
        applied: bool,
        unconfirmed: bool,
    ) -> Result<bool, VitralError> {
        self.check_policy()?;
        let record = self.sessions.get_mut(id).ok_or_else(denied)?;
        record.expire(0);
        let s = &mut record.session;
        if s.committed_ids.iter().any(|prior| prior == commit_id) { return Ok(false); }
        if s.state != ContinuumSessionState::AwaitingCommit
            || s.pending_offer.as_ref().is_none_or(|(pending, _)| pending != commit_id) {
            return Err(denied());
        }
        if applied && !unconfirmed {
            s.committed_ids.push(commit_id.into());
            record.finish(ContinuumSessionState::Committed);
            Ok(true)
        } else {
            s.state = ContinuumSessionState::OfferReady;
            Ok(false)
        }
    }

    pub fn ingest_authenticated(
        &mut self,
        frame: &[u8],
        draft: bool,
        now_ms: u64,
    ) -> Result<bool, VitralError> {
        if frame.len() > FRAME_LIMIT {
            return Err(denied());
        }
        let Packet {
            session_id,
            peer_device_id,
            envelope,
        } = serde_json::from_slice(frame).map_err(|_| denied())?;
        let grant = self.grants.get(&peer_device_id).ok_or_else(denied)?;
        let session = self.session(&session_id).ok_or_else(denied)?;
        if session.peer_device_id != peer_device_id
            || !session.state.live()
            || (session.capability == ContinuumCapability::DraftHandoff) != draft
        {
            return Err(denied());
        }
        let expires_at_ms = session.expires_at_ms;
        grant.check(session.capability)?;
        let data = base64_decode(&envelope)?;
        // A v1 blob carries no AAD. Do not allow protocol downgrade on either endpoint.
        if !data.starts_with(V2_MAGIC) {
            return Err(denied());
        }
        let purpose = if draft {
            DRAFT_PURPOSE
        } else {
            MESSAGE_PURPOSE
        };
        let aad = serde_json::to_string(&(&session_id, &peer_device_id)).map_err(|_| denied())?;
        let key = self.sessions[&session_id].ticket_key.as_deref().unwrap_or(&grant.shared_secret_hex);
        let plain = decrypt_envelope_auto(&data, Some(key), purpose, &aad)?;
        if !draft {
            let (seq, payload) = serde_json::from_slice(&plain).map_err(|_| denied())?;
            return self.ingest_message(&session_id, &peer_device_id, seq, payload, now_ms);
        }
        let (seq, mut handoff): (u64, DraftHandoff) =
            serde_json::from_slice(&plain).map_err(|_| denied())?;
        self.authorize(&session_id, &peer_device_id, seq, now_ms)?;
        if handoff.owner_device != peer_device_id {
            return Err(denied());
        }
        handoff.expires_at_ms = handoff.expires_at_ms.min(expires_at_ms);
        let draft_id = handoff.draft_id.clone();
        let revision = handoff.revision;
        self.reserve_event(false)?;
        self.stage_draft_handoff(handoff, now_ms)?;
        self.draft_sessions.insert(draft_id.clone(), session_id.clone());
        let record = self.sessions.get_mut(&session_id).ok_or_else(denied)?;
        record.session.last_seq = seq;
        record.session.state = ContinuumSessionState::Active;
        self.events.push_back(ContinuumEvent::Draft {
            session_id,
            seq,
            draft_id,
            revision,
        });
        Ok(true)
    }

    pub fn draft(&self, draft_id: &str) -> Option<&DraftHandoff> {
        self.drafts.get(draft_id)
    }

    pub fn stage_draft_handoff(
        &mut self,
        draft: DraftHandoff,
        now_ms: u64,
    ) -> Result<(), VitralError> {
        self.check_policy()?;
        if draft.owner_device != self.device_id {
            self.grants
                .get(&draft.owner_device)
                .ok_or_else(denied)?
                .check(ContinuumCapability::DraftHandoff)?;
        }
        let len = draft.text.chars().count();
        if draft.draft_id.trim().is_empty()
            || draft.expires_at_ms <= now_ms
            || draft.updated_at_ms >= draft.expires_at_ms
            || draft.base_revision > draft.revision
            || draft
                .locked_spans
                .iter()
                .any(|&(start, end)| start >= end || end > len)
        {
            return Err(VitralError::InvalidArgument(
                "invalid or expired draft".into(),
            ));
        }
        self.drafts
            .retain(|_, current| current.expires_at_ms > now_ms);
        if let Some(current) = self.drafts.get_mut(&draft.draft_id) {
            Self::merge_draft_conflict(current, draft)?;
        } else {
            if self.drafts.len() >= EVENT_LIMIT {
                return Err(VitralError::Io("draft inbox full".into()));
            }
            self.drafts.insert(draft.draft_id.clone(), draft);
        }
        Ok(())
    }

    /// Compare-and-swap ownership. Only the target can take a staged peer revision once.
    pub fn take_draft_handoff(
        &mut self,
        draft_id: &str,
        expected_revision: u64,
        now_ms: u64,
    ) -> Result<DraftHandoff, VitralError> {
        self.take_draft_handoff_for_session(draft_id, expected_revision, None, now_ms)
    }

    pub(crate) fn take_draft_handoff_for_session(
        &mut self,
        draft_id: &str,
        expected_revision: u64,
        session_id: Option<&str>,
        now_ms: u64,
    ) -> Result<DraftHandoff, VitralError> {
        self.check_policy()?;
        self.prune(now_ms);
        if let Some(bound_sid) = self.draft_sessions.get(draft_id) {
            if session_id.is_some_and(|sid| sid != bound_sid)
                || !self.sessions.get(bound_sid).is_some_and(|r| r.session.state.live())
            {
                return Err(denied());
            }
        }
        let draft = self.drafts.get_mut(draft_id).ok_or_else(denied)?;
        if draft.expires_at_ms <= now_ms
            || draft.revision != expected_revision
            || draft.owner_device == self.device_id
        {
            return Err(denied());
        }
        let next = draft.revision.checked_add(1).ok_or_else(denied)?;
        draft.owner_device.clone_from(&self.device_id);
        draft.base_revision = draft.revision;
        draft.revision = next;
        draft.updated_at_ms = now_ms;
        self.draft_sessions.remove(draft_id);
        self.events.retain(
            |event| !matches!(event, ContinuumEvent::Draft { draft_id: id, .. } if id == draft_id),
        );
        Ok(draft.clone())
    }

    /// A different writer or a divergent base always becomes a conflict, even at a higher revision.
    pub fn merge_draft_conflict(
        current: &mut DraftHandoff,
        mut incoming: DraftHandoff,
    ) -> Result<(), VitralError> {
        if current.draft_id != incoming.draft_id {
            return Err(denied());
        }
        let mut cursor = Some(&*current);
        let mut depth = 0;
        while let Some(existing) = cursor {
            if existing == &incoming {
                return Ok(());
            }
            depth += 1;
            cursor = existing.conflict_copy.as_deref();
        }
        let advances = incoming.owner_device == current.owner_device
            && incoming.base_revision == current.revision
            && incoming.revision > current.revision
            && current.locked_spans.iter().all(|&(start, end)| {
                start < end && incoming.locked_spans.contains(&(start, end))
                    && current.text.chars().skip(start).take(end-start)
                        .eq(incoming.text.chars().skip(start).take(end-start))
            });
        if incoming.conflict_copy == current.conflict_copy {
            incoming.conflict_copy = None;
        }
        let mut tail = &mut incoming;
        while tail.conflict_copy.is_some() {
            depth += 1;
            tail = tail.conflict_copy.as_deref_mut().expect("checked conflict");
        }
        if depth >= 16 {
            return Err(VitralError::InvalidArgument(
                "resolve draft conflicts before merging more".into(),
            ));
        }
        tail.conflict_copy = current.conflict_copy.take();
        if advances {
            *current = incoming;
        } else {
            current.conflict_copy = Some(Box::new(incoming));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ContinuumCapability::{ClueAssist, VoiceMic};
    use ContinuumSessionState::*;

    fn binding() -> EditorBinding {
        EditorBinding {
            editor_id: "doc".into(),
            editor_epoch: 9,
            app_id: "editor".into(),
            is_sensitive: false,
        }
    }

    fn pair(m: &mut ContinuumManager, peer: &str) -> PairedDeviceGrant {
        let challenge = m.create_pairing_challenge(100).unwrap();
        let grant = m
            .accept_pairing(
                &challenge,
                peer,
                "Phone",
                vec![VoiceMic, ContinuumCapability::DraftHandoff],
                101,
            )
            .unwrap();
        assert!(m
            .accept_pairing(&challenge, peer, "Phone", vec![VoiceMic], 102)
            .is_err());
        grant
    }

    fn open(m: &mut ContinuumManager) -> String {
        m.open_session(binding(), "phone", VoiceMic, 60_000, 110, false)
            .unwrap()
            .session_id
    }

    fn preview(revision: u64) -> ContinuumPayload {
        ContinuumPayload::PreviewText {
            text: format!("版本{revision}"),
            revision,
            stable_prefix: "版本".into(),
        }
    }

    fn offer(revision: u64) -> ContinuumPayload {
        ContinuumPayload::FinalOffer {
            text: "最终文本".into(),
            revision,
            commit_id: "commit".into(),
        }
    }

    #[test]
    fn pairing_is_single_use_per_device_and_respects_capabilities_and_policy() {
        let mut m = ContinuumManager::new("pc");
        let challenge = m.create_pairing_challenge(0).unwrap();
        assert!(m
            .accept_pairing(&challenge, "phone", "Phone", vec![VoiceMic], PAIR_TTL_MS)
            .is_err());
        assert!(m
            .open_session(binding(), "phone", VoiceMic, 1000, 110, false)
            .is_err());
        let a = pair(&mut m, "phone");
        let b = pair(&mut m, "tablet");
        assert_eq!(a.shared_secret_hex.len(), 64);
        assert_ne!(a.shared_secret_hex, b.shared_secret_hex);
        assert!(!format!("{a:?}").contains(&a.shared_secret_hex));
        assert!(m
            .open_session(binding(), "phone", ClueAssist, 1, 110, false)
            .is_err());
        assert!(matches!(
            m.open_session(binding(), "phone", VoiceMic, 1, 110, true),
            Err(VitralError::PureOfflineViolation(_))
        ));
        let id = open(&mut m);
        assert!(m
            .open_session(
                EditorBinding {
                    is_sensitive: true,
                    ..binding()
                },
                "phone",
                VoiceMic,
                1,
                110,
                false
            )
            .is_err());
        assert_eq!(m.session(&id).unwrap().state, Cancelled);
        let id = open(&mut m);
        m.ingest_message(&id, "phone", 1, offer(1), 111).unwrap();
        assert!(m.revoke_device("phone"));
        assert!(m.accept_offer(&id, "commit", "doc", 9).is_err());
        assert!(m.take_events(120).is_empty());
        assert!(m
            .open_session(binding(), "phone", VoiceMic, 1000, 120, false)
            .is_err());
        assert!(m
            .open_session(binding(), "tablet", VoiceMic, 1000, 120, false)
            .is_ok());
        assert_ne!(pair(&mut m, "phone").shared_secret_hex, a.shared_secret_hex);
    }

    #[test]
    fn polling_and_cancelling_keep_other_events_and_pair_challenge() {
        let mut manager = ContinuumManager::new("pc");
        pair(&mut manager, "phone");
        let a = open(&mut manager);
        let b = open(&mut manager);
        let challenge = manager.create_pairing_challenge(111).unwrap();
        manager.ingest_message(&a, "phone", 1, preview(1), 112).unwrap();
        manager.ingest_message(&b, "phone", 1, offer(1), 113).unwrap();
        assert!(manager.check_binding(&a, "doc", 10, 114).is_err());
        let events = manager.take_session_events(&a);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id(), a);
        assert!(manager.cancel_session(&a));
        let events = manager.take_session_events(&b);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id(), b);
        assert_eq!(manager.accept_offer(&b, "commit", "doc", 9).unwrap(), "最终文本");
        manager.accept_pairing(&challenge, "tablet", "Tablet", vec![VoiceMic], 115).unwrap();
    }

    #[test]
    fn sequence_revision_and_local_confirmation_are_independent() {
        let mut m = ContinuumManager::new("pc");
        pair(&mut m, "phone");
        let id = open(&mut m);
        assert!(m.ingest_message(&id, "other", 1, preview(1), 111).is_err());
        assert!(m
            .ingest_message(
                &id,
                "phone",
                1,
                ContinuumPayload::ClueHint {
                    clue_text: "x".into(),
                    radical: None
                },
                111
            )
            .is_err());
        assert!(m.ingest_message(&id, "phone", 1, preview(2), 111).unwrap());
        assert!(m.ingest_message(&id, "phone", 1, preview(3), 112).is_err());
        assert!(!m.ingest_message(&id, "phone", 2, preview(1), 113).unwrap());
        assert!(m.ingest_message(&id, "phone", 2, preview(3), 113).is_err());
        m.ingest_message(&id, "phone", 3, preview(4), 114).unwrap();
        assert_eq!(m.session(&id).unwrap().latest_preview, "版本4");
        assert_eq!(m.take_events(115).len(), 1);
        assert!(m.ingest_message(&id, "phone", 4, offer(3), 116).is_err());
        m.ingest_message(&id, "phone", 4, offer(4), 116).unwrap();
        assert_eq!(m.session(&id).unwrap().state, OfferReady);
        assert!(m.session(&id).unwrap().committed_ids.is_empty());
        assert!(m.ingest_message(&id, "phone", 5, offer(5), 117).is_err());
        assert!(m.accept_offer(&id, "wrong", "doc", 9).is_err());
        assert!(m.accept_offer(&id, "commit", "new", 9).is_err());
        assert!(m.accept_offer(&id, "commit", "doc", 10).is_err());
        assert_eq!(m.accept_offer(&id, "commit", "doc", 9).unwrap(), "最终文本");
        assert_eq!(m.session(&id).unwrap().state, AwaitingCommit);
        assert!(!m.commit_ack(&id, "commit", false).unwrap());
        assert_eq!(m.accept_offer(&id, "commit", "doc", 9).unwrap(), "最终文本");
        assert!(m.commit_ack(&id, "commit", true).unwrap());
        assert!(!m.commit_ack(&id, "commit", true).unwrap());
        assert_eq!(m.session(&id).unwrap().state, Committed);
        assert!(m.accept_offer(&id, "commit", "doc", 9).is_err());
        assert!(m.take_events(118).is_empty());
    }

    #[test]
    fn focus_change_and_expiry_discard_queued_events_and_offers() {
        let mut m = ContinuumManager::new("pc");
        pair(&mut m, "phone");
        let a = open(&mut m);
        let b = open(&mut m);
        m.ingest_message(&a, "phone", 1, preview(1), 111).unwrap();
        m.ingest_message(&b, "phone", 1, offer(2), 111).unwrap();
        m.cancel_on_focus_or_policy("Esc");
        assert!(m.take_events(112).is_empty());
        assert!(m.session(&a).unwrap().latest_preview.is_empty());
        assert!(m.session(&b).unwrap().pending_offer.is_none());
        assert!(m.ingest_message(&a, "phone", 2, preview(2), 112).is_err());
        assert!(m.accept_offer(&b, "commit", "doc", 9).is_err());
        let a = open(&mut m);
        let b = open(&mut m);
        m.ingest_message(&b, "phone", 1, offer(2), 111).unwrap();
        assert!(m
            .ingest_message(&a, "phone", 1, preview(1), 60_110)
            .is_err());
        assert_eq!(m.session(&a).unwrap().state, Expired);
        assert!(m.take_events(60_110).is_empty());
        assert!(m.accept_offer(&b, "commit", "doc", 9).is_err());
    }

    #[test]
    fn authenticated_frames_reject_cross_session_replay_and_downgrade() {
        let mut m = ContinuumManager::new("pc");
        let g = pair(&mut m, "phone");
        let id = open(&mut m);
        let other = open(&mut m);
        let bytes = g.seal_message(&id, 1, &preview(1)).unwrap();
        let mut packet: Packet = serde_json::from_slice(&bytes).unwrap();
        packet.session_id = other;
        assert!(m
            .ingest_authenticated(&serde_json::to_vec(&packet).unwrap(), false, 111)
            .is_err());
        packet.session_id.clone_from(&id);
        packet.peer_device_id = "tablet".into();
        assert!(m
            .ingest_authenticated(&serde_json::to_vec(&packet).unwrap(), false, 111)
            .is_err());
        packet.peer_device_id.clone_from(&g.device_id);
        packet.envelope = base64_encode(
            &crate::sync::encrypt_envelope(
                &serde_json::to_vec(&(1, preview(1))).unwrap(),
                Some(&g.shared_secret_hex),
            )
            .unwrap(),
        );
        assert!(m
            .ingest_authenticated(&serde_json::to_vec(&packet).unwrap(), false, 111)
            .is_err());
        assert!(m.ingest_authenticated(&bytes, true, 111).is_err());
        assert!(m.ingest_authenticated(&bytes, false, 111).unwrap());
        assert!(m.ingest_authenticated(&bytes, false, 111).is_err());
    }

    #[test]
    fn saturated_inbox_coalesces_previews_and_allows_retry_without_losing_audio() {
        let mut m = ContinuumManager::new("pc");
        pair(&mut m, "phone");
        let id = open(&mut m);
        let audio = ContinuumPayload::AudioChunk {
            sample_rate: 16000,
            pcm_b64: "AAA=".into(),
            rms_level: 0.1,
        };
        for i in 1..EVENT_LIMIT as u64 {
            m.ingest_message(&id, "phone", i, audio.clone(), 111)
                .unwrap();
        }
        m.ingest_message(&id, "phone", 64, preview(1), 112).unwrap();
        m.ingest_message(&id, "phone", 65, preview(2), 112).unwrap();
        assert_eq!(m.events.len(), EVENT_LIMIT);
        assert!(matches!(
            m.events.back(),
            Some(ContinuumEvent::Message { seq: 65, .. })
        ));
        assert!(matches!(
            m.ingest_message(&id, "phone", 66, audio.clone(), 112),
            Err(VitralError::Io(_))
        ));
        let events = m.take_events(113);
        assert_eq!(events.len(), EVENT_LIMIT);
        assert!(matches!(events.last(),Some(ContinuumEvent::Message{seq:65,..})));
        assert!(m.ingest_message(&id, "phone", 66, audio, 114).unwrap());
    }

    #[test]
    fn handoff_is_single_writer_and_retains_concurrent_branches() {
        let mut m = ContinuumManager::new("pc");
        let g = pair(&mut m, "phone");
        let id = m
            .open_session(
                binding(),
                "phone",
                ContinuumCapability::DraftHandoff,
                60_000,
                110,
                false,
            )
            .unwrap()
            .session_id;
        let draft = DraftHandoff {
            draft_id: "draft".into(),
            revision: 3,
            base_revision: 2,
            owner_device: "phone".into(),
            text: "草稿".into(),
            locked_spans: vec![(0, 1)],
            language: "zh".into(),
            updated_at_ms: 111,
            expires_at_ms: 5000,
            conflict_copy: None,
        };
        let frame = g.seal_draft(&id, 1, &draft).unwrap();
        m.ingest_authenticated(&frame, true, 112).unwrap();
        assert!(m.ingest_authenticated(&frame, true, 112).is_err());
        assert!(m.take_draft_handoff("draft", 2, 113).is_err());
        let mut local = m.take_draft_handoff("draft", 3, 113).unwrap();
        assert_eq!((&*local.owner_device, local.revision), ("pc", 4));
        assert!(m.take_draft_handoff("draft", 4, 113).is_err());
        let mut concurrent = draft.clone();
        concurrent.revision = 5;
        concurrent.base_revision = 4;
        concurrent.text = "草稿分支".into();
        m.stage_draft_handoff(concurrent.clone(), 114).unwrap();
        local.base_revision = 4;
        local.revision = 5;
        local.text = "草稿本地".into();
        m.stage_draft_handoff(local, 115).unwrap();
        let saved = m.draft("draft").unwrap();
        assert_eq!(saved.text, "草稿本地");
        assert_eq!(saved.conflict_copy.as_deref(), Some(&concurrent));
        assert!(m.stage_draft_handoff(draft, 5000).is_err());
        m.take_events(5000);
        assert!(m.draft("draft").is_none());
    }
}
