use super::{CaptureDecision, CaptureInput};
use serde_json::{Value, json};
pub(crate) fn capture_response_json(
    input: &CaptureInput,
    decision: &CaptureDecision,
) -> (Value, bool) {
    let body = capture_body(input, decision);
    let success = !matches!(decision, CaptureDecision::Conflict { .. });
    (body, success)
}

fn capture_body(input: &CaptureInput, decision: &CaptureDecision) -> Value {
    match decision {
        CaptureDecision::New {
            receipt_id,
            source_state,
        } => json!({
            "receipt": receipt_id,
            "source": input.source,
            "id": input.id,
            "event_id": input.id,
            "position": input.position,
            "text": input.text,
            "status": "captured",
            "duplicate": false,
            "acknowledged": true,
            "acknowledged_position": source_state.contiguous_position,
            "contiguous_position": source_state.contiguous_position,
            "last_position": source_state.last_position,
            "gaps": source_state.gap_ranges(),
        }),
        CaptureDecision::Duplicate {
            receipt_id,
            text,
            source_state,
        } => json!({
            "receipt": receipt_id,
            "source": input.source,
            "id": input.id,
            "event_id": input.id,
            "position": input.position,
            "text": text,
            "status": "duplicate",
            "duplicate": true,
            "acknowledged": true,
            "acknowledged_position": source_state.contiguous_position,
            "contiguous_position": source_state.contiguous_position,
            "last_position": source_state.last_position,
            "gaps": source_state.gap_ranges(),
        }),
        CaptureDecision::Conflict {
            existing_receipt,
            existing_text,
            reason,
            source_state,
        } => json!({
            "error": "identity_conflict",
            "status": "conflict",
            "message": reason,
            "receipt": existing_receipt,
            "source": input.source,
            "id": input.id,
            "event_id": input.id,
            "position": input.position,
            "text": input.text,
            "original_text": existing_text,
            "duplicate": false,
            "conflict": {
                "kind": "identity",
                "source": input.source,
                "event_id": input.id,
                "position": input.position,
                "text": input.text,
                "existing_receipt": existing_receipt,
                "receipt": existing_receipt,
                "original_text": existing_text,
                "reason": reason,
            },
            "acknowledged_position": source_state.contiguous_position,
            "contiguous_position": source_state.contiguous_position,
            "last_position": source_state.last_position,
            "gaps": source_state.gap_ranges(),
        }),
    }
}
