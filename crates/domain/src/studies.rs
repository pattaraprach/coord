//! Pure domain enums and digestibility validators for Coord Studies (audits, plans, research).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::constants::{
    STUDY_FINDING_EVIDENCE_MAX_CHARS, STUDY_FINDING_FIX_MAX_CHARS, STUDY_FINDING_TITLE_MAX_CHARS,
    STUDY_NARRATIVE_MAX_CHARS, STUDY_RECOMMENDATION_MAX_CHARS, STUDY_SUMMARY_MAX_CHARS,
    STUDY_TITLE_MAX_CHARS, STUDY_VISUAL_BLOCK_TYPES, STUDY_VISUAL_MAX_BLOCKS,
    STUDY_VISUAL_MAX_BYTES, STUDY_VISUAL_MAX_DEPTH, STUDY_VISUAL_MAX_NODES,
    STUDY_VISUAL_MIN_BLOCKS, STUDY_VISUAL_SCHEMA_VERSION,
};

/// Maximum length of a safe Coord catalog `fileId` inside study visual blocks.
const MAX_FILE_ID_CHARS: usize = 64;

/// Narrative field keys subject to [`STUDY_NARRATIVE_MAX_CHARS`] outside `EvidenceDrawer`.
const OPEN_NARRATIVE_KEYS: &[&str] = &["text", "body", "summary", "detail", "description"];

/// Nested array keys counted toward [`STUDY_VISUAL_MAX_NODES`].
const LOGICAL_NODE_ARRAY_KEYS: &[&str] = &[
    "items", "nodes", "options", "steps", "phases", "findings", "layers",
];

/// High-level category of a curated Coord study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StudyKind {
    /// Structured engineering or operational audit (`AUD-###`).
    Audit,
    /// Architecture or implementation plan (`PLN-###`).
    Plan,
    /// Exploratory or comparative research brief (`RES-###`).
    Research,
}

impl StudyKind {
    /// Canonical lowercase wire string (`"audit"`, `"plan"`, or `"research"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Audit => "audit",
            Self::Plan => "plan",
            Self::Research => "research",
        }
    }

    /// Canonical ID prefix including trailing dash (`"AUD-"`, `"PLN-"`, or `"RES-"`).
    pub const fn id_prefix(self) -> &'static str {
        match self {
            Self::Audit => "AUD-",
            Self::Plan => "PLN-",
            Self::Research => "RES-",
        }
    }
}

impl fmt::Display for StudyKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudyKind {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "audit" => Ok(Self::Audit),
            "plan" => Ok(Self::Plan),
            "research" => Ok(Self::Research),
            other => Err(format!(
                "invalid study kind '{other}': expected audit, plan, or research"
            )),
        }
    }
}

/// Technical or product domain covered by a study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StudyDomain {
    /// Continuous integration, runners, and workflows.
    Ci,
    /// System and module architecture.
    Architecture,
    /// Developer tooling, builds, and local ergonomics.
    Tooling,
    /// Database schema, migrations, and queries.
    Database,
    /// Security posture, auth, and hardening.
    Security,
    /// Runtime or build performance.
    Performance,
    /// Product workflows and scope.
    Product,
    /// User experience and interface design.
    Ux,
}

impl StudyDomain {
    /// Canonical lowercase wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ci => "ci",
            Self::Architecture => "architecture",
            Self::Tooling => "tooling",
            Self::Database => "database",
            Self::Security => "security",
            Self::Performance => "performance",
            Self::Product => "product",
            Self::Ux => "ux",
        }
    }

    /// All canonical study domain variants in wire order.
    pub const ALL: &[Self] = &[
        Self::Ci,
        Self::Architecture,
        Self::Tooling,
        Self::Database,
        Self::Security,
        Self::Performance,
        Self::Product,
        Self::Ux,
    ];
}

impl fmt::Display for StudyDomain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudyDomain {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ci" => Ok(Self::Ci),
            "architecture" => Ok(Self::Architecture),
            "tooling" => Ok(Self::Tooling),
            "database" => Ok(Self::Database),
            "security" => Ok(Self::Security),
            "performance" => Ok(Self::Performance),
            "product" => Ok(Self::Product),
            "ux" => Ok(Self::Ux),
            other => Err(format!(
                "invalid study domain '{other}': expected ci, architecture, tooling, database, security, performance, product, or ux"
            )),
        }
    }
}

