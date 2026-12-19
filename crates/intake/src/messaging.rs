mod capture;
pub(crate) mod checkpoints;
mod history;
mod response;
pub(crate) use capture::{CaptureDecision, capture_event};
pub(crate) use history::{
    OwnerMessagePreview, get_receipt, identity_conflicts, list_receipts, list_source_states,
    recent_owner_messages, source_receipt_ids,
};
pub(crate) use response::capture_response_json;
use serde::Deserialize;
use serde_json::Value;
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaptureInput {
    pub(crate) source: String,
    pub(crate) id: String,
    pub(crate) position: i64,
    pub(crate) text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ReceiptRow {
    pub(crate) id: i64,
    pub(crate) source: String,
    pub(crate) event_id: String,
    pub(crate) position: i64,
    pub(crate) text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct SourceState {
    pub(crate) name: String,
    pub(crate) last_position: i64,
    pub(crate) contiguous_position: i64,
    pub(crate) gaps: Vec<coord_domain::Gap>,
}

impl SourceState {
    pub(crate) fn gap_ranges(&self) -> Vec<Value> {
        self.gaps
            .iter()
            .map(|gap| serde_json::json!({"first":gap.first,"last":gap.last}))
            .collect()
    }
}
