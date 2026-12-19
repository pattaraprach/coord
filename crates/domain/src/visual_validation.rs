//! Shared visual payload validation primitives for Coord owner question explainers
//! (`coord.question_explainer.v1`) and study briefs (`coord.study_visual.v1`).

use serde_json::{Map, Value};

use crate::constants::{
    EXPLAINER_BLOCK_TYPES, EXPLAINER_MAX_BLOCKS, EXPLAINER_MAX_BYTES, EXPLAINER_MAX_DEPTH,
    EXPLAINER_MAX_NODES, EXPLAINER_MIN_BLOCKS, EXPLAINER_SCHEMA_VERSION,
};

/// Maximum byte length of a safe Coord catalog `fileId` inside visual blocks.
pub(crate) const MAX_CATALOG_FILE_ID_CHARS: usize = 64;

/// Maximum length of an explicit choice key (`[a-z0-9][a-z0-9_-]{0,31}`).
pub const MAX_CHOICE_KEY_CHARS: usize = 32;

/// Canonical choice key reserved for an owner-written manual reply.
const MANUAL_CHOICE_KEY: &str = "manual";

/// Measured JSON container nesting depths for a visual payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NestingDepth {
    /// Maximum nested JSON object depth along any root-to-leaf path.
    pub(crate) objects: usize,
    /// Maximum nested JSON array depth along any root-to-leaf path.
    pub(crate) arrays: usize,
    /// Maximum combined JSON container (object + array) depth along any root-to-leaf path.
    pub(crate) containers: usize,
}