/// Lifecycle state of a study.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StudyStatus {
    /// Commissioned and waiting for an assigned worker.
    Queued,
    /// Actively being researched or revised by a worker.
    InProgress,
    /// Visual brief and recommendation are complete and awaiting owner review.
    ReadyForReview,
    /// Approved by the owner; follow-up tasks can be staffed.
    Accepted,
    /// Accepted findings or plan phases are actively being executed.
    InExecution,
    /// All accepted items have shipped and been verified.
    Completed,
    /// Replaced by a newer study (`superseded_by`).
    Superseded,
    /// Closed and archived without replacement.
    Archived,
}

impl StudyStatus {
    /// Canonical lowercase wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::InProgress => "in_progress",
            Self::ReadyForReview => "ready_for_review",
            Self::Accepted => "accepted",
            Self::InExecution => "in_execution",
            Self::Completed => "completed",
            Self::Superseded => "superseded",
            Self::Archived => "archived",
        }
    }

    /// Whether this status is terminal and excluded by `--open-only` queries.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Superseded | Self::Archived)
    }
}

impl fmt::Display for StudyStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudyStatus {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Ok(Self::Queued),
            "in_progress" => Ok(Self::InProgress),
            "ready_for_review" => Ok(Self::ReadyForReview),
            "accepted" => Ok(Self::Accepted),
            "in_execution" => Ok(Self::InExecution),
            "completed" => Ok(Self::Completed),
            "superseded" => Ok(Self::Superseded),
            "archived" => Ok(Self::Archived),
            other => Err(format!(
                "invalid study status '{other}': expected queued, in_progress, ready_for_review, accepted, in_execution, completed, superseded, or archived"
            )),
        }
    }
}

/// Severity rank of an individual study finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StudyFindingSeverity {
    /// Immediate blocker or severe defect.
    Critical,
    /// High-priority issue or primary recommendation.
    High,
    /// Moderate impact issue.
    Medium,
    /// Low-priority improvement.
    Low,
    /// Informational note or design observation.
    Info,
}

impl StudyFindingSeverity {
    /// Canonical lowercase wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::Info => "info",
        }
    }

    /// Deterministic sort key (`0` for critical through `4` for info).
    pub const fn rank(self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
            Self::Low => 3,
            Self::Info => 4,
        }
    }
}

impl fmt::Display for StudyFindingSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudyFindingSeverity {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "critical" => Ok(Self::Critical),
            "high" => Ok(Self::High),
            "medium" => Ok(Self::Medium),
            "low" => Ok(Self::Low),
            "info" => Ok(Self::Info),
            other => Err(format!(
                "invalid finding severity '{other}': expected critical, high, medium, low, or info"
            )),
        }
    }
}

/// Resolution lifecycle status of an individual study finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StudyFindingStatus {
    /// Newly recorded finding awaiting triage.
    Open,
    /// Accepted for execution but not yet linked to a `W####` task.
    Accepted,
    /// Linked to an active `W####` tracker task.
    Tasked,
    /// Implemented and verified live.
    Fixed,
    /// Deliberately declined or out of scope.
    Wontfix,
}

impl StudyFindingStatus {
    /// Canonical lowercase wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Tasked => "tasked",
            Self::Fixed => "fixed",
            Self::Wontfix => "wontfix",
        }
    }

    /// Whether the finding is resolved (`fixed` or `wontfix`).
    pub const fn is_resolved(self) -> bool {
        matches!(self, Self::Fixed | Self::Wontfix)
    }
}

impl fmt::Display for StudyFindingStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudyFindingStatus {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "open" => Ok(Self::Open),
            "accepted" => Ok(Self::Accepted),
            "tasked" => Ok(Self::Tasked),
            "fixed" => Ok(Self::Fixed),
            "wontfix" => Ok(Self::Wontfix),
            other => Err(format!(
                "invalid finding status '{other}': expected open, accepted, tasked, fixed, or wontfix"
            )),
        }
    }
}

