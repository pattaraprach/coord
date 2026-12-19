//! Deterministic, CSP-safe standalone HTML document exporter for Coord Studies.
//!
//! Renders an executive-grade, zero-`<script>` HTML document supporting both Studio Light
//! and Midnight Dark themes, Executive Brief, Study Passport, and all 14 `coord.study_visual.v1`
//! primitives, and computes the canonical SHA-256 `html_digest`.

use std::fmt::Write as _;

use coord_domain::{StudyHtmlTheme, format_unix_iso_utc};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// Canonical standalone HTML output plus its lowercase hex SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedStudyDocument {
    /// Complete self-contained UTF-8 HTML document (zero `<script>` tags).
    pub html: String,
    /// Lowercase hex SHA-256 of `html.as_bytes()`.
    pub digest: String,
}

/// Borrowed study metadata passed to [`render_study_document`].
#[derive(Debug, Clone)]
pub(crate) struct StudyHtmlInput<'a> {
    pub(crate) id: &'a str,
    pub(crate) project: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) domain: &'a str,
    pub(crate) status: &'a str,
    pub(crate) title: &'a str,
    pub(crate) executive_summary: &'a str,
    pub(crate) recommendation: &'a str,
    pub(crate) owner_request: &'a str,
    pub(crate) assigned_worker: &'a str,
    pub(crate) reviewer: &'a str,
    pub(crate) artifact_path: &'a str,
    pub(crate) superseded_by: &'a str,
    pub(crate) linked_tasks: &'a [String],
    pub(crate) linked_prs: &'a [i64],
    pub(crate) linked_issues: &'a [String],
    pub(crate) linked_adrs: &'a [String],
    pub(crate) linked_questions: &'a [String],
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) reviewed_at: Option<i64>,
}

/// One structured study finding hydrated from `SQLite`.
#[derive(Debug, Clone)]
pub(crate) struct FindingHtmlInput<'a> {
    pub(crate) code: &'a str,
    pub(crate) severity: &'a str,
    pub(crate) title: &'a str,
    pub(crate) evidence: &'a str,
    pub(crate) proposed_fix: &'a str,
    pub(crate) status: &'a str,
    pub(crate) linked_task_id: &'a str,
    pub(crate) linked_pr: Option<i64>,
    pub(crate) linked_question_ref: &'a str,
}

/// Render a deterministic, XSS-safe, zero-script standalone HTML document and compute its SHA-256 digest.
pub(crate) fn render_study_document(
    study: &StudyHtmlInput<'_>,
    visual: Option<&Value>,
    findings: &[FindingHtmlInput<'_>],
    theme: StudyHtmlTheme,
) -> RenderedStudyDocument {
    let mut out = String::with_capacity(8192);
    write_document_head(&mut out, study, theme);
    out.push_str("<body>\n<main class=\"doc-shell\">\n");
    write_executive_brief(&mut out, study);
    write_study_passport(&mut out, study);

    let mut rendered_findings_block = false;
    if let Some(blocks) = visual
        .and_then(|v| v.get("blocks"))
        .and_then(Value::as_array)
    {
        for (idx, block) in blocks.iter().enumerate() {
            if block.get("type").and_then(Value::as_str) == Some("FindingCards") {
                rendered_findings_block = true;
            }
            write_visual_block(&mut out, block, idx, findings);
        }
    }
    if !rendered_findings_block && !findings.is_empty() {
        write_finding_cards_section(&mut out, "Findings", findings);
    }

    out.push_str("<footer class=\"doc-foot\">Generated deterministically by Coord Studies · CSP-safe standalone export (zero JavaScript).</footer>\n");
    out.push_str("</main>\n</body>\n</html>\n");
    let digest = hex::encode(Sha256::digest(out.as_bytes()));
    RenderedStudyDocument { html: out, digest }
}

/// Escape all HTML special characters (`&`, `<`, `>`, `"`, `'`) to prevent XSS.
pub(crate) fn escape_html(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

fn write_document_head(out: &mut String, study: &StudyHtmlInput<'_>, theme: StudyHtmlTheme) {
    let _ = writeln!(
        out,
        "<!doctype html>\n<html lang=\"en\" data-theme=\"{}\">\n<head>\n<meta charset=\"utf-8\" />\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n<title>{} · {} · Coord Study</title>\n<style>{}</style>\n</head>",
        theme.as_str(),
        escape_html(study.id),
        escape_html(study.title),
        BASE_STYLESHEET
    );
}

fn write_executive_brief(out: &mut String, study: &StudyHtmlInput<'_>) {
    out.push_str("<header class=\"brief-card\">\n<div class=\"pill-row\">");
    let _ = write!(
        out,
        "<span class=\"pill pill-id\">{}</span><span class=\"pill pill-kind\">{}</span><span class=\"pill pill-domain\">{}</span><span class=\"pill pill-status status-{}\">{}</span>",
        escape_html(study.id),
        escape_html(study.kind),
        escape_html(study.domain),
        safe_css_token(study.status),
        escape_html(study.status),
    );
    out.push_str("</div>\n");
    let _ = writeln!(out, "<h1>{}</h1>", escape_html(study.title));
    if !study.executive_summary.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"exec-summary\">{}</p>",
            escape_html(study.executive_summary)
        );
    }
    if !study.recommendation.is_empty() {
        let _ = writeln!(
            out,
            "<div class=\"rec-box\"><span class=\"rec-label\">Recommendation</span><p>{}</p></div>",
            escape_html(study.recommendation)
        );
    }
    if !study.owner_request.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"owner-ask\"><strong>Commissioned ask:</strong> {}</p>",
            escape_html(study.owner_request)
        );
    }
    out.push_str("</header>\n");
}

