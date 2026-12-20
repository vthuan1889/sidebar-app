use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemStatus {
    #[default]
    Planned,
    InProgress,
    Waiting,
    NeedsYou,
    Done,
    Canceled,
}

impl WorkItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::InProgress => "in_progress",
            Self::Waiting => "waiting",
            Self::NeedsYou => "needs_you",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "planned" => Some(Self::Planned),
            "in_progress" | "inprogress" | "working" => Some(Self::InProgress),
            "waiting" => Some(Self::Waiting),
            "needs_you" | "needsyou" => Some(Self::NeedsYou),
            "done" => Some(Self::Done),
            "canceled" | "cancelled" => Some(Self::Canceled),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Planned => "Kế hoạch",
            Self::InProgress => "Đang làm",
            Self::Waiting => "Đang chờ",
            Self::NeedsYou => "Cần bạn duyệt",
            Self::Done => "Hoàn thành",
            Self::Canceled => "Đã hủy",
        }
    }

    pub fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::Canceled)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedsYouAsk {
    pub comment_id: String,
    #[serde(default)]
    pub context: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<usize>,
    #[serde(default)]
    pub multi: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemLink {
    pub kind: String,
    pub ref_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemComment {
    pub id: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<NeedsYouAsk>,
    #[serde(default)]
    pub answered_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkItemSummary {
    pub id: i64,
    pub uid: String,
    pub bot_ref: String,
    pub bot_name: String,
    pub host_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_chat_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub done_means: Option<String>,
    #[serde(default)]
    pub status: WorkItemStatus,
    #[serde(default)]
    pub wait_note: Option<String>,
    pub version: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub pending_ask: Option<NeedsYouAsk>,
    #[serde(default)]
    pub links: Vec<WorkItemLink>,
}

/// Live AI agent harness pane (chat or worker) currently blocked waiting for user input/approval.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveHarnessNeedsYou {
    pub id: String,
    pub host_name: String,
    pub bot_ref: String,
    pub bot_name: String,
    pub source_kind: String,
    pub title: String,
    pub source_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    pub pane_id: u64,
    pub agent: String,
    #[serde(default)]
    pub waiting_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
}