/// Visual theme for standalone HTML study exports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StudyHtmlTheme {
    /// Studio Light theme (default).
    #[default]
    Studio,
    /// Midnight Dark theme.
    Midnight,
}

impl StudyHtmlTheme {
    /// Canonical lowercase wire string (`"studio"` or `"midnight"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Studio => "studio",
            Self::Midnight => "midnight",
        }
    }
}

impl fmt::Display for StudyHtmlTheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for StudyHtmlTheme {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "studio" => Ok(Self::Studio),
            "midnight" => Ok(Self::Midnight),
            other => Err(format!(
                "invalid theme '{other}': expected studio or midnight"
            )),
        }
    }
}

/// Validate a study identifier (`AUD-###`, `PLN-###`, or `RES-###` with at least 3 ASCII digits).
///
/// # Errors
///
/// Returns an error if `id` does not start with a valid prefix followed by at least 3 ASCII digits.
pub fn validate_study_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    let suffix = trimmed
        .strip_prefix("AUD-")
        .or_else(|| trimmed.strip_prefix("PLN-"))
        .or_else(|| trimmed.strip_prefix("RES-"))
        .ok_or_else(|| {
            format!("invalid study id '{trimmed}': must start with AUD-, PLN-, or RES-")
        })?;
    if suffix.len() < 3 || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "invalid study id '{trimmed}': suffix must contain at least 3 digits"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate a study title (non-empty and at most [`STUDY_TITLE_MAX_CHARS`]).