fn write_study_passport(out: &mut String, study: &StudyHtmlInput<'_>) {
    out.push_str("<section class=\"passport-card\" aria-label=\"Study Passport\">\n<h2>Study Passport</h2>\n<dl class=\"passport-grid\">\n");
    write_dl_pair(out, "Project", study.project);
    if !study.assigned_worker.is_empty() {
        write_dl_pair(out, "Assigned Worker", study.assigned_worker);
    }
    if !study.reviewer.is_empty() {
        write_dl_pair(out, "Reviewer", study.reviewer);
    }
    write_dl_pair(out, "Created", &format_unix_iso_utc(study.created_at));
    write_dl_pair(out, "Updated", &format_unix_iso_utc(study.updated_at));
    if let Some(reviewed) = study.reviewed_at {
        write_dl_pair(out, "Reviewed", &format_unix_iso_utc(reviewed));
    }
    if !study.superseded_by.is_empty() {
        write_dl_pair(out, "Superseded By", study.superseded_by);
    }
    if !study.artifact_path.is_empty() {
        write_dl_pair(out, "Appendix Path", study.artifact_path);
    }
    if !study.linked_tasks.is_empty() {
        write_dl_pair(out, "Linked Tasks", &study.linked_tasks.join(", "));
    }
    if !study.linked_prs.is_empty() {
        let prs: Vec<String> = study.linked_prs.iter().map(|n| format!("#{n}")).collect();
        write_dl_pair(out, "Linked PRs", &prs.join(", "));
    }
    if !study.linked_issues.is_empty() {
        write_dl_pair(out, "Linked Issues", &study.linked_issues.join(", "));
    }
    if !study.linked_adrs.is_empty() {
        write_dl_pair(out, "Linked ADRs", &study.linked_adrs.join(", "));
    }
    if !study.linked_questions.is_empty() {
        write_dl_pair(out, "Linked Questions", &study.linked_questions.join(", "));
    }
    out.push_str("</dl>\n</section>\n");
}

fn write_dl_pair(out: &mut String, key: &str, value: &str) {
    let _ = writeln!(
        out,
        "<div class=\"kv-item\"><dt>{}</dt><dd>{}</dd></div>",
        escape_html(key),
        escape_html(value)
    );
}

fn write_visual_block(
    out: &mut String,
    block: &Value,
    idx: usize,
    findings: &[FindingHtmlInput<'_>],
) {
    let block_type = block.get("type").and_then(Value::as_str).unwrap_or("");
    let _ = writeln!(
        out,
        "<section class=\"block-card block-{}\" id=\"block-{idx}\">",
        safe_css_token(block_type)
    );
    match block_type {
        "SummaryCallout" => write_summary_callout(out, block),
        "MetricStrip" => write_metric_strip(out, block),
        "FlowDiagram" => write_flow_diagram(out, block),
        "OptionMatrix" => write_option_matrix(out, block),
        "BeforeAfter" => write_before_after(out, block),
        "StepTimeline" => write_step_timeline(out, block),
        "RiskList" => write_risk_list(out, block),
        "EvidenceDrawer" => write_evidence_drawer(out, block),
        "FileRef" => write_file_ref(out, block),
        "ScreenshotCompare" => write_screenshot_compare(out, block),
        "ArchitectureDiagram" => write_architecture_diagram(out, block),
        "BenchmarkCompare" => write_benchmark_compare(out, block),
        "PhaseRoadmap" => write_phase_roadmap(out, block),
        "FindingCards" => {
            let title = str_field(block, "title").unwrap_or("Actionable Findings");
            write_finding_cards_inner(out, title, findings);
        }
        other => {
            let _ = writeln!(out, "<p>Unsupported block: {}</p>", escape_html(other));
        }
    }
    out.push_str("</section>\n");
}

fn write_summary_callout(out: &mut String, block: &Value) {
    let tone = safe_css_token(str_field(block, "tone").unwrap_or("info"));
    let title = str_field(block, "title").unwrap_or("Summary");
    let text = str_field(block, "text").unwrap_or("");
    let badge = str_field(block, "badge");
    let _ = write!(
        out,
        "<div class=\"callout tone-{tone}\"><div class=\"callout-head\"><strong>{}</strong>",
        escape_html(title)
    );
    if let Some(b) = badge {
        let _ = write!(out, "<span class=\"pill\">{}</span>", escape_html(b));
    }
    let _ = writeln!(out, "</div><p>{}</p></div>", escape_html(text));
}

fn write_metric_strip(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"metric-grid\">\n");
    for item in array_field(block, "items") {
        let tone = safe_css_token(str_field(item, "tone").unwrap_or("neutral"));
        let label = str_field(item, "label").unwrap_or("");
        let value = str_field(item, "value").unwrap_or("");
        let note = str_field(item, "note").unwrap_or("");
        let _ = writeln!(
            out,
            "<div class=\"metric-tile tone-{tone}\"><div class=\"metric-label\">{}</div><div class=\"metric-value\">{}</div><div class=\"metric-note\">{}</div></div>",
            escape_html(label),
            escape_html(value),
            escape_html(note)
        );
    }
    out.push_str("</div>\n");
}

