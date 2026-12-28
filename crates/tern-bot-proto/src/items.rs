use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkItemStatus {
    #[default]
    Planned,
    InProgress,
    #[serde(alias = "needs_you")]
    Waiting,
    Done,
    Canceled,
}

impl WorkItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::InProgress => "in_progress",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Canceled => "canceled",
        }
    }

    pub fn from_str_lossy(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "planned" => Some(Self::Planned),
            "in_progress" | "inprogress" | "working" => Some(Self::InProgress),
            "waiting" | "needs_you" | "needsyou" => Some(Self::Waiting),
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
            Self::Done => "Hoàn thành",
            Self::Canceled => "Đã hủy",
        }
    }

    pub fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::Canceled)
    }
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
    pub links: Vec<WorkItemLink>,
    #[serde(default)]
    pub pending_wakes_count: u32,
}