///
/// # Errors
///
/// Returns an error if the trimmed title is empty or exceeds [`STUDY_TITLE_MAX_CHARS`].
pub fn validate_study_title(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("study title must not be empty".to_owned());
    }
    let count = trimmed.chars().count();
    if count > STUDY_TITLE_MAX_CHARS {
        return Err(format!(
            "study title is {count} chars (max {STUDY_TITLE_MAX_CHARS})"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate a study executive summary (at most [`STUDY_SUMMARY_MAX_CHARS`]).
///
/// # Errors
///
/// Returns an error if the trimmed summary exceeds [`STUDY_SUMMARY_MAX_CHARS`].
pub fn validate_study_summary(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count > STUDY_SUMMARY_MAX_CHARS {
        return Err(format!(
            "executive_summary is {count} chars (max {STUDY_SUMMARY_MAX_CHARS})"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate a study recommendation (at most [`STUDY_RECOMMENDATION_MAX_CHARS`]).
///
/// # Errors
///
/// Returns an error if the trimmed recommendation exceeds [`STUDY_RECOMMENDATION_MAX_CHARS`].
pub fn validate_study_recommendation(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count > STUDY_RECOMMENDATION_MAX_CHARS {
        return Err(format!(
            "recommendation is {count} chars (max {STUDY_RECOMMENDATION_MAX_CHARS})"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate a finding title, evidence, and proposed fix against their character caps.
///
/// # Errors
///
/// Returns an error if `title` is empty or any field exceeds its character limit.
pub fn validate_finding_texts(
    title: &str,
    evidence: &str,
    proposed_fix: &str,
) -> Result<(String, String, String), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("finding title must not be empty".to_owned());
    }
    let title_len = title.chars().count();
    if title_len > STUDY_FINDING_TITLE_MAX_CHARS {
        return Err(format!(
            "finding title is {title_len} chars (max {STUDY_FINDING_TITLE_MAX_CHARS})"
        ));
    }
    let evidence = evidence.trim();
    let evidence_len = evidence.chars().count();
    if evidence_len > STUDY_FINDING_EVIDENCE_MAX_CHARS {
        return Err(format!(
            "finding evidence is {evidence_len} chars (max {STUDY_FINDING_EVIDENCE_MAX_CHARS})"
        ));
    }
    let proposed_fix = proposed_fix.trim();
    let fix_len = proposed_fix.chars().count();
    if fix_len > STUDY_FINDING_FIX_MAX_CHARS {
        return Err(format!(
            "finding proposed_fix is {fix_len} chars (max {STUDY_FINDING_FIX_MAX_CHARS})"
        ));
    }
    Ok((
        title.to_owned(),
        evidence.to_owned(),
        proposed_fix.to_owned(),
    ))
}

/// Validate an optional study `artifact_path`, rejecting raw worker host paths and traversal.
///
/// # Errors
///
/// Returns an error if the path starts with a host prefix (`/home/`, `/Users/`, `/Volumes/`,
/// any leading `/` or `~`), contains `..` or backslashes, or includes control characters.
pub fn validate_artifact_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with("/home/")
        || trimmed.starts_with("/Users/")
        || trimmed.starts_with("/Volumes/")
        || trimmed.starts_with('/')
        || trimmed.starts_with('~')
    {
        return Err(format!(
            "artifact_path '{trimmed}' must be a relative path (raw worker host paths like /home/, /Users/, /Volumes/ are rejected)"
        ));
    }
    if trimmed.contains("..") || trimmed.contains('\\') || trimmed.chars().any(char::is_control) {
        return Err(format!(
            "artifact_path '{trimmed}' must not contain '..', backslashes, or control characters"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Hard digestibility and structural validator for `coord.study_visual.v1` JSON payloads.
///
/// Enforces:
/// - UTF-8 byte length `<= STUDY_VISUAL_MAX_BYTES` (48 KiB)
/// - Valid JSON object with `"schema": "coord.study_visual.v1"`
/// - `blocks` array of length `STUDY_VISUAL_MIN_BLOCKS..=STUDY_VISUAL_MAX_BLOCKS` (`2..=12`)
/// - Nesting depth `<= STUDY_VISUAL_MAX_DEPTH` (`5`)
/// - Logical node count `<= STUDY_VISUAL_MAX_NODES` (`80`)
/// - Every block `type` in [`STUDY_VISUAL_BLOCK_TYPES`] (14 allowlisted primitives)
/// - Every open narrative field (`text`/`body`/`summary`/`detail`/`description`) outside
///   `EvidenceDrawer` `<= STUDY_NARRATIVE_MAX_CHARS` (`420`) Unicode scalar values
/// - Safe Coord catalog `fileId` format everywhere in the payload
///
/// # Errors
///
/// Returns a descriptive error string when any digestibility, schema, or safety bound fails.
pub fn validate_study_visual(raw_json: &str) -> Result<Value, String> {
    if raw_json.len() > STUDY_VISUAL_MAX_BYTES {
        return Err(format!(
            "study visual payload is {} bytes (max {STUDY_VISUAL_MAX_BYTES})",
            raw_json.len()
        ));
    }
    let value: Value = serde_json::from_str(raw_json)
        .map_err(|err| format!("study visual is not valid JSON: {err}"))?;
    let Some(obj) = value.as_object() else {
        return Err("study visual must be a JSON object".to_owned());
    };
    let schema = obj.get("schema").and_then(Value::as_str);
    if schema != Some(STUDY_VISUAL_SCHEMA_VERSION) {
        return Err(format!(
            "study visual schema must be {STUDY_VISUAL_SCHEMA_VERSION}"
        ));
    }
    let Some(blocks) = obj.get("blocks").and_then(Value::as_array) else {
        return Err("study visual blocks must be a JSON array".to_owned());
    };
    if blocks.len() < STUDY_VISUAL_MIN_BLOCKS || blocks.len() > STUDY_VISUAL_MAX_BLOCKS {
        return Err(format!(
            "study visual blocks must contain {STUDY_VISUAL_MIN_BLOCKS}..={STUDY_VISUAL_MAX_BLOCKS} blocks (got {})",
            blocks.len()
        ));
    }
    let (obj_depth, arr_depth) = measure_nesting_depth(&value);
    if obj_depth > STUDY_VISUAL_MAX_DEPTH || arr_depth > STUDY_VISUAL_MAX_DEPTH {
        return Err(format!(
            "study visual nesting depth exceeds {STUDY_VISUAL_MAX_DEPTH}"
        ));
    }
    let logical_nodes = count_study_logical_nodes(blocks);
    if logical_nodes > STUDY_VISUAL_MAX_NODES {
        return Err(format!(
            "study visual logical node count ({logical_nodes}) exceeds {STUDY_VISUAL_MAX_NODES}"
        ));
    }
    check_root_narrative_fields(obj)?;
    for (index, block) in blocks.iter().enumerate() {
        validate_study_block(block, index)?;
    }
    validate_file_ids(&value)?;
    Ok(value)
}

fn check_root_narrative_fields(obj: &Map<String, Value>) -> Result<(), String> {
    for &key in OPEN_NARRATIVE_KEYS {
        if let Some(text) = obj.get(key).and_then(Value::as_str) {
            let count = text.chars().count();
            if count > STUDY_NARRATIVE_MAX_CHARS {
                return Err(format!(
                    "study visual root.{key} is {count} chars (max {STUDY_NARRATIVE_MAX_CHARS})"
                ));
            }
        }
    }
    Ok(())
}

fn validate_study_block(block: &Value, index: usize) -> Result<(), String> {
    let Some(obj) = block.as_object() else {
        return Err(format!("study visual block {index} must be a JSON object"));
    };
    let Some(block_type) = obj.get("type").and_then(Value::as_str) else {
        return Err(format!("study visual block {index} is missing string type"));
    };
    if !STUDY_VISUAL_BLOCK_TYPES.contains(&block_type) {
        return Err(format!(
            "study visual block {index} has unallowlisted type: {block_type}"
        ));
    }
    if block_type != "EvidenceDrawer" {
        check_open_narrative_value(block, index)?;
    }
    validate_block_file_refs(obj, block_type, index)?;
    Ok(())
}

fn check_open_narrative_value(value: &Value, block_index: usize) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, val) in map {
                if OPEN_NARRATIVE_KEYS.contains(&key.as_str())
                    && let Some(text) = val.as_str()
                {
                    let count = text.chars().count();
                    if count > STUDY_NARRATIVE_MAX_CHARS {
                        return Err(format!(
                            "study visual block {block_index} field '{key}' is {count} chars (max {STUDY_NARRATIVE_MAX_CHARS}); move long text into EvidenceDrawer"
                        ));
                    }
                }
                check_open_narrative_value(val, block_index)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                check_open_narrative_value(item, block_index)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_block_file_refs(
    obj: &Map<String, Value>,
    block_type: &str,
    index: usize,
) -> Result<(), String> {
    match block_type {
        "FileRef" => require_file_id_field(obj, &format!("study visual block {index} FileRef")),
        "ScreenshotCompare" => {
            for side in ["before", "after"] {
                let Some(side_obj) = obj.get(side).and_then(Value::as_object) else {
                    return Err(format!(
                        "study visual block {index} ScreenshotCompare.{side} must be an object"
                    ));
                };
                require_file_id_field(
                    side_obj,
                    &format!("study visual block {index} ScreenshotCompare.{side}"),
                )?;
            }
            Ok(())
        }
        "BeforeAfter" => {
            for side in ["before", "after"] {
                if let Some(side_obj) = obj.get(side).and_then(Value::as_object)
                    && side_obj.get("kind").and_then(Value::as_str) == Some("screenshot")
                {
                    require_file_id_field(
                        side_obj,
                        &format!("study visual block {index} BeforeAfter.{side}"),
                    )?;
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

fn validate_file_ids(value: &Value) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            for item in items {
                validate_file_ids(item)?;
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
                    validate_file_ids(val)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn is_valid_catalog_file_id(id: &str) -> bool {
    if id.is_empty()
        || id.len() > MAX_FILE_ID_CHARS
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

/// Measure `(max_object_depth, max_array_depth)` matching `mockup/src/questions/explainer.ts`.
fn measure_nesting_depth(value: &Value) -> (usize, usize) {
    match value {
        Value::Object(map) => {
            let (mut max_obj, mut max_arr) = (0_usize, 0_usize);
            for child in map.values() {
                let (o, a) = measure_nesting_depth(child);
                max_obj = max_obj.max(o);
                max_arr = max_arr.max(a);
            }
            (1 + max_obj, max_arr)
        }
        Value::Array(items) => {
            let (mut max_obj, mut max_arr) = (0_usize, 0_usize);
            for child in items {
                let (o, a) = measure_nesting_depth(child);
                max_obj = max_obj.max(o);
                max_arr = max_arr.max(a);
            }
            (max_obj, 1 + max_arr)
        }
        _ => (0, 0),
    }
}

/// Count logical visual nodes across all top-level blocks and their primary item collections.
pub fn count_study_logical_nodes(blocks: &[Value]) -> usize {
    blocks
        .iter()
        .map(|block| {
            let nested: usize = LOGICAL_NODE_ARRAY_KEYS
                .iter()
                .filter_map(|key| block.get(*key).and_then(Value::as_array))
                .map(Vec::len)
                .sum();
            1 + nested
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn enums_round_trip_and_reject_unknown_values() {
        assert_eq!("audit".parse::<StudyKind>().unwrap().id_prefix(), "AUD-");
        assert_eq!("plan".parse::<StudyKind>().unwrap().id_prefix(), "PLN-");
        assert_eq!("research".parse::<StudyKind>().unwrap().id_prefix(), "RES-");
        assert!("memo".parse::<StudyKind>().is_err());

        for domain in StudyDomain::ALL {
            assert_eq!(domain.as_str().parse::<StudyDomain>().unwrap(), *domain);
        }
        assert!("billing".parse::<StudyDomain>().is_err());

        for status in [
            "queued",
            "in_progress",
            "ready_for_review",
            "accepted",
            "in_execution",
            "completed",
            "superseded",
            "archived",
        ] {
            assert_eq!(status.parse::<StudyStatus>().unwrap().as_str(), status);
        }
        assert!("done".parse::<StudyStatus>().is_err());

        assert!(StudyFindingSeverity::Critical.rank() < StudyFindingSeverity::High.rank());
        assert!(StudyFindingSeverity::High.rank() < StudyFindingSeverity::Info.rank());
        assert!(StudyFindingStatus::Fixed.is_resolved());
        assert!(StudyFindingStatus::Wontfix.is_resolved());
        assert!(!StudyFindingStatus::Tasked.is_resolved());
    }

    #[test]
    fn validate_study_visual_accepts_rich_valid_payload_and_allows_long_evidence_drawer() {
        let long_code = "SELECT * FROM bookings WHERE id > 0;\n".repeat(30);
        assert!(long_code.chars().count() > STUDY_NARRATIVE_MAX_CHARS);
        let payload = json!({
            "schema": STUDY_VISUAL_SCHEMA_VERSION,
            "blocks": [
                {
                    "type": "MetricStrip",
                    "items": [
                        { "label": "p95 PR time", "value": "7m 15s", "tone": "good" },
                        { "label": "Runner minutes", "value": "-58%", "tone": "good" }
                    ]
                },
                {
                    "type": "OptionMatrix",
                    "criteria": [{ "id": "risk", "label": "Risk" }],
                    "options": [
                        {
                            "label": "Option A",
                            "scores": { "risk": { "text": "Low", "tone": "good" } },
                            "pros": ["Fast"]
                        },
                        {
                            "label": "Option B",
                            "scores": { "risk": { "text": "High", "tone": "risk" } },
                            "cons": ["Slow"]
                        }
                    ]
                },
                {
                    "type": "ArchitectureDiagram",
                    "title": "Data flow",
                    "nodes": [
                        { "id": "api", "label": "API", "owner": "src/owner/studies.rs" },
                        { "id": "db", "label": "SQLite", "owner": "execution/studies.rs" }
                    ],
                    "edges": [{ "from": "api", "to": "db", "label": "tx" }]
                },
                {
                    "type": "BenchmarkCompare",
                    "items": [{ "label": "CI", "before": 1120, "after": 435, "delta": "-61%" }]
                },
                {
                    "type": "PhaseRoadmap",
                    "phases": [{ "num": 1, "title": "Slice 1", "files": ["a.rs"] }]
                },
                {
                    "type": "FindingCards",
                    "title": "Findings"
                },
                {
                    "type": "EvidenceDrawer",
                    "title": "SQL evidence",
                    "summary": "Collapsed evidence",
                    "defaultOpen": false,
                    "items": [{ "kind": "code", "language": "sql", "content": long_code, "text": long_code }]
                }
            ]
        });
        let validated = validate_study_visual(&payload.to_string()).unwrap();
        assert_eq!(validated["blocks"].as_array().unwrap().len(), 7);
    }

    #[test]
    fn validate_study_visual_enforces_all_digestibility_and_safety_bounds() {
        // Wrong schema
        let bad_schema = json!({
            "schema": "coord.question_explainer.v1",
            "blocks": [{ "type": "FindingCards" }, { "type": "MetricStrip", "items": [] }]
        });
        assert!(
            validate_study_visual(&bad_schema.to_string())
                .unwrap_err()
                .contains("schema")
        );

        // Too few blocks (< 2)
        let too_few = json!({
            "schema": STUDY_VISUAL_SCHEMA_VERSION,
            "blocks": [{ "type": "FindingCards" }]
        });
        assert!(
            validate_study_visual(&too_few.to_string())
                .unwrap_err()
                .contains("2..=12")
        );

        // Too many blocks (> 12)
        let too_many_blocks: Vec<Value> =
            (0..13).map(|_| json!({ "type": "FindingCards" })).collect();
        let too_many = json!({ "schema": STUDY_VISUAL_SCHEMA_VERSION, "blocks": too_many_blocks });
        assert!(
            validate_study_visual(&too_many.to_string())
                .unwrap_err()
                .contains("2..=12")
        );

        // Unallowlisted block type
        let unknown_type = json!({
            "schema": STUDY_VISUAL_SCHEMA_VERSION,
            "blocks": [{ "type": "RawHtml" }, { "type": "FindingCards" }]
        });
        assert!(
            validate_study_visual(&unknown_type.to_string())
                .unwrap_err()
                .contains("unallowlisted")
        );

        // Open narrative > 420 chars outside EvidenceDrawer
        let too_long_text = "x".repeat(STUDY_NARRATIVE_MAX_CHARS + 1);
        let wall_of_text = json!({
            "schema": STUDY_VISUAL_SCHEMA_VERSION,
            "blocks": [
                { "type": "SummaryCallout", "tone": "info", "title": "Hi", "text": too_long_text },
                { "type": "FindingCards" }
            ]
        });
        assert!(
            validate_study_visual(&wall_of_text.to_string())
                .unwrap_err()
                .contains("420")
        );

        // Depth > 5 (6 nested objects)
        let deep = json!({
            "schema": STUDY_VISUAL_SCHEMA_VERSION,
            "blocks": [
                { "type": "SummaryCallout", "a": { "b": { "c": { "d": { "e": 1 } } } } },
                { "type": "FindingCards" }
            ]
        });
        assert!(
            validate_study_visual(&deep.to_string())
                .unwrap_err()
                .contains("depth")
        );

        // Logical nodes > 80
        let many_items: Vec<Value> = (0..80)
            .map(|i| json!({ "label": format!("m{i}") }))
            .collect();
        let too_many_nodes = json!({
            "schema": STUDY_VISUAL_SCHEMA_VERSION,
            "blocks": [
                { "type": "MetricStrip", "items": many_items },
                { "type": "FindingCards" }
            ]
        });
        assert!(
            validate_study_visual(&too_many_nodes.to_string())
                .unwrap_err()
                .contains("node count")
        );

        // Oversized > 48 KiB
        let big = "a".repeat(STUDY_VISUAL_MAX_BYTES + 10);
        assert!(validate_study_visual(&big).unwrap_err().contains("49152"));
    }

    #[test]
    fn validate_artifact_path_rejects_raw_worker_paths_and_traversal() {
        assert_eq!(
            validate_artifact_path("studies/PLN-001/ARCHITECTURE.md").unwrap(),
            "studies/PLN-001/ARCHITECTURE.md"
        );
        assert_eq!(
            validate_artifact_path("reports/studies/AUD-001/report.md").unwrap(),
            "reports/studies/AUD-001/report.md"
        );
        assert_eq!(validate_artifact_path("   ").unwrap(), "");
        for bad in [
            "/home/pat/studies/PLN-001/ARCHITECTURE.md",
            "/home/pat/coord/reports/a.md",
            "/Users/boon/work/a.md",
            "/Volumes/pat-dev-disk/a.md",
            "~/coord/reports/a.md",
            "reports/../secrets.txt",
            "reports\\win\\a.md",
        ] {
            assert!(
                validate_artifact_path(bad).is_err(),
                "expected rejection for {bad}"
            );
        }
    }
}