fn write_flow_diagram(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    let nodes = array_field(block, "nodes");
    let edges = array_field(block, "edges");
    write_node_edge_svg(out, nodes, edges);
    let detailed: Vec<&Value> = nodes
        .iter()
        .filter(|n| n.get("detail").is_some_and(Value::is_object))
        .collect();
    if !detailed.is_empty() {
        out.push_str("<div class=\"node-cards\">\n");
        for node in detailed {
            let label = str_field(node, "label").unwrap_or("");
            let summary = node
                .get("detail")
                .and_then(|d| str_field(d, "summary"))
                .unwrap_or("");
            let _ = writeln!(
                out,
                "<div class=\"node-card\"><strong>{}</strong><p>{}</p></div>",
                escape_html(label),
                escape_html(summary)
            );
        }
        out.push_str("</div>\n");
    }
}

fn write_architecture_diagram(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    let nodes = array_field(block, "nodes");
    let edges = array_field(block, "edges");
    write_node_edge_svg(out, nodes, edges);
    if !nodes.is_empty() {
        out.push_str("<div class=\"node-cards\">\n");
        for node in nodes {
            write_arch_node_card(out, node);
        }
        out.push_str("</div>\n");
    }
}

fn write_arch_node_card(out: &mut String, node: &Value) {
    let label = str_field(node, "label").unwrap_or("");
    let badge = str_field(node, "badge").unwrap_or("");
    let owner = str_field(node, "owner").unwrap_or("");
    let files = str_field(node, "files").unwrap_or("");
    let invariant = str_field(node, "invariant").unwrap_or("");
    let deps = str_field(node, "deps").unwrap_or("");
    out.push_str("<div class=\"node-card\"><div class=\"card-head\">");
    let _ = write!(out, "<strong>{}</strong>", escape_html(label));
    if !badge.is_empty() {
        let _ = write!(out, "<span class=\"pill\">{}</span>", escape_html(badge));
    }
    out.push_str("</div><dl class=\"mini-dl\">");
    if !owner.is_empty() {
        write_dl_pair(out, "Owner", owner);
    }
    if !files.is_empty() {
        write_dl_pair(out, "Files", files);
    }
    if !invariant.is_empty() {
        write_dl_pair(out, "Invariant", invariant);
    }
    if !deps.is_empty() {
        write_dl_pair(out, "Deps", deps);
    }
    out.push_str("</dl></div>\n");
}

fn write_node_edge_svg(out: &mut String, nodes: &[Value], edges: &[Value]) {
    let mut coords: Vec<(String, i64, i64, i64, i64, &Value)> = Vec::with_capacity(nodes.len());
    let mut max_x: i64 = 780;
    let mut max_y: i64 = 120;
    for (idx, node) in nodes.iter().enumerate() {
        let idx_i64 = i64::try_from(idx).unwrap_or(0);
        let col = idx_i64 % 3;
        let row = idx_i64 / 3;
        let x = int_field(node, "x").unwrap_or(16 + col * 260);
        let y = int_field(node, "y").unwrap_or(16 + row * 96);
        let w = int_field(node, "w").unwrap_or(210).clamp(110, 320);
        let h = int_field(node, "h").unwrap_or(68).clamp(48, 140);
        max_x = max_x.max(x.saturating_add(w).saturating_add(24));
        max_y = max_y.max(y.saturating_add(h).saturating_add(24));
        let id = str_field(node, "id").unwrap_or("").to_owned();
        coords.push((id, x, y, w, h, node));
    }
    let _ = writeln!(
        out,
        "<div class=\"svg-wrap\"><svg viewBox=\"0 0 {max_x} {max_y}\" role=\"img\" aria-label=\"Diagram\" xmlns=\"http://www.w3.org/2000/svg\">"
    );
    out.push_str("<defs><marker id=\"arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"6\" markerHeight=\"6\" orient=\"auto-start-reverse\"><path d=\"M 0 1 L 10 5 L 0 9 z\" fill=\"currentColor\" /></marker></defs>");
    for edge in edges {
        let from_id = str_field(edge, "from").unwrap_or("");
        let to_id = str_field(edge, "to").unwrap_or("");
        let Some((_, x1, y1, w1, h1, _)) = coords.iter().find(|c| c.0 == from_id) else {
            continue;
        };
        let Some((_, x2, y2, w2, h2, _)) = coords.iter().find(|c| c.0 == to_id) else {
            continue;
        };
        let sx = x1 + w1 / 2;
        let sy = y1 + h1 / 2;
        let tx = x2 + w2 / 2;
        let ty = y2 + h2 / 2;
        let _ = writeln!(
            out,
            "<line x1=\"{sx}\" y1=\"{sy}\" x2=\"{tx}\" y2=\"{ty}\" class=\"svg-edge\" marker-end=\"url(#arrow)\" />"
        );
        if let Some(label) = str_field(edge, "label") {
            let mx = i64::midpoint(sx, tx);
            let my = i64::midpoint(sy, ty) - 6;
            let _ = writeln!(
                out,
                "<text x=\"{mx}\" y=\"{my}\" text-anchor=\"middle\" class=\"svg-edge-label\">{}</text>",
                escape_html(label)
            );
        }
    }
    for (_, x, y, w, h, node) in &coords {
        let tone = safe_css_token(
            str_field(node, "tone")
                .or_else(|| str_field(node, "status"))
                .unwrap_or("info"),
        );
        let label = str_field(node, "label").unwrap_or("");
        let sublabel = str_field(node, "sublabel").unwrap_or("");
        let _ = writeln!(
            out,
            "<g class=\"svg-node tone-{tone}\"><rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"8\" /><text x=\"{}\" y=\"{}\" class=\"svg-node-title\">{}</text><text x=\"{}\" y=\"{}\" class=\"svg-node-sub\">{}</text></g>",
            x + 12,
            y + 28,
            escape_html(label),
            x + 12,
            y + 48,
            escape_html(sublabel),
        );
    }
    out.push_str("</svg></div>\n");
}

