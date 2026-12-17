//! Bounded, 30s-cached scanner and safe reader for feature artifact files
//! (`GET /api/files` and `GET /api/files/{id}`).
//!
//! Mirrors `adapters/artifacts.mjs` and `scripts/owner.mjs`: scans `COORD_REPORTS`,
//! `COORD_HANDOFF`, and `COORD_BRIEFS` with strict extension allowlists, bounded entry
//! and byte limits, symlink/hardlink/traversal rejection, `O_NOFOLLOW` reads on Unix,
//! and SHA-256 verification for owner-approved previews.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;

pub(crate) const ARTIFACT_CSP: &str = "default-src 'none'; sandbox; frame-ancestors 'none'";

const CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_ARTIFACT_BYTES: u64 = 12 * 1024 * 1024;
const MAX_OWNER_QUESTIONS_BYTES: u64 = 6 * 1024 * 1024;
const MAX_MARKDOWN_BYTES: u64 = 192 * 1024;
const MAX_METADATA_BUDGET: usize = 32 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = 12_000;
const MAX_SCAN_DEPTH: usize = 7;
const MAX_FOUND_ITEMS: usize = 4_800;
const MAX_RETURNED_ITEMS: usize = 1_800;
const MAX_REL_PATH_LEN: usize = 380;
const MAX_QUESTIONS_ITEMS: usize = 2_500;
const MAX_QUESTION_IMGS: usize = 24;
const MAX_BODY_SCAN_CHARS: usize = 16_000;
const MAX_MARKDOWN_LINE_LEN: usize = 12_000;
const MAX_REFS_BASE: usize = 12;
const MAX_REFS_LINKED: usize = 16;

#[cfg(target_os = "macos")]
const UNIX_OPEN_FLAGS: i32 = 0x0100 | 0x0004;
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
const UNIX_OPEN_FLAGS: i32 = 0o400_000 | 0o4000;
#[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
const UNIX_OPEN_FLAGS: i32 = 0o100_000 | 0o4000;
#[cfg(all(
    unix,
    not(target_os = "macos"),
    not(all(
        target_os = "linux",
        any(
            target_arch = "x86_64",
            target_arch = "x86",
            target_arch = "aarch64",
            target_arch = "arm"
        )
    ))
))]
const UNIX_OPEN_FLAGS: i32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
enum SourceKind {
    Briefs,
    Handoff,
    Reports,
}

impl SourceKind {
    const ALL: [Self; 3] = [Self::Briefs, Self::Handoff, Self::Reports];

