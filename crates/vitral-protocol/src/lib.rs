//! Shared wire types for Vitral input hosts.
use serde::{Deserialize, Serialize};

/// Current host wire protocol. Versioned JSON commands also accept legacy
/// schema_version 1 (the default when omitted) and echo the negotiated version.
pub const PROTOCOL_VERSION: u32 = 2;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    #[default]
    General,
    Phone,
    Email,
    Url,
    Number,
    Password,
    Search,
    Code,
    Address,
}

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    #[default]
    Typing,
    IdiomSuggestion,
    English,
    RadicalLookup,
    ClipboardShortcut,
    FunctionAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UtilityItemKind {
    QuickPaste,
    Prediction,
    FunctionAction,
    Undo,
    Status,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtilityItem {
    pub id: String,
    pub kind: UtilityItemKind,
    pub label: String,
    pub text: String,
    pub dismissible: bool,
    pub action: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PredictionTriggerMode {
    #[default]
    ManualOnly,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Uploading,
    Delivered,
    Received,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_gates_are_independent_of_extensions() {
        let online = PrivacyPolicy { allow_remote_ai: true, ..Default::default() };
        assert!(online.can_call_remote_ai());
        for policy in [
            PrivacyPolicy { is_password: true, ..online },
            PrivacyPolicy { is_private_app: true, ..online },
            PrivacyPolicy { no_personalized_learning: true, ..online },
        ] {
            assert!(!policy.can_read_context());
            assert!(!policy.can_read_selection());
            assert!(!policy.can_learn());
            assert!(!policy.can_persist());
            assert!(!policy.can_use_personal_memory());
            assert!(!policy.can_call_remote_ai());
            assert!(!policy.can_use_continuum());
        }
        let offline = PrivacyPolicy { pure_offline: true, ..online };
        assert!(!offline.can_call_remote_ai());
        assert!(!offline.can_use_continuum());
    }

    #[test]
    fn wire_names_are_stable() {
        use serde_json::json;
        assert_eq!(json!(FieldKind::Password), "password");
        assert_eq!(json!(CandidateKind::default()), "typing");
        assert_eq!(json!(PredictionTriggerMode::default()), "manual_only");
        assert_eq!(json!(UtilityItemKind::QuickPaste), "quick_paste");
        assert_eq!(json!(TransferStatus::Delivered), "delivered");
    }
}
