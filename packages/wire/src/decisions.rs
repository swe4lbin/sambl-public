//! Decision capture (docs/coordinator-like-orchestrator.md part 2, ADR-008
//! amendment of 2026-11-21): a rule, priority, promise or decision of the
//! user, recorded where it was made (a brief answer, `sambl decision
//! record`) and sent to the workspace's Coordinator. Journaled as
//! `DecisionRecorded`, read by kind (no table).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::RunId;

/// The message type a recorded decision reaches the Coordinator as.
pub const USER_DECISION_MESSAGE: &str = "user_decision";

/// A record with the same key within this many days is "already recorded".
pub const DECISION_DEDUPE_DAYS: u64 = 30;

/// Longest `text` and `quote` of a recorded decision, in characters.
pub const DECISION_TEXT_MAX: usize = 2000;

/// What a recorded decision is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DecisionKind {
    Rule,
    Priority,
    Promise,
    #[default]
    Decision,
}

impl DecisionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Priority => "priority",
            Self::Promise => "promise",
            Self::Decision => "decision",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "rule" => Some(Self::Rule),
            "priority" => Some(Self::Priority),
            "promise" => Some(Self::Promise),
            "decision" => Some(Self::Decision),
            _ => None,
        }
    }
}

/// Where a recorded decision came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DecisionOrigin {
    /// The daemon, on the user's (or a paired device's) brief answer.
    BriefAnswer,
    /// An agent, by `sambl decision record`.
    #[default]
    Agent,
    /// The user, by `sambl decision record`.
    User,
}

/// One recorded decision (`DecisionRecorded`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RecordedDecision {
    /// `dec-<seq>`.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    /// The plan or session it was made in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<RunId>,
    #[serde(default)]
    pub kind: DecisionKind,
    /// One line in the recorder's words.
    #[serde(default)]
    pub text: String,
    /// The user's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// The `brief-…` or `message-…` it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub origin: DecisionOrigin,
    /// The agent ID, "user", a paired device's ID or "daemon".
    #[serde(default)]
    pub by: String,
    /// The brief-answer record (`dec-…`) of the same source this one adds to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adds_to: Option<String>,
    /// The `user_decision` message it went to the Coordinator as; `None`
    /// when only journaled (the Coordinator's own brief or record).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Epoch ms.
    #[serde(default)]
    pub at: String,
}

/// Lowercase words of `text` without punctuation: the key of the "same
/// text" dedupe.
pub fn normalized_decision_text(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_text_ignores_case_spacing_and_punctuation() {
        assert_eq!(
            normalized_decision_text("  Never deploy on Fridays! "),
            normalized_decision_text("never deploy  on fridays.")
        );
        assert_ne!(
            normalized_decision_text("deploy on Fridays"),
            normalized_decision_text("never deploy on Fridays")
        );
    }

    #[test]
    fn an_old_record_reads_with_defaults() {
        let record: RecordedDecision = serde_json::from_str(r#"{"id":"dec-1"}"#).unwrap();
        assert_eq!(record.kind, DecisionKind::Decision);
        assert_eq!(record.origin, DecisionOrigin::Agent);
        assert!(record.source.is_none() && record.message_id.is_none());
    }

    #[test]
    fn kinds_parse_and_print() {
        for kind in ["rule", "priority", "promise", "decision"] {
            assert_eq!(DecisionKind::parse(kind).unwrap().as_str(), kind);
        }
        assert_eq!(DecisionKind::parse(" Rule "), Some(DecisionKind::Rule));
        assert!(DecisionKind::parse("fact").is_none());
    }
}