/// Return whether `id` is a safe Coord catalog `fileId` (rejecting traversal, paths, and URL schemes).
pub(crate) fn is_valid_catalog_file_id(id: &str) -> bool {
    if id.is_empty()
        || id.len() > MAX_CATALOG_FILE_ID_CHARS
        || id.contains("..")
        || id.contains('/')
        || id.contains('\\')
    {
        return false;
    }
    let lower = id.to_ascii_lowercase();
    if lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("file:")
    {
        return false;
    }
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Return whether `raw` is a valid explicit owner-question choice key (`[a-z0-9][a-z0-9_-]{0,31}`).
pub fn is_explicit_choice_key(raw: &str) -> bool {
    let mut bytes = raw.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && raw.len() <= MAX_CHOICE_KEY_CHARS
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Measure object, array, and combined container nesting depth of a JSON value.
pub(crate) fn measure_nesting_depth(value: &Value) -> NestingDepth {
    match value {
        Value::Object(map) => {
            let (mut max_obj, mut max_arr, mut max_cont) = (0_usize, 0_usize, 0_usize);
            for child in map.values() {
                let d = measure_nesting_depth(child);
                max_obj = max_obj.max(d.objects);
                max_arr = max_arr.max(d.arrays);
                max_cont = max_cont.max(d.containers);
            }
            NestingDepth {
                objects: 1 + max_obj,
                arrays: max_arr,
                containers: 1 + max_cont,
            }
        }
        Value::Array(items) => {
            let (mut max_obj, mut max_arr, mut max_cont) = (0_usize, 0_usize, 0_usize);
            for child in items {
                let d = measure_nesting_depth(child);
                max_obj = max_obj.max(d.objects);
                max_arr = max_arr.max(d.arrays);
                max_cont = max_cont.max(d.containers);
            }
            NestingDepth {
                objects: max_obj,
                arrays: 1 + max_arr,
                containers: 1 + max_cont,
            }
        }
        _ => NestingDepth {
            objects: 0,
            arrays: 0,
            containers: 0,
        },
    }
}

/// Count logical visual nodes across top-level blocks using the canonical per-block rule shared
/// with `mockup/src/questions/explainer.ts` and `mockup/src/lib/studies.ts`.
pub(crate) fn count_logical_nodes(blocks: &[Value]) -> usize {
    fn array_len(block: &Value, key: &str) -> usize {
        block.get(key).and_then(Value::as_array).map_or(0, Vec::len)
    }

    blocks
        .iter()
        .filter(|block| block.is_object())
        .map(|block| {
            let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
            let extra = match block_type {
                "MetricStrip" | "RiskList" | "EvidenceDrawer" | "BenchmarkCompare" => {
                    array_len(block, "items")
                }
                "OptionMatrix" => array_len(block, "options"),
                "FlowDiagram" | "ArchitectureDiagram" => array_len(block, "nodes"),
                "StepTimeline" => array_len(block, "steps"),
                "PhaseRoadmap" => array_len(block, "phases"),
                "BeforeAfter" | "ScreenshotCompare" => 2,
                _ => 0,
            };
            1 + extra
        })
        .sum()
}

/// Validate a `coord.question_explainer.v1` JSON payload and return its canonical compacted JSON.
///
/// # Errors
///
/// Returns a descriptive error string when byte size, JSON syntax, schema discriminator, block count,
/// nesting depth, logical node count, allowlisted block type, `OptionMatrix` choice keys, or
/// catalog `fileId` bounds fail.
pub fn validate_explainer(raw: &str, valid_choice_keys: &[&str]) -> Result<String, String> {
    if raw.len() > EXPLAINER_MAX_BYTES {
        return Err(format!(
            "--explainer-json exceeds {EXPLAINER_MAX_BYTES} bytes"
        ));
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|err| format!("--explainer-json is not valid JSON: {err}"))?;
    let Some(obj) = value.as_object() else {
        return Err("--explainer-json must be a JSON object".to_owned());
    };
    let schema = obj.get("schema").and_then(Value::as_str);
    if schema != Some(EXPLAINER_SCHEMA_VERSION) {
        return Err(format!(
            "--explainer-json schema must be {EXPLAINER_SCHEMA_VERSION}"
        ));
    }
    let Some(blocks) = obj.get("blocks").and_then(Value::as_array) else {
        return Err("--explainer-json blocks must be a JSON array".to_owned());
    };
    if blocks.len() < EXPLAINER_MIN_BLOCKS || blocks.len() > EXPLAINER_MAX_BLOCKS {
        return Err(format!(
            "--explainer-json blocks must contain {EXPLAINER_MIN_BLOCKS}..={EXPLAINER_MAX_BLOCKS} blocks"
        ));
    }
    if measure_nesting_depth(&value).containers > EXPLAINER_MAX_DEPTH {
        return Err(format!(
            "--explainer-json nesting depth exceeds {EXPLAINER_MAX_DEPTH}"
        ));
    }
    if count_logical_nodes(blocks) > EXPLAINER_MAX_NODES {
        return Err(format!(
            "--explainer-json logical node count exceeds {EXPLAINER_MAX_NODES}"
        ));
    }
    for (index, block) in blocks.iter().enumerate() {
        validate_explainer_block(block, index, valid_choice_keys)?;
    }
    validate_all_file_ids(&value)?;
    let compact = serde_json::to_string(&value)
        .map_err(|err| format!("--explainer-json serialization failed: {err}"))?;
    if compact.len() > EXPLAINER_MAX_BYTES {
        return Err(format!(
            "--explainer-json exceeds {EXPLAINER_MAX_BYTES} bytes"
        ));
    }
    Ok(compact)
}

fn validate_explainer_block(
    block: &Value,
    index: usize,
    valid_choice_keys: &[&str],
) -> Result<(), String> {
    let Some(obj) = block.as_object() else {
        return Err(format!("explainer block {index} must be a JSON object"));
    };
    let Some(block_type) = obj.get("type").and_then(Value::as_str) else {
        return Err(format!("explainer block {index} is missing string type"));
    };
    if !EXPLAINER_BLOCK_TYPES.contains(&block_type) {
        return Err(format!(
            "explainer block {index} has unknown type: {block_type}"
        ));
    }
    if block_type == "OptionMatrix" {
        validate_option_matrix(obj, index, valid_choice_keys)?;
    } else {
        validate_block_file_refs(obj, block_type, &format!("explainer block {index}"))?;
    }
    Ok(())
}

fn validate_option_matrix(
    block: &Map<String, Value>,
    index: usize,
    valid_choice_keys: &[&str],
) -> Result<(), String> {
    let Some(options) = block.get("options").and_then(Value::as_array) else {
        return Err(format!(
            "explainer block {index} OptionMatrix requires an options array"
        ));
    };
    for (opt_idx, opt) in options.iter().enumerate() {
        let Some(opt_obj) = opt.as_object() else {
            return Err(format!(
                "explainer block {index} OptionMatrix option {opt_idx} must be an object"
            ));
        };
        let Some(raw_key) = opt_obj.get("choiceKey") else {
            continue;
        };
        if raw_key.is_null() {
            continue;
        }
        let Some(key) = raw_key.as_str() else {
            return Err(format!(
                "explainer block {index} OptionMatrix option {opt_idx} choiceKey must be a string"
            ));
        };
        if !is_explicit_choice_key(key) {
            return Err(format!(
                "explainer block {index} OptionMatrix invalid choiceKey: {key}"
            ));
        }
        if !valid_choice_keys.is_empty()
            && key != MANUAL_CHOICE_KEY
            && !valid_choice_keys.contains(&key)
        {
            return Err(format!(
                "explainer block {index} OptionMatrix choiceKey '{key}' matches no defined choice"
            ));
        }
    }
    Ok(())
}

/// Validate required `fileId` fields on `FileRef`, `ScreenshotCompare`, and screenshot `BeforeAfter` blocks.
pub(crate) fn validate_block_file_refs(
    obj: &Map<String, Value>,
    block_type: &str,
    prefix: &str,
) -> Result<(), String> {
    match block_type {
        "FileRef" => require_file_id_field(obj, &format!("{prefix} FileRef")),
        "ScreenshotCompare" => {
            for side in ["before", "after"] {
                let Some(side_obj) = obj.get(side).and_then(Value::as_object) else {
                    return Err(format!(
                        "{prefix} ScreenshotCompare.{side} must be an object"
                    ));
                };
                require_file_id_field(side_obj, &format!("{prefix} ScreenshotCompare.{side}"))?;
            }
            Ok(())
        }
        "BeforeAfter" => {
            for side in ["before", "after"] {
                if let Some(side_obj) = obj.get(side).and_then(Value::as_object)
                    && side_obj.get("kind").and_then(Value::as_str) == Some("screenshot")
                {
                    require_file_id_field(side_obj, &format!("{prefix} BeforeAfter.{side}"))?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn require_file_id_field(obj: &Map<String, Value>, context: &str) -> Result<(), String> {
    match obj.get("fileId").and_then(Value::as_str) {
        Some(id) if is_valid_catalog_file_id(id) => Ok(()),
        Some(id) => Err(format!("{context} has invalid fileId: {id}")),
        None => Err(format!("{context} is missing string fileId")),
    }
}

/// Recursively validate every `"fileId"` property anywhere inside a visual JSON tree.
pub(crate) fn validate_all_file_ids(value: &Value) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            for item in items {
                validate_all_file_ids(item)?;
            }
        }
        Value::Object(map) => {
            for (key, val) in map {
                if key == "fileId" {
                    let Some(id) = val.as_str() else {
                        return Err("fileId must be a string".to_owned());
                    };
                    if !is_valid_catalog_file_id(id) {
                        return Err(format!("invalid fileId: {id}"));
                    }
                } else {
                    validate_all_file_ids(val)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn catalog_file_id_rejects_url_schemes_including_file_and_traversal() {
        for bad in [
            "",
            "http://evil.example/a.png",
            "https://evil.example/a.png",
            "data:image/png;base64,AAAA",
            "data:abc123",
            "javascript:alert",
            "file:///etc/passwd",
            "file:secret.png",
            "FILE:upper.png",
            "../secret.png",
            "dir/file.png",
            "dir\\file.png",
            "has space.png",
            &"a".repeat(65),
        ] {
            assert!(
                !is_valid_catalog_file_id(bad),
                "expected catalog fileId rejection for {bad:?}"
            );
        }
        assert!(is_valid_catalog_file_id("handoff:shot_01.png"));
        assert!(is_valid_catalog_file_id("study_arch_01.png"));
    }

    #[test]
    fn measure_nesting_depth_tracks_objects_arrays_and_containers() {
        let doc = json!({
            "schema": EXPLAINER_SCHEMA_VERSION,
            "blocks": [{ "type": "SummaryCallout", "extra": [[[[[[["too deep"]]]]]]] }]
        });
        let depth = measure_nesting_depth(&doc);
        assert_eq!(depth.objects, 2);
        assert_eq!(depth.arrays, 8);
        assert_eq!(depth.containers, 10);
        assert!(validate_explainer(&doc.to_string(), &[]).is_err());
    }

    #[test]
    fn logical_node_limit_counts_before_after_and_screenshot_compare_as_three() {
        let compare_blocks = [
            json!({
                "type": "ScreenshotCompare",
                "before": { "fileId": "shot_before.png" },
                "after": { "fileId": "shot_after.png" }
            }),
            json!({
                "type": "BeforeAfter",
                "before": { "kind": "text", "label": "Before", "text": "Old" },
                "after": { "kind": "text", "label": "After", "text": "New" }
            }),
        ];
        assert_eq!(count_logical_nodes(&compare_blocks), 6);

        // 2 compare blocks (6 nodes) + MetricStrip with 33 items (34 nodes) = 40 (exact limit)
        let exact_items: Vec<Value> = (0..33)
            .map(|i| json!({ "label": format!("m{i}") }))
            .collect();
        let exact = json!({
            "schema": EXPLAINER_SCHEMA_VERSION,
            "blocks": [
                compare_blocks[0].clone(),
                compare_blocks[1].clone(),
                { "type": "MetricStrip", "items": exact_items }
            ]
        });
        assert_eq!(
            count_logical_nodes(exact["blocks"].as_array().unwrap()),
            EXPLAINER_MAX_NODES
        );
        assert!(validate_explainer(&exact.to_string(), &[]).is_ok());

        // +1 item => 41 > EXPLAINER_MAX_NODES (40) -> rejected
        let over_items: Vec<Value> = (0..34)
            .map(|i| json!({ "label": format!("m{i}") }))
            .collect();
        let over = json!({
            "schema": EXPLAINER_SCHEMA_VERSION,
            "blocks": [
                compare_blocks[0].clone(),
                compare_blocks[1].clone(),
                { "type": "MetricStrip", "items": over_items }
            ]
        });
        assert_eq!(
            count_logical_nodes(over["blocks"].as_array().unwrap()),
            EXPLAINER_MAX_NODES + 1
        );
        assert!(
            validate_explainer(&over.to_string(), &[])
                .unwrap_err()
                .contains("logical node count")
        );
    }
}