fn write_benchmark_compare(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"bench-list\">\n");
    for item in array_field(block, "items") {
        let label = str_field(item, "label").unwrap_or("");
        let before_val = item.get("before").and_then(Value::as_f64);
        let after_val = item.get("after").and_then(Value::as_f64);
        let max_v = before_val
            .unwrap_or(0.0)
            .max(after_val.unwrap_or(0.0))
            .max(1.0);
        let before_pct = item
            .get("beforePct")
            .and_then(Value::as_f64)
            .or_else(|| before_val.map(|v| (v / max_v) * 100.0))
            .unwrap_or(100.0)
            .clamp(0.0, 100.0);
        let after_pct = item
            .get("afterPct")
            .and_then(Value::as_f64)
            .or_else(|| after_val.map(|v| (v / max_v) * 100.0))
            .unwrap_or(50.0)
            .clamp(0.0, 100.0);
        let unit = str_field(item, "unit").unwrap_or("");
        let before_label = str_field(item, "beforeLabel")
            .map_or_else(|| format_metric_num(before_val, unit), ToOwned::to_owned);
        let after_label = str_field(item, "afterLabel")
            .map_or_else(|| format_metric_num(after_val, unit), ToOwned::to_owned);
        let delta = str_field(item, "delta").unwrap_or("");
        let tone = safe_css_token(str_field(item, "tone").unwrap_or("good"));
        let _ = writeln!(
            out,
            "<div class=\"bench-item\"><div class=\"bench-head\"><strong>{}</strong><span class=\"pill tone-{tone}\">{}</span></div>\
             <div class=\"bar-row\"><span class=\"bar-tag\">Before</span><div class=\"bar-track\"><div class=\"bar-fill bar-before\" style=\"width:{before_pct:.1}%\"></div></div><span class=\"bar-val\">{}</span></div>\
             <div class=\"bar-row\"><span class=\"bar-tag\">After</span><div class=\"bar-track\"><div class=\"bar-fill bar-after tone-{tone}\" style=\"width:{after_pct:.1}%\"></div></div><span class=\"bar-val\">{}</span></div></div>",
            escape_html(label),
            escape_html(delta),
            escape_html(&before_label),
            escape_html(&after_label),
        );
    }
    out.push_str("</div>\n");
}

fn format_metric_num(val: Option<f64>, unit: &str) -> String {
    match val {
        Some(n) if unit.is_empty() => format!("{n}"),
        Some(n) => format!("{n} {unit}"),
        None => String::new(),
    }
}

fn write_option_matrix(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"option-grid\">\n");
    for opt in array_field(block, "options") {
        let label = str_field(opt, "label").unwrap_or("");
        let subtitle = str_field(opt, "subtitle").unwrap_or("");
        let recommended = opt
            .get("recommended")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rec_class = if recommended {
            " option-recommended"
        } else {
            ""
        };
        let _ = write!(
            out,
            "<div class=\"option-card{rec_class}\"><div class=\"card-head\"><strong>{}</strong>",
            escape_html(label)
        );
        if let Some(badge) = str_field(opt, "badge") {
            let _ = write!(out, "<span class=\"pill\">{}</span>", escape_html(badge));
        }
        out.push_str("</div>");
        if !subtitle.is_empty() {
            let _ = writeln!(out, "<p class=\"muted\">{}</p>", escape_html(subtitle));
        }
        write_option_scores(out, opt);
        write_string_list(out, "Pros", array_field(opt, "pros"), "opt-pro");
        write_string_list(out, "Cons", array_field(opt, "cons"), "opt-con");
        out.push_str("</div>\n");
    }
    out.push_str("</div>\n");
}

fn write_option_scores(out: &mut String, opt: &Value) {
    match opt.get("scores") {
        Some(Value::Object(map)) if !map.is_empty() => {
            out.push_str("<dl class=\"mini-dl\">");
            for (k, v) in map {
                let txt = str_field(v, "text").or_else(|| v.as_str()).unwrap_or("");
                write_dl_pair(out, k, txt);
            }
            out.push_str("</dl>");
        }
        Some(Value::Array(items)) if !items.is_empty() => {
            out.push_str("<dl class=\"mini-dl\">");
            for item in items {
                let k = str_field(item, "k").unwrap_or("");
                let v = str_field(item, "v").unwrap_or("");
                write_dl_pair(out, k, v);
            }
            out.push_str("</dl>");
        }
        _ => {}
    }
}

fn write_string_list(out: &mut String, heading: &str, items: &[Value], class_name: &str) {
    if items.is_empty() {
        return;
    }
    let _ = write!(
        out,
        "<div class=\"{class_name}\"><strong>{}:</strong><ul>",
        escape_html(heading)
    );
    for item in items {
        if let Some(text) = item.as_str() {
            let _ = write!(out, "<li>{}</li>", escape_html(text));
        }
    }
    out.push_str("</ul></div>");
}