    fn as_str(self) -> &'static str {
        match self {
            Self::Briefs => "briefs",
            Self::Handoff => "handoff",
            Self::Reports => "reports",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
enum PathPolicy {
    Standard,
    AllowOwnerQuestions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
enum Linkage {
    Scanned,
    Linked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
enum ScanOutcome {
    Complete,
    Truncated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
enum ArtifactKind {
    Html,
    Image,
}

impl ArtifactKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Image => "image",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ArtifactConfig {
    pub(crate) reports: Option<String>,
    pub(crate) handoff: Option<String>,
    pub(crate) briefs: Option<String>,
}

impl ArtifactConfig {
    pub(crate) fn from_env() -> Self {
        Self {
            reports: non_empty_env("COORD_REPORTS"),
            handoff: non_empty_env("COORD_HANDOFF"),
            briefs: non_empty_env("COORD_BRIEFS"),
        }
    }

    fn is_empty(&self) -> bool {
        self.reports.is_none() && self.handoff.is_none() && self.briefs.is_none()
    }

    fn raw_path(&self, source: SourceKind) -> Option<&str> {
        match source {
            SourceKind::Reports => self.reports.as_deref(),
            SourceKind::Handoff => self.handoff.as_deref(),
            SourceKind::Briefs => self.briefs.as_deref(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactFile {
    pub(crate) data: Vec<u8>,
    pub(crate) content_type: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ArtifactRoots {
    #[serde(skip_serializing_if = "Option::is_none")]
    reports: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ArtifactCatalogView {
    pub(crate) items: Vec<ArtifactItem>,
    pub(crate) warnings: Vec<String>,
    pub(crate) roots: ArtifactRoots,
    pub(crate) references: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ArtifactItem {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) kind: &'static str,
    pub(crate) title: String,
    pub(crate) group: String,
    pub(crate) refs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) caption: Option<String>,
    pub(crate) approved: bool,
    pub(crate) updated: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) missing: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileFingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_ms: i128,
    updated_ms: u64,
}

#[derive(Debug, Clone)]
struct IndexedFile {
    root: PathBuf,
    rel_path: String,
    fingerprint: FileFingerprint,
    content_type: &'static str,
    approved_sha: Option<String>,
}

#[derive(Debug)]
struct CachedCatalog {
    config: ArtifactConfig,
    expires_at: Instant,
    view: ArtifactCatalogView,
    files: BTreeMap<String, IndexedFile>,
}

#[derive(Debug)]
pub(crate) struct ArtifactStore {
    fixed_config: Option<ArtifactConfig>,
    ttl: Duration,
    cache: Mutex<Option<CachedCatalog>>,
}

impl ArtifactStore {
    pub(crate) fn from_env() -> Self {
        Self {
            fixed_config: None,
            ttl: CACHE_TTL,
            cache: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_config(config: ArtifactConfig, ttl: Duration) -> Self {
        Self {
            fixed_config: Some(config),
            ttl,
            cache: Mutex::new(None),
        }
    }

    pub(crate) async fn list(&self) -> Option<ArtifactCatalogView> {
        let config = self
            .fixed_config
            .clone()
            .unwrap_or_else(ArtifactConfig::from_env);
        let mut guard = self.cache.lock().await;
        if config.is_empty() {
            *guard = None;
            return None;
        }
        let catalog = ensure_cached(&mut guard, config, self.ttl);
        Some(catalog.view.clone())
    }

    pub(crate) async fn read(&self, id: &str) -> Option<ArtifactFile> {
        if !is_lower_hex_64(id) {
            return None;
        }
        let config = self
            .fixed_config
            .clone()
            .unwrap_or_else(ArtifactConfig::from_env);
        let entry = {
            let mut guard = self.cache.lock().await;
            if config.is_empty() {
                *guard = None;
                return None;
            }
            let catalog = ensure_cached(&mut guard, config, self.ttl);
            catalog.files.get(id).cloned()
        }?;
        let data = read_verified_file(
            &entry.root,
            &entry.rel_path,
            MAX_ARTIFACT_BYTES,
            Some(entry.fingerprint),
            PathPolicy::Standard,
        )?;
        if let Some(expected_sha) = entry.approved_sha.as_deref()
            && sha256_hex(&data) != expected_sha
        {
            return None;
        }
        Some(ArtifactFile {
            data,
            content_type: entry.content_type,
        })
    }
}

fn ensure_cached(
    slot: &mut Option<CachedCatalog>,
    config: ArtifactConfig,
    ttl: Duration,
) -> &CachedCatalog {
    let needs_refresh = match slot.as_ref() {
        Some(cached) => cached.config != config || Instant::now() >= cached.expires_at,
        None => true,
    };
    if needs_refresh {
        let built = build_index(&config);
        *slot = Some(CachedCatalog {
            config,
            expires_at: Instant::now() + ttl,
            view: built.view,
            files: built.files,
        });
    }
    slot.as_ref().expect("cache slot populated above")
}

struct BuiltIndex {
    view: ArtifactCatalogView,
    files: BTreeMap<String, IndexedFile>,
}

struct FoundEntry {
    item: ArtifactItem,
    source: SourceKind,
    rel_path: String,
    fingerprint: Option<FileFingerprint>,
    content_type: &'static str,
    linkage: Linkage,
    approved_sha: Option<String>,
}

#[derive(Default)]
struct LinkDetail {
    refs: Vec<String>,
    group: Option<String>,
    caption: Option<String>,
    answer: Option<String>,
    sha: Option<String>,
    linkage: Option<Linkage>,
}

struct IndexBuilder {
    config: ArtifactConfig,
    roots: BTreeMap<SourceKind, PathBuf>,
    found: BTreeMap<String, FoundEntry>,
    warnings: BTreeSet<String>,
    metadata_budget: usize,
    task_prefix: String,
    issue_prefix: String,
}

fn build_index(config: &ArtifactConfig) -> BuiltIndex {
    let mut builder = IndexBuilder::new(config.clone());
    builder.resolve_roots();
    builder.scan_owner_questions();
    builder.scan_all_sources();
    builder.group_approved_handoff_images();
    builder.finish()
}

impl IndexBuilder {
    fn new(config: ArtifactConfig) -> Self {
        Self {
            config,
            roots: BTreeMap::new(),
            found: BTreeMap::new(),
            warnings: BTreeSet::new(),
            metadata_budget: MAX_METADATA_BUDGET,
            task_prefix: validated_prefix("COORD_TASK_PREFIX", "W"),
            issue_prefix: validated_prefix("COORD_ISSUE_PREFIX", "ERP-"),
        }
    }

    fn resolve_roots(&mut self) {
        for source in SourceKind::ALL {
            let Some(raw) = self.config.raw_path(source) else {
                continue;
            };
            let path = Path::new(raw);
            let valid = path.is_absolute()
                && fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir());
            if valid && let Ok(real) = fs::canonicalize(path) {
                self.roots.insert(source, real);
            } else {
                self.warnings
                    .insert(format!("Cannot read {} folder.", source.as_str()));
            }
        }
    }

    fn scan_owner_questions(&mut self) {
        let Some(reports_root) = self.roots.get(&SourceKind::Reports).cloned() else {
            return;
        };
        let target = reports_root.join("owner-questions.html");
        if fs::symlink_metadata(&target).is_err() {
            return;
        }
        if self.parse_owner_questions_file(&reports_root).is_err() {
            self.warnings
                .insert("Owner question export unavailable.".to_owned());
        }
    }

    fn parse_owner_questions_file(&mut self, reports_root: &Path) -> Result<(), ()> {
        let bytes = read_verified_file(
            reports_root,
            "owner-questions.html",
            MAX_OWNER_QUESTIONS_BYTES,
            None,
            PathPolicy::AllowOwnerQuestions,
        )
        .ok_or(())?;
        let text = String::from_utf8(bytes).map_err(|_| ())?;
        let raw_json = extract_owner_questions_json(&text).ok_or(())?;
        let items: Vec<Value> = serde_json::from_str(raw_json).map_err(|_| ())?;
        for entry in items.iter().take(MAX_QUESTIONS_ITEMS) {
            self.ingest_owner_question_entry(entry);
        }
        Ok(())
    }

    fn ingest_owner_question_entry(&mut self, entry: &Value) {
        let Some(obj) = entry.as_object() else {
            return;
        };
        let prs = extract_pr_refs(obj.get("prs"));
        let ref_text = value_as_sanitized(obj.get("ref"));
        let title_text = value_as_sanitized(obj.get("title"));
        let thread_text = value_as_sanitized(obj.get("th"));
        let combined = format!("{ref_text} {} {title_text} {thread_text}", prs.join(" "));
        let refs = extract_refs(&combined, &self.task_prefix, &self.issue_prefix);
        let group = first_non_empty([&thread_text, &title_text, &ref_text]);
        let answer = (obj.get("status").and_then(Value::as_str) == Some("answered"))
            .then(|| value_as_sanitized(obj.get("answer")))
            .filter(|s| !s.is_empty());

        if let Some(imgs) = obj.get("imgs").and_then(Value::as_array) {
            for pair in imgs.iter().take(MAX_QUESTION_IMGS) {
                if let Some(arr) = pair.as_array()
                    && let Some(path) = arr.first().and_then(Value::as_str)
                {
                    let caption = arr
                        .get(1)
                        .map(|v| value_as_sanitized(Some(v)))
                        .filter(|s| !s.is_empty());
                    self.add_entry(
                        SourceKind::Reports,
                        path,
                        LinkDetail {
                            refs: refs.clone(),
                            group: group.clone(),
                            caption,
                            answer: answer.clone(),
                            sha: None,
                            linkage: Some(Linkage::Linked),
                        },
                    );
                }
            }
        }
        if let Some(body) = obj.get("body").and_then(Value::as_str) {
            let truncated: String = body.chars().take(MAX_BODY_SCAN_CHARS).collect();
            for rel_html in extract_html_paths(&truncated) {
                self.add_entry(
                    SourceKind::Reports,
                    &rel_html,
                    LinkDetail {
                        refs: refs.clone(),
                        group: group.clone(),
                        caption: None,
                        answer: answer.clone(),
                        sha: None,
                        linkage: Some(Linkage::Linked),
                    },
                );
            }
        }
    }

    fn scan_all_sources(&mut self) {
        for source in SourceKind::ALL {
            let Some(root) = self.roots.get(&source).cloned() else {
                continue;
            };
            let mut visited_files = Vec::new();
            match scan_directory(&root, &mut visited_files) {
                Ok(outcome) => {
                    if outcome == ScanOutcome::Truncated {
                        self.warnings
                            .insert("Directory scan limit reached.".to_owned());
                    }
                    for rel_path in visited_files {
                        self.visit_scanned_file(source, &rel_path);
                    }
                }
                Err(()) => {
                    self.warnings
                        .insert(format!("Could not finish scanning {}.", source.as_str()));
                }
            }
        }
    }

    fn visit_scanned_file(&mut self, source: SourceKind, rel_path: &str) {
        if Path::new(rel_path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            && (rel_path.starts_with("main/") || rel_path.starts_with("flows/"))
        {
            self.scan_markdown(source, rel_path);
        } else if source != SourceKind::Briefs
            && (source == SourceKind::Handoff || is_report_artifact_path(rel_path))
        {
            self.add_entry(source, rel_path, LinkDetail::default());
        }
    }

    fn scan_markdown(&mut self, source: SourceKind, rel_path: &str) {
        if self.metadata_budget == 0 {
            self.warnings
                .insert("Document scan limit reached.".to_owned());
            return;
        }
        let Some(root) = self.roots.get(&source) else {
            return;
        };
        let Some(bytes) = read_verified_file(
            root,
            rel_path,
            MAX_MARKDOWN_BYTES,
            None,
            PathPolicy::Standard,
        ) else {
            return;
        };
        self.metadata_budget = self.metadata_budget.saturating_sub(bytes.len());
        let Ok(content) = String::from_utf8(bytes) else {
            return;
        };
        if !contains_artifact_extension(&content) {
            return;
        }
        let base_name = rel_basename(rel_path);
        let mut header = String::new();
        let mut group = String::new();
        for line in content.lines() {
            if line.len() > MAX_MARKDOWN_LINE_LEN {
                continue;
            }
            if let Some(rest) = line.strip_prefix("# ") {
                rest.clone_into(&mut header);
            }
            if let Some(rest) = line.strip_prefix("## ") {
                rest.clone_into(&mut group);
            }
            let refs = extract_refs(
                &format!("{header} {group} {base_name}"),
                &self.task_prefix,
                &self.issue_prefix,
            );
            let group_label = first_non_empty([&sanitize_text(&group), &sanitize_text(&header)]);
            if source == SourceKind::Briefs
                && let Some((abs_path, sha)) = extract_owner_approval(line)
            {
                let header_group = first_non_empty([&sanitize_text(&header)]);
                self.link_absolute_path(
                    &abs_path,
                    LinkDetail {
                        refs: refs.clone(),
                        group: header_group,
                        caption: None,
                        answer: None,
                        sha: Some(sha),
                        linkage: Some(Linkage::Linked),
                    },
                );
            }
            for (caption_raw, abs_path) in extract_markdown_links(line) {
                let caption = first_non_empty([&sanitize_text(&caption_raw)]);
                self.link_absolute_path(
                    &abs_path,
                    LinkDetail {
                        refs: refs.clone(),
                        group: group_label.clone(),
                        caption,
                        answer: None,
                        sha: None,
                        linkage: Some(Linkage::Linked),
                    },
                );
            }
        }
    }

    fn link_absolute_path(&mut self, abs_path: &str, detail: LinkDetail) {
        let targets: Vec<(SourceKind, PathBuf, Option<String>)> = self
            .roots
            .iter()
            .filter(|&(src, _)| *src != SourceKind::Briefs)
            .map(|(&src, root)| {
                (
                    src,
                    root.clone(),
                    self.config.raw_path(src).map(str::to_owned),
                )
            })
            .collect();
        for (source, real_root, raw_root) in targets {
            let real_prefix = format!("{}/", real_root.to_string_lossy());
            let rel = abs_path.strip_prefix(&real_prefix).or_else(|| {
                let raw = raw_root?;
                let normalized = raw.trim_end_matches('/');
                let raw_prefix = format!("{normalized}/");
                abs_path.strip_prefix(&raw_prefix)
            });
            if let Some(rel_path) = rel {
                self.add_entry(source, rel_path, detail);
                return;
            }
        }
    }

    fn add_entry(&mut self, source: SourceKind, rel_path: &str, detail: LinkDetail) {
        if !is_allowed_rel_path(rel_path, PathPolicy::Standard) {
            return;
        }
        let Some(root) = self.roots.get(&source).cloned() else {
            return;
        };
        let Some((content_type, kind)) = content_type_for_path(rel_path) else {
            return;
        };
        let is_linked = detail.linkage == Some(Linkage::Linked);
        let key = format!("{}/{rel_path}", source.as_str());
        if self.found.contains_key(&key) && !is_linked {
            return;
        }
        if !self.found.contains_key(&key) && self.found.len() >= MAX_FOUND_ITEMS {
            self.warnings
                .insert("Artifact index limit reached.".to_owned());
            return;
        }
        let fingerprint = inspect_file(&root, rel_path, PathPolicy::Standard);
        if fingerprint.is_none()
            && (!is_linked || fs::symlink_metadata(root.join(rel_path)).is_ok())
        {
            return;
        }
        let mut entry = match self.found.remove(&key) {
            Some(old) => old,
            None => self.build_new_entry(source, rel_path, &key, kind, content_type, fingerprint),
        };
        self.apply_link_detail(&root, rel_path, &mut entry, detail, fingerprint);
        self.found.insert(key, entry);
    }

    fn build_new_entry(
        &self,
        source: SourceKind,
        rel_path: &str,
        key: &str,
        kind: ArtifactKind,
        content_type: &'static str,
        fingerprint: Option<FileFingerprint>,
    ) -> FoundEntry {
        let base = rel_basename(rel_path);
        let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
        let title = stem.replace(['-', '_'], " ");
        let group = match rel_dirname(rel_path) {
            Some(dir) => rel_basename(dir).replace(['-', '_'], " "),
            None => source.as_str().to_owned(),
        };
        FoundEntry {
            item: ArtifactItem {
                id: String::new(),
                path: key.to_owned(),
                kind: kind.as_str(),
                title,
                group,
                refs: extract_refs(rel_path, &self.task_prefix, &self.issue_prefix),
                caption: None,
                approved: false,
                updated: fingerprint.map_or(0, |fp| fp.updated_ms),
                answer: None,
                missing: fingerprint.is_none().then_some(true),
            },
            source,
            rel_path: rel_path.to_owned(),
            fingerprint,
            content_type,
            linkage: Linkage::Scanned,
            approved_sha: None,
        }
    }

    fn apply_link_detail(
        &mut self,
        root: &Path,
        rel_path: &str,
        entry: &mut FoundEntry,
        detail: LinkDetail,
        fingerprint: Option<FileFingerprint>,
    ) {
        let was_linked = entry.linkage == Linkage::Linked;
        if detail.linkage == Some(Linkage::Linked) {
            let mut merged = if was_linked {
                std::mem::take(&mut entry.item.refs)
            } else {
                Vec::new()
            };
            for r in detail.refs {
                if !merged.contains(&r) {
                    merged.push(r);
                }
            }
            merged.truncate(MAX_REFS_LINKED);
            entry.item.refs = merged;
            if !was_linked && let Some(group) = detail.group {
                entry.item.group = group;
            }
            if entry.item.caption.is_none() && detail.caption.is_some() {
                entry.item.caption = detail.caption;
            }
            if entry.item.answer.is_none() && detail.answer.is_some() {
                entry.item.answer = detail.answer;
            }
            entry.linkage = Linkage::Linked;
        }
        if let (Some(expected_sha), Some(fp)) = (detail.sha, fingerprint) {
            let matches_digest = read_verified_file(
                root,
                rel_path,
                MAX_ARTIFACT_BYTES,
                Some(fp),
                PathPolicy::Standard,
            )
            .is_some_and(|data| sha256_hex(&data) == expected_sha);
            if matches_digest {
                entry.item.approved = true;
                if entry.approved_sha.is_none() {
                    entry.approved_sha = Some(expected_sha);
                }
            } else {
                self.warnings
                    .insert("An approved preview changed. Verify the current file.".to_owned());
            }
        }
    }

    fn group_approved_handoff_images(&mut self) {
        let mut approved_folders: BTreeMap<String, Option<(String, Vec<String>)>> = BTreeMap::new();
        for entry in self.found.values() {
            if entry.source == SourceKind::Handoff
                && entry.item.approved
                && let Some(folder) = rel_dirname(&entry.rel_path)
            {
                let folder_key = folder.to_owned();
                match approved_folders.entry(folder_key) {
                    std::collections::btree_map::Entry::Occupied(mut occupied) => {
                        occupied.insert(None);
                    }
                    std::collections::btree_map::Entry::Vacant(vacant) => {
                        vacant.insert(Some((entry.item.group.clone(), entry.item.refs.clone())));
                    }
                }
            }
        }
        for entry in self.found.values_mut() {
            if entry.source == SourceKind::Handoff
                && entry.linkage != Linkage::Linked
                && entry.item.kind == ArtifactKind::Image.as_str()
                && let Some(folder) = rel_dirname(&entry.rel_path)
                && let Some(Some((group, refs))) = approved_folders.get(folder)
            {
                entry.item.group.clone_from(group);
                for r in refs {
                    if !entry.item.refs.contains(r) {
                        entry.item.refs.push(r.clone());
                    }
                }
            }
        }
    }

    fn finish(mut self) -> BuiltIndex {
        let mut entries: Vec<FoundEntry> = self.found.into_values().collect();
        entries.sort_by(|a, b| {
            b.item
                .approved
                .cmp(&a.item.approved)
                .then_with(|| b.item.updated.cmp(&a.item.updated))
                .then_with(|| a.item.path.cmp(&b.item.path))
        });
        if entries.len() > MAX_RETURNED_ITEMS {
            self.warnings
                .insert("Showing the latest 1,800 artifacts.".to_owned());
            entries.truncate(MAX_RETURNED_ITEMS);
        }
        let mut files = BTreeMap::new();
        let mut items = Vec::with_capacity(entries.len());
        for mut entry in entries {
            let Some(root) = self.roots.get(&entry.source) else {
                continue;
            };
            let id_payload = serde_json::json!([
                root.to_string_lossy(),
                entry.item.path,
                entry.fingerprint.map(|fp| fp.ino),
                entry.fingerprint.map(|fp| fp.size),
                entry.fingerprint.map(|fp| fp.updated_ms),
                entry.approved_sha
            ])
            .to_string();
            let id = sha256_hex(id_payload.as_bytes());
            entry.item.id.clone_from(&id);
            if let Some(fp) = entry.fingerprint {
                files.insert(
                    id,
                    IndexedFile {
                        root: root.clone(),
                        rel_path: entry.rel_path,
                        fingerprint: fp,
                        content_type: entry.content_type,
                        approved_sha: entry.approved_sha,
                    },
                );
            }
            items.push(entry.item);
        }
        BuiltIndex {
            view: ArtifactCatalogView {
                items,
                warnings: self.warnings.into_iter().collect(),
                roots: ArtifactRoots {
                    reports: self.config.reports,
                    handoff: self.config.handoff,
                },
                references: BTreeMap::new(),
            },
            files,
        }
    }
}

fn scan_directory(root: &Path, out: &mut Vec<String>) -> Result<ScanOutcome, ()> {
    let mut queue = VecDeque::new();
    queue.push_back(String::new());
    let mut remaining = MAX_SCAN_ENTRIES;
    while let Some(dir) = queue.pop_front() {
        let folder = if dir.is_empty() {
            root.to_path_buf()
        } else {
            root.join(&dir)
        };
        if fs::canonicalize(&folder).ok().as_deref() != Some(folder.as_path()) {
            continue;
        }
        let read = fs::read_dir(&folder).map_err(|_| ())?;
        let mut entries: Vec<fs::DirEntry> = read.filter_map(Result::ok).collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            if remaining == 0 {
                return Ok(ScanOutcome::Truncated);
            }
            remaining -= 1;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let rel = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            if !is_allowed_rel_path(&rel, PathPolicy::Standard) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() && !is_skipped_dir(&name) && rel.split('/').count() < MAX_SCAN_DEPTH {
                queue.push_back(rel);
            } else if ft.is_file() {
                out.push(rel);
            }
        }
    }
    Ok(ScanOutcome::Complete)
}

fn is_skipped_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules" | "archive" | "target" | "dist" | "private" | "reference"
    )
}

fn is_allowed_rel_path(path: &str, policy: PathPolicy) -> bool {
    if policy == PathPolicy::AllowOwnerQuestions && path == "owner-questions.html" {
        return true;
    }
    if path.is_empty() || path.len() > MAX_REL_PATH_LEN {
        return false;
    }
    if path
        .bytes()
        .any(|b| b < 0x20 || matches!(b, b'\\' | b':' | b'?' | b'#' | b'%'))
    {
        return false;
    }
    let all_segments_ok = path.split('/').all(|seg| {
        !seg.is_empty()
            && !seg.starts_with('.')
            && !matches!(
                seg.to_ascii_lowercase().as_str(),
                "node_modules" | "private" | "secrets"
            )
    });
    if !all_segments_ok {
        return false;
    }
    let base = rel_basename(path).to_ascii_lowercase();
    !matches!(base.as_str(), "owner-questions.html" | "work.html")
}

fn inspect_file(root: &Path, rel_path: &str, policy: PathPolicy) -> Option<FileFingerprint> {
    if !is_allowed_rel_path(rel_path, policy) {
        return None;
    }
    let full = root.join(rel_path);
    let meta = fs::symlink_metadata(&full).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_ARTIFACT_BYTES {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.nlink() != 1 {
            return None;
        }
    }
    if fs::canonicalize(&full).ok()? != full {
        return None;
    }
    Some(fingerprint_of(&meta))
}

fn read_verified_file(
    root: &Path,
    rel_path: &str,
    max_bytes: u64,
    expected: Option<FileFingerprint>,
    policy: PathPolicy,
) -> Option<Vec<u8>> {
    let stat = inspect_file(root, rel_path, policy)?;
    if stat.size > max_bytes {
        return None;
    }
    if let Some(exp) = expected
        && (exp.ino != stat.ino || exp.mtime_ms != stat.mtime_ms || exp.size != stat.size)
    {
        return None;
    }
    let full = root.join(rel_path);
    let file = open_nofollow_readonly(&full)?;
    let actual_meta = file.metadata().ok()?;
    let actual = fingerprint_of(&actual_meta);
    if actual.dev != stat.dev
        || actual.ino != stat.ino
        || actual.size != stat.size
        || actual.mtime_ms != stat.mtime_ms
    {
        return None;
    }
    let expected_len = usize::try_from(actual.size).ok()?;
    let mut data = Vec::with_capacity(expected_len);
    (&file).take(max_bytes + 1).read_to_end(&mut data).ok()?;
    if data.len() != expected_len {
        return None;
    }
    let end_meta = file.metadata().ok()?;
    let end = fingerprint_of(&end_meta);
    if end.size != stat.size || end.mtime_ms != stat.mtime_ms || end.ino != stat.ino {
        return None;
    }
    Some(data)
}

fn open_nofollow_readonly(path: &Path) -> Option<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(UNIX_OPEN_FLAGS);
    }
    opts.open(path).ok()
}

fn fingerprint_of(meta: &fs::Metadata) -> FileFingerprint {
    let (mtime_ms, updated_ms) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |d| {
            let ms = i128::try_from(d.as_millis()).unwrap_or(0);
            let u = u64::try_from(d.as_millis()).unwrap_or(0);
            (ms, u)
        });
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = (0, 0);
    FileFingerprint {
        dev,
        ino,
        size: meta.len(),
        mtime_ms,
        updated_ms,
    }
}

fn content_type_for_path(path: &str) -> Option<(&'static str, ArtifactKind)> {
    let ext = rel_basename(path).rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "html" => Some(("text/html", ArtifactKind::Html)),
        "png" => Some(("image/png", ArtifactKind::Image)),
        "jpg" | "jpeg" => Some(("image/jpeg", ArtifactKind::Image)),
        "webp" => Some(("image/webp", ArtifactKind::Image)),
        "gif" => Some(("image/gif", ArtifactKind::Image)),
        _ => None,
    }
}

fn is_report_artifact_path(path: &str) -> bool {
    if Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("mock") || lower.contains("preview") {
        return true;
    }
    let bytes = lower.as_bytes();
    for (idx, _) in lower.match_indices("plan") {
        if idx == 0 || matches!(bytes[idx - 1], b'/' | b'_' | b'-') {
            return true;
        }
    }
    false
}

fn contains_artifact_extension(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    [".html", ".png", ".jpg", ".jpeg", ".webp", ".gif"]
        .iter()
        .any(|ext| lower.contains(ext))
}

fn extract_owner_questions_json(text: &str) -> Option<&str> {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(after_prefix) = trimmed.strip_prefix("const D=") {
            let prefix_len = line.len().saturating_sub(trimmed.len()) + "const D=".len();
            let rest = &text[offset + prefix_len..];
            if rest.starts_with('[')
                && let Some(end) = rest.find("];const S=")
            {
                return Some(&rest[..=end]);
            }
            if after_prefix.starts_with('[')
                && let Some(end) = after_prefix.find("];const S=")
            {
                return Some(&after_prefix[..=end]);
            }
        }
        offset += line.len();
    }
    None
}

fn extract_pr_refs(raw: Option<&Value>) -> Vec<String> {
    let text = match raw {
        Some(Value::String(s)) => s.as_str(),
        _ => return Vec::new(),
    };
    text.split([' ', ','])
        .filter_map(|part| {
            let digits = part.strip_prefix('#').unwrap_or(part);
            (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| format!("#{digits}"))
        })
        .collect()
}

fn extract_html_paths(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let prev_ok =
            i == 0 || bytes[i - 1].is_ascii_whitespace() || matches!(bytes[i - 1], b'(' | b'`');
        if prev_ok && is_path_token_byte(bytes[i]) {
            let start = i;
            while i < bytes.len() && (is_path_token_byte(bytes[i]) || bytes[i] == b'/') {
                i += 1;
            }
            let cand = &body[start..i];
            let next_ok =
                i == bytes.len() || !(bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_');
            if next_ok
                && cand.contains('/')
                && cand.len() > 5
                && cand[cand.len() - 5..].eq_ignore_ascii_case(".html")
                && cand
                    .split('/')
                    .all(|seg| !seg.is_empty() && seg.bytes().all(is_path_token_byte))
            {
                out.push(cand.to_owned());
            }
        } else {
            i += 1;
        }
    }
    out
}

fn is_path_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn extract_owner_approval(line: &str) -> Option<(String, String)> {
    let lower = line.to_ascii_lowercase();
    let rest_start = if lower.starts_with("the owner approved ") {
        "the owner approved ".len()
    } else if lower.starts_with("owner approved ") {
        "owner approved ".len()
    } else {
        return None;
    };
    let after_prefix = &line[rest_start..];
    let first_tick = after_prefix.find('`')?;
    if first_tick > 110 {
        return None;
    }
    let after_first = &after_prefix[first_tick + 1..];
    let second_tick = after_first.find('`')?;
    let path = &after_first[..second_tick];
    if path.is_empty() {
        return None;
    }
    let tail = after_first[second_tick + 1..]
        .strip_prefix(',')
        .unwrap_or(&after_first[second_tick + 1..]);
    let tail_lower = tail.to_ascii_lowercase();
    let after_sha = if tail_lower.starts_with(" sha-256") {
        &tail[" sha-256".len()..]
    } else if tail_lower.starts_with(" sha256") {
        &tail[" sha256".len()..]
    } else {
        return None;
    };
    let sep_len = after_sha
        .bytes()
        .take_while(|&b| b == b':' || b == b' ')
        .count();
    if sep_len == 0 {
        return None;
    }
    let sha_part = after_sha[sep_len..].trim_start().strip_prefix('`')?;
    let end_tick = sha_part.find('`')?;
    let sha = &sha_part[..end_tick];
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((path.to_owned(), sha.to_ascii_lowercase()))
}

fn extract_markdown_links(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cursor = 0;
    while cursor < line.len() {
        let Some(rel_open) = line[cursor..].find('[') else {
            break;
        };
        let open = cursor + rel_open;
        let Some(rel_mid) = line[open + 1..].find("](") else {
            break;
        };
        let label = &line[open + 1..open + 1 + rel_mid];
        let target_start = open + 1 + rel_mid + 2;
        if !label.is_empty()
            && label.len() <= 100
            && !label.contains(']')
            && let Some(rel_close) = line[target_start..].find(')')
        {
            let target = &line[target_start..target_start + rel_close];
            if target.starts_with('/') && target.len() <= 512 && !target.contains('\n') {
                out.push((label.to_owned(), target.to_owned()));
                cursor = target_start + rel_close + 1;
                continue;
            }
        }
        cursor = open + 1;
    }
    out
}

fn extract_refs(raw: &str, task_prefix: &str, issue_prefix: &str) -> Vec<String> {
    let upper = raw.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let prev_blocked = i > 0
            && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'/' | b'-'));
        if bytes[i].is_ascii()
            && !prev_blocked
            && let Some(end) = match_ref_at(&upper, i, task_prefix, issue_prefix)
        {
            let next_ok =
                end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
            if next_ok {
                let token = upper[i..end].to_owned();
                if !out.contains(&token) {
                    out.push(token);
                    if out.len() >= MAX_REFS_BASE {
                        break;
                    }
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn match_ref_at(text: &str, start: usize, task_prefix: &str, issue_prefix: &str) -> Option<usize> {
    let slice = &text[start..];
    for prefix in [issue_prefix, task_prefix, "#"] {
        if let Some(rest) = slice.strip_prefix(prefix)
            && let Some(digits) = positive_digits_len(rest)
        {
            return Some(start + prefix.len() + digits);
        }
    }
    if let Some(rest) = slice.strip_prefix("ADR") {
        let (sep_len, after_sep) = match rest.as_bytes().first() {
            Some(b' ' | b'-') => (1, &rest[1..]),
            _ => (0, rest),
        };
        if let Some(digits) = positive_digits_len(after_sep) {
            return Some(start + 3 + sep_len + digits);
        }
    }
    if let Some(rest) = slice.strip_prefix('T') {
        let bytes = rest.as_bytes();
        if bytes.len() >= 6
            && bytes[..4].iter().all(u8::is_ascii_digit)
            && bytes[4] == b'.'
            && let Some(digits) = positive_digits_len(&rest[5..])
        {
            return Some(start + 1 + 5 + digits);
        }
    }
    None
}

fn positive_digits_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !matches!(bytes[0], b'1'..=b'9') {
        return None;
    }
    let count = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    Some(count)
}

fn validated_prefix(env_name: &str, fallback: &str) -> String {
    let raw = non_empty_env(env_name).unwrap_or_else(|| fallback.to_owned());
    let body = raw.strip_suffix('-').unwrap_or(&raw);
    let bytes = body.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= 16
        && bytes[0].is_ascii_uppercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if valid { raw } else { fallback.to_owned() }
}

fn value_as_sanitized(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(sanitize_text)
        .unwrap_or_default()
}

fn sanitize_text(value: &str) -> String {
    if contains_secret_pattern(value) {
        return String::new();
    }
    let mut cleaned = String::with_capacity(value.len().min(200));
    let mut in_ctrl = false;
    for ch in value.chars() {
        if u32::from(ch) < 0x20 {
            if !in_ctrl {
                cleaned.push(' ');
                in_ctrl = true;
            }
        } else {
            in_ctrl = false;
            cleaned.push(ch);
        }
    }
    cleaned.trim().chars().take(200).collect()
}

fn contains_secret_pattern(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.contains("bearer ") || lower.contains("bearer\t") {
        return true;
    }
    if let Some(pos) = lower.find("-----begin ")
        && lower[pos..].contains("private key")
    {
        return true;
    }
    for kw in [
        "api-key", "api_key", "api key", "apikey", "password", "token", "secret",
    ] {
        for (idx, _) in lower.match_indices(kw) {
            let after = lower[idx + kw.len()..].trim_start();
            if after.starts_with(':') || after.starts_with('=') {
                return true;
            }
        }
    }
    false
}

fn first_non_empty<S: AsRef<str>>(candidates: impl IntoIterator<Item = S>) -> Option<String> {
    candidates
        .into_iter()
        .find(|s| !s.as_ref().is_empty())
        .map(|s| s.as_ref().to_owned())
}

fn rel_basename(rel: &str) -> &str {
    rel.rsplit_once('/').map_or(rel, |(_, name)| name)
}

fn rel_dirname(rel: &str) -> Option<&str> {
    rel.rsplit_once('/').map(|(dir, _)| dir)
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn is_lower_hex_64(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = u64::try_from(data.len()).unwrap_or(0).saturating_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        sha256_compress(&mut state, chunk);
    }
    let mut hex = String::with_capacity(64);
    for word in state {
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

fn sha256_compress(state: &mut [u32; 8], chunk: &[u8]) {
    let mut schedule = [0_u32; 64];
    for (idx, word) in chunk.chunks_exact(4).enumerate() {
        schedule[idx] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
    }
    for idx in 16..64 {
        let s0 = schedule[idx - 15].rotate_right(7)
            ^ schedule[idx - 15].rotate_right(18)
            ^ (schedule[idx - 15] >> 3);
        let s1 = schedule[idx - 2].rotate_right(17)
            ^ schedule[idx - 2].rotate_right(19)
            ^ (schedule[idx - 2] >> 10);
        schedule[idx] = schedule[idx - 16]
            .wrapping_add(s0)
            .wrapping_add(schedule[idx - 7])
            .wrapping_add(s1);
    }
    let mut regs = *state;
    for (round_k, word) in SHA256_K.into_iter().zip(schedule) {
        let s1 = regs[4].rotate_right(6) ^ regs[4].rotate_right(11) ^ regs[4].rotate_right(25);
        let ch = (regs[4] & regs[5]) ^ ((!regs[4]) & regs[6]);
        let temp1 = regs[7]
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(round_k)
            .wrapping_add(word);
        let s0 = regs[0].rotate_right(2) ^ regs[0].rotate_right(13) ^ regs[0].rotate_right(22);
        let maj = (regs[0] & regs[1]) ^ (regs[0] & regs[2]) ^ (regs[1] & regs[2]);
        let temp2 = s0.wrapping_add(maj);

        regs = [
            temp1.wrapping_add(temp2),
            regs[0],
            regs[1],
            regs[2],
            regs[3].wrapping_add(temp1),
            regs[4],
            regs[5],
            regs[6],
        ];
    }
    for (slot, delta) in state.iter_mut().zip(regs) {
        *slot = slot.wrapping_add(delta);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[tokio::test]
    async fn artifacts_index_approvals_questions_and_rejects_escapes() {
        let dir = tempdir().expect("tempdir");
        let handoff = dir.path().join("handoff");
        let reports = dir.path().join("reports");
        let briefs = dir.path().join("briefs");
        for root in [&handoff, &reports, &briefs] {
            fs::create_dir_all(root.join("main")).expect("mkdir");
        }
        let html = b"<h1>Preview</h1>";
        let preview_path = handoff.join("preview.html");
        fs::write(&preview_path, html).expect("write preview");
        fs::write(handoff.join("active.svg"), b"<svg/>").expect("write svg");
        fs::write(handoff.join("work.html"), b"private").expect("write work.html");
        fs::write(reports.join("main/index.html"), b"<h1>Mockup</h1>").expect("write report");
        fs::write(
            briefs.join("main/w205.md"),
            format!(
                "# ERP-42 · W205\n\nThe owner approved the preview at `{}`, SHA-256 `{}`.\n",
                preview_path.display(),
                sha256_hex(html)
            ),
        )
        .expect("write brief");

        let external = dir.path().join("secret.png");
        fs::write(&external, b"secret").expect("write external");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&external, handoff.join("link.png")).expect("symlink");
            fs::hard_link(&external, handoff.join("hard.png")).expect("hardlink");
        }

        let store = ArtifactStore::with_config(
            ArtifactConfig {
                reports: Some(reports.to_string_lossy().into_owned()),
                handoff: Some(handoff.to_string_lossy().into_owned()),
                briefs: Some(briefs.to_string_lossy().into_owned()),
            },
            Duration::from_secs(30),
        );

        let catalog = store.list().await.expect("catalog");
        assert!(
            catalog.warnings.is_empty(),
            "warnings: {:?}",
            catalog.warnings
        );
        let paths: Vec<&str> = catalog.items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["handoff/preview.html", "reports/main/index.html"]
        );
        let approved = &catalog.items[0];
        assert!(approved.approved);
        assert_eq!(approved.refs, vec!["ERP-42", "W205"]);

        let file = store.read(&approved.id).await.expect("read preview");
        assert_eq!(file.content_type, "text/html");
        assert_eq!(file.data, html);
        assert!(store.read("../secret.png").await.is_none());

        fs::write(&preview_path, b"<h1>Tampered</h1>").expect("tamper");
        assert!(store.read(&approved.id).await.is_none());
    }
}