fn write_before_after(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"split-grid\">\n");
    for side_key in ["before", "after"] {
        if let Some(side) = block.get(side_key) {
            write_before_after_side(out, side_key, side);
        }
    }
    out.push_str("</div>\n");
    write_string_list(out, "Highlights", array_field(block, "highlights"), "muted");
}

fn write_before_after_side(out: &mut String, fallback: &str, side: &Value) {
    let label = str_field(side, "label").unwrap_or(fallback);
    let _ = writeln!(
        out,
        "<div class=\"side-card\"><h3>{}</h3>",
        escape_html(label)
    );
    if let Some(heading) = str_field(side, "heading") {
        let _ = writeln!(out, "<p><strong>{}</strong></p>", escape_html(heading));
    }
    if let Some(text) = str_field(side, "text") {
        let _ = writeln!(out, "<p>{}</p>", escape_html(text));
    }
    if let Some(file_id) = str_field(side, "fileId") {
        let alt = str_field(side, "alt").unwrap_or(file_id);
        let _ = writeln!(
            out,
            "<p class=\"mono\">Catalog Screenshot: {} ({})</p>",
            escape_html(file_id),
            escape_html(alt)
        );
    }
    let fields = array_field(side, "fields");
    if !fields.is_empty() {
        out.push_str("<dl class=\"mini-dl\">");
        for f in fields {
            write_dl_pair(
                out,
                str_field(f, "key").unwrap_or(""),
                str_field(f, "value").unwrap_or(""),
            );
        }
        out.push_str("</dl>");
    }
    let rows = array_field(side, "rows");
    if !rows.is_empty() {
        out.push_str("<dl class=\"mini-dl\">");
        for r in rows {
            write_dl_pair(
                out,
                str_field(r, "label").unwrap_or(""),
                str_field(r, "value").unwrap_or(""),
            );
        }
        out.push_str("</dl>");
    }
    out.push_str("</div>\n");
}

fn write_step_timeline(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<ol class=\"timeline\">\n");
    for step in array_field(block, "steps") {
        let label = str_field(step, "label").unwrap_or("");
        let detail = str_field(step, "detail").unwrap_or("");
        let status = safe_css_token(str_field(step, "status").unwrap_or("pending"));
        let _ = writeln!(
            out,
            "<li class=\"step-item status-{status}\"><strong>{}</strong> <span class=\"pill\">{status}</span><p>{}</p></li>",
            escape_html(label),
            escape_html(detail)
        );
    }
    out.push_str("</ol>\n");
}

fn write_risk_list(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"stack-list\">\n");
    for risk in array_field(block, "items") {
        let title = str_field(risk, "title").unwrap_or("");
        let sev = safe_css_token(str_field(risk, "severity").unwrap_or("medium"));
        let rev = str_field(risk, "reversibility").unwrap_or("");
        let mitigation = str_field(risk, "mitigation").unwrap_or("");
        let _ = writeln!(
            out,
            "<div class=\"risk-item\"><div class=\"card-head\"><strong>{}</strong><span class=\"pill sev-{sev}\">{sev}</span><span class=\"pill\">{}</span></div><p>{}</p></div>",
            escape_html(title),
            escape_html(rev),
            escape_html(mitigation)
        );
    }
    out.push_str("</div>\n");
}

fn write_phase_roadmap(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"stack-list\">\n");
    let phases = if array_field(block, "phases").is_empty() {
        array_field(block, "items")
    } else {
        array_field(block, "phases")
    };
    for (i, phase) in phases.iter().enumerate() {
        let num = int_field(phase, "num")
            .or_else(|| int_field(phase, "phase"))
            .unwrap_or_else(|| i64::try_from(i + 1).unwrap_or(1));
        let title = str_field(phase, "title").unwrap_or("");
        let status = str_field(phase, "status").unwrap_or("planned");
        let risk = str_field(phase, "risk").unwrap_or("low");
        let summary = str_field(phase, "summary").unwrap_or("");
        let gate = str_field(phase, "gate")
            .or_else(|| str_field(phase, "verificationGate"))
            .unwrap_or("");
        let files = if array_field(phase, "files").is_empty() {
            array_field(phase, "ownedFiles")
        } else {
            array_field(phase, "files")
        };
        let _ = write!(
            out,
            "<div class=\"phase-card\"><div class=\"card-head\"><span class=\"pill pill-id\">Phase {num}</span><strong>{}</strong><span class=\"pill\">{}</span><span class=\"pill\">risk: {}</span></div>",
            escape_html(title),
            escape_html(status),
            escape_html(risk),
        );
        if !summary.is_empty() {
            let _ = writeln!(out, "<p>{}</p>", escape_html(summary));
        }
        if !files.is_empty() {
            let names: Vec<&str> = files.iter().filter_map(Value::as_str).collect();
            let _ = writeln!(
                out,
                "<p class=\"mono\">Files: {}</p>",
                escape_html(&names.join(", "))
            );
        }
        if !gate.is_empty() {
            let _ = writeln!(
                out,
                "<p class=\"muted\"><strong>Verification gate:</strong> {}</p>",
                escape_html(gate)
            );
        }
        out.push_str("</div>\n");
    }
    out.push_str("</div>\n");
}

fn write_evidence_drawer(out: &mut String, block: &Value) {
    let title = str_field(block, "title").unwrap_or("Supporting Evidence");
    let summary = str_field(block, "summary").unwrap_or("");
    let open_attr = if block
        .get("defaultOpen")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        " open"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "<details class=\"evidence-drawer\"{open_attr}><summary><strong>{}</strong> <span class=\"muted\">{}</span></summary><div class=\"evidence-body\">",
        escape_html(title),
        escape_html(summary)
    );
    for item in array_field(block, "items") {
        let item_title = str_field(item, "title").unwrap_or("");
        if !item_title.is_empty() {
            let _ = writeln!(out, "<h4>{}</h4>", escape_html(item_title));
        }
        if let Some(content) = str_field(item, "content").or_else(|| str_field(item, "text")) {
            let _ = writeln!(out, "<pre><code>{}</code></pre>", escape_html(content));
        }
        let pairs = array_field(item, "pairs");
        if !pairs.is_empty() {
            out.push_str("<dl class=\"mini-dl\">");
            for p in pairs {
                write_dl_pair(
                    out,
                    str_field(p, "key").unwrap_or(""),
                    str_field(p, "value").unwrap_or(""),
                );
            }
            out.push_str("</dl>");
        }
        let refs = array_field(item, "items");
        if !refs.is_empty() {
            out.push_str("<ul>");
            for r in refs {
                let rf = str_field(r, "ref").unwrap_or("");
                let lbl = str_field(r, "label").unwrap_or("");
                let _ = writeln!(
                    out,
                    "<li><code>{}</code> {}</li>",
                    escape_html(rf),
                    escape_html(lbl)
                );
            }
            out.push_str("</ul>");
        }
    }
    out.push_str("</div></details>\n");
}

fn write_file_ref(out: &mut String, block: &Value) {
    let file_id = str_field(block, "fileId").unwrap_or("");
    let label = str_field(block, "label").unwrap_or(file_id);
    let caption = str_field(block, "caption").unwrap_or("");
    let _ = writeln!(
        out,
        "<div class=\"file-ref\"><strong>{}</strong> <code class=\"mono\">{}</code><p class=\"muted\">{}</p></div>",
        escape_html(label),
        escape_html(file_id),
        escape_html(caption)
    );
}

fn write_screenshot_compare(out: &mut String, block: &Value) {
    if let Some(title) = str_field(block, "title") {
        let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    }
    out.push_str("<div class=\"split-grid\">");
    for side_key in ["before", "after"] {
        if let Some(side) = block.get(side_key) {
            let label = str_field(side, "label").unwrap_or(side_key);
            let file_id = str_field(side, "fileId").unwrap_or("");
            let _ = writeln!(
                out,
                "<div class=\"side-card\"><h3>{}</h3><p class=\"mono\">{}</p></div>",
                escape_html(label),
                escape_html(file_id)
            );
        }
    }
    out.push_str("</div>");
    if let Some(note) = str_field(block, "note") {
        let _ = writeln!(out, "<p class=\"muted\">{}</p>", escape_html(note));
    }
}

fn write_finding_cards_section(out: &mut String, title: &str, findings: &[FindingHtmlInput<'_>]) {
    out.push_str("<section class=\"block-card block-FindingCards\">\n");
    write_finding_cards_inner(out, title, findings);
    out.push_str("</section>\n");
}

fn write_finding_cards_inner(out: &mut String, title: &str, findings: &[FindingHtmlInput<'_>]) {
    let _ = writeln!(out, "<h2>{}</h2>", escape_html(title));
    if findings.is_empty() {
        out.push_str("<p class=\"muted\">No structured findings recorded yet.</p>\n");
        return;
    }
    out.push_str("<div class=\"stack-list\">\n");
    for f in findings {
        let sev = safe_css_token(f.severity);
        let status = safe_css_token(f.status);
        let _ = write!(
            out,
            "<article class=\"finding-card\"><div class=\"card-head\"><span class=\"pill pill-id\">{}</span><span class=\"pill sev-{sev}\">{}</span><span class=\"pill status-{status}\">{}</span><strong>{}</strong></div>",
            escape_html(f.code),
            escape_html(f.severity),
            escape_html(f.status),
            escape_html(f.title),
        );
        if !f.evidence.is_empty() {
            let _ = writeln!(
                out,
                "<p><strong>Evidence:</strong> {}</p>",
                escape_html(f.evidence)
            );
        }
        if !f.proposed_fix.is_empty() {
            let _ = writeln!(
                out,
                "<p><strong>Proposed fix:</strong> {}</p>",
                escape_html(f.proposed_fix)
            );
        }
        write_finding_links(out, f);
        out.push_str("</article>\n");
    }
    out.push_str("</div>\n");
}

fn write_finding_links(out: &mut String, f: &FindingHtmlInput<'_>) {
    if f.linked_task_id.is_empty() && f.linked_pr.is_none() && f.linked_question_ref.is_empty() {
        return;
    }
    out.push_str("<div class=\"pill-row\">");
    if !f.linked_task_id.is_empty() {
        let _ = write!(
            out,
            "<span class=\"pill mono\">Task: {}</span>",
            escape_html(f.linked_task_id)
        );
    }
    if let Some(pr) = f.linked_pr {
        let _ = write!(out, "<span class=\"pill mono\">PR #{pr}</span>");
    }
    if !f.linked_question_ref.is_empty() {
        let _ = write!(
            out,
            "<span class=\"pill mono\">OQ: {}</span>",
            escape_html(f.linked_question_ref)
        );
    }
    out.push_str("</div>");
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn int_field(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

fn array_field<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn safe_css_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "neutral".to_owned()
    } else {
        cleaned
    }
}

const BASE_STYLESHEET: &str = r#"
:root { --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; --mono: "SFMono-Regular", Menlo, Consolas, monospace; --attention: #c47a13; --attention-soft: #fdf4e4; --attention-ink: #8a5108; --exception: #cf3d2e; --exception-soft: #fdeeed; --exception-ink: #9d2419; --progress: #1b8c6b; --progress-soft: #e7f6f1; --progress-ink: #11664d; --blocked: #6a52c8; --blocked-soft: #f2eefc; --blocked-ink: #4e37a8; }
[data-theme="studio"] { color-scheme: light; --canvas: #eff1f5; --bg: #ffffff; --fg: #191e2b; --muted: #586276; --brand: #384dba; --border: #dce0ea; --code-bg: #f4f6fa; --bar-before: #cbd2e1; }
[data-theme="midnight"] { color-scheme: dark; --canvas: #0e1018; --bg: #1b1e2c; --fg: #f0f2fe; --muted: #b0b6cb; --brand: #b2a0ff; --border: #31374d; --code-bg: #131623; --bar-before: #3b425c; --attention: #ffbc60; --attention-soft: #2e2519; --attention-ink: #ffce86; --exception: #ff787f; --exception-soft: #311c22; --exception-ink: #ffaba5; --progress: #4ddbb3; --progress-soft: #172e2a; --progress-ink: #78edc5; --blocked: #c5a9ff; --blocked-soft: #26213b; --blocked-ink: #dac6ff; }
*, *::before, *::after { box-sizing: border-box; }
body { margin: 0; font-family: var(--sans); font-size: 14px; line-height: 1.5; background: var(--canvas); color: var(--fg); }
.doc-shell { max-width: 960px; margin: 0 auto; padding: 28px 20px 56px; display: flex; flex-direction: column; gap: 18px; }
.brief-card, .passport-card, .block-card { background: var(--bg); border: 1px solid var(--border); border-radius: 12px; padding: 20px 22px; }
h1 { margin: 10px 0 8px; font-size: 24px; line-height: 1.25; }
h2 { margin: 0 0 12px; font-size: 16px; }
h3, h4 { margin: 0 0 8px; font-size: 14px; }
p { margin: 6px 0; }
.muted { color: var(--muted); font-size: 13px; }
.mono, code { font-family: var(--mono); font-size: 12.5px; }
.pill-row, .card-head { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.pill { display: inline-flex; padding: 2px 9px; border-radius: 999px; font-size: 11.5px; font-weight: 600; border: 1px solid var(--border); background: var(--code-bg); }
.pill-id { font-family: var(--mono); color: var(--brand); }
.sev-critical { background: var(--exception-soft); color: var(--exception-ink); border-color: var(--exception); }
.sev-high { background: var(--attention-soft); color: var(--attention-ink); border-color: var(--attention); }
.sev-medium { background: var(--blocked-soft); color: var(--blocked-ink); border-color: var(--blocked); }
.sev-low, .sev-info { background: var(--code-bg); color: var(--muted); }
.exec-summary { font-size: 15px; margin: 10px 0; }
.rec-box { border-left: 3px solid var(--brand); background: var(--code-bg); padding: 10px 14px; border-radius: 8px; margin-top: 10px; }
.rec-label { font-size: 11px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.05em; color: var(--brand); }
.passport-grid, .mini-dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 10px 16px; margin: 0; }
.kv-item dt { font-size: 11px; text-transform: uppercase; color: var(--muted); font-weight: 600; }
.kv-item dd { margin: 2px 0 0; font-size: 13px; overflow-wrap: anywhere; }
.metric-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(160px, 1fr)); gap: 12px; }
.metric-tile { border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px; background: var(--code-bg); }
.metric-label { font-size: 11.5px; color: var(--muted); }
.metric-value { font-size: 20px; font-weight: 700; font-variant-numeric: tabular-nums; margin: 4px 0; }
.metric-tile.tone-good .metric-value { color: var(--progress-ink); }
.metric-tile.tone-warn .metric-value { color: var(--attention-ink); }
.metric-tile.tone-risk .metric-value { color: var(--exception-ink); }
.callout { border: 1px solid var(--border); border-left-width: 4px; border-radius: 8px; padding: 12px 14px; }
.callout.tone-good { border-left-color: var(--progress); background: var(--progress-soft); }
.callout.tone-warn { border-left-color: var(--attention); background: var(--attention-soft); }
.callout.tone-risk { border-left-color: var(--exception); background: var(--exception-soft); }
.callout.tone-info { border-left-color: var(--brand); background: var(--code-bg); }
.svg-wrap { border: 1px solid var(--border); border-radius: 10px; background: var(--code-bg); padding: 12px; overflow-x: auto; }
.svg-wrap svg { width: 100%; height: auto; display: block; color: var(--muted); }
.svg-edge { stroke: var(--muted); stroke-width: 1.5; }
.svg-edge-label { font-size: 11px; fill: var(--muted); font-family: var(--sans); }
.svg-node rect { fill: var(--bg); stroke: var(--brand); stroke-width: 1.5; }
.svg-node-title { font-size: 13px; font-weight: 600; fill: var(--fg); font-family: var(--sans); }
.svg-node-sub { font-size: 11px; fill: var(--muted); font-family: var(--sans); }
.node-cards, .option-grid, .split-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(250px, 1fr)); gap: 12px; margin-top: 12px; }
.node-card, .option-card, .side-card, .phase-card, .finding-card, .risk-item, .bench-item { border: 1px solid var(--border); border-radius: 10px; padding: 12px 14px; background: var(--bg); }
.option-recommended { border-color: var(--brand); box-shadow: inset 0 0 0 1px var(--brand); }
.bench-list, .stack-list { display: flex; flex-direction: column; gap: 10px; }
.bench-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; }
.bar-row { display: grid; grid-template-columns: 56px 1fr 90px; gap: 10px; align-items: center; margin: 4px 0; }
.bar-tag { font-size: 11.5px; color: var(--muted); }
.bar-track { height: 10px; border-radius: 999px; background: var(--code-bg); overflow: hidden; }
.bar-fill { height: 100%; border-radius: 999px; }
.bar-before { background: var(--bar-before); }
.bar-after { background: var(--progress); }
.bar-val { font-family: var(--mono); font-size: 12px; text-align: right; font-variant-numeric: tabular-nums; }
.timeline { margin: 0; padding-left: 20px; display: flex; flex-direction: column; gap: 10px; }
.evidence-drawer summary { cursor: pointer; padding: 4px 0; }
.evidence-body { margin-top: 10px; }
pre { background: var(--code-bg); border: 1px solid var(--border); border-radius: 8px; padding: 12px; overflow-x: auto; font-size: 12px; }
.doc-foot { text-align: center; color: var(--muted); font-size: 12px; padding-top: 8px; }
@media print { body { background: #fff; color: #000; } .brief-card, .passport-card, .block-card { break-inside: avoid; border-color: #ccc; } }
"#;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample_study() -> StudyHtmlInput<'static> {
        StudyHtmlInput {
            id: "AUD-001",
            project: "acme/demo",
            kind: "audit",
            domain: "ci",
            status: "ready_for_review",
            title: "CI Footprint <script>alert(1)</script>",
            executive_summary: "Cuts p95 PR time by 61% & saves 43m/PR.",
            recommendation: "Ship C1 + C2 in W1642.",
            owner_request: "Audit backend CI latency",
            assigned_worker: "WCI1",
            reviewer: "main",
            artifact_path: "reports/studies/AUD-001/report.md",
            superseded_by: "",
            linked_tasks: &[],
            linked_prs: &[],
            linked_issues: &[],
            linked_adrs: &[],
            linked_questions: &[],
            created_at: 1_765_000_000,
            updated_at: 1_765_000_100,
            reviewed_at: None,
        }
    }

    #[test]
    fn renders_deterministic_xss_safe_zero_script_html_in_both_themes() {
        let study = sample_study();
        let findings = [FindingHtmlInput {
            code: "C1",
            severity: "critical",
            title: "Cold migrations <img src=x onerror=alert(1)>",
            evidence: "Runs on 6 shards",
            proposed_fix: "Use template DB",
            status: "open",
            linked_task_id: "",
            linked_pr: None,
            linked_question_ref: "",
        }];
        let visual = json!({
            "schema": "coord.study_visual.v1",
            "blocks": [
                {
                    "type": "MetricStrip",
                    "items": [
                        { "label": "p95", "value": "7m", "tone": "good" },
                        { "label": "Delta", "value": "-61%", "tone": "good" }
                    ]
                },
                {
                    "type": "BenchmarkCompare",
                    "title": "Measured CI",
                    "items": [{ "label": "Wall clock", "before": 1120, "after": 435, "delta": "-61%" }]
                },
                {
                    "type": "ArchitectureDiagram",
                    "title": "Flow",
                    "nodes": [
                        { "id": "a", "label": "A", "owner": "x" },
                        { "id": "b", "label": "B", "owner": "y" }
                    ],
                    "edges": [{ "from": "a", "to": "b", "label": "tx" }]
                },
                {
                    "type": "PhaseRoadmap",
                    "phases": [{ "num": 1, "title": "Slice 1", "files": ["a.rs"], "gate": "cargo test" }]
                },
                {
                    "type": "FindingCards",
                    "title": "Findings"
                },
                {
                    "type": "EvidenceDrawer",
                    "title": "Logs",
                    "items": [{ "kind": "code", "language": "text", "content": "<script>bad()</script>" }]
                }
            ]
        });

        let doc1 = render_study_document(&study, Some(&visual), &findings, StudyHtmlTheme::Studio);
        let doc2 = render_study_document(&study, Some(&visual), &findings, StudyHtmlTheme::Studio);
        assert_eq!(
            doc1, doc2,
            "HTML rendering and digest must be deterministic"
        );
        assert_eq!(doc1.digest.len(), 64);
        assert!(doc1.html.contains("data-theme=\"studio\""));
        assert!(!doc1.html.contains("<script>"), "zero script tags allowed");
        assert!(doc1.html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(doc1.html.contains("<svg "));
        assert!(doc1.html.contains("<details class=\"evidence-drawer\">"));

        let dark =
            render_study_document(&study, Some(&visual), &findings, StudyHtmlTheme::Midnight);
        assert!(dark.html.contains("data-theme=\"midnight\""));
        assert_ne!(dark.digest, doc1.digest);
    }
}
