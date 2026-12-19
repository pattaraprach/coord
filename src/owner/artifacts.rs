//! Bounded, 30s-cached scanner and safe reader for feature artifact files
//! (`GET /api/files` and `GET /api/files/{id}`).
//!
//! Mirrors `adapters/artifacts.mjs` and `scripts/owner.mjs`: scans `COORD_REPORTS`,
//! `COORD_HANDOFF`, and `COORD_BRIEFS` with strict extension allowlists, bounded entry
//! and byte limits, symlink/hardlink/traversal rejection, `O_NOFOLLOW` reads on Unix,
//! and SHA-256 verification for owner-approved previews.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use coord_intake::ReferenceRows;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use utoipa::ToSchema;

pub(crate) const ARTIFACT_CSP: &str = "default-src 'none'; sandbox; frame-ancestors 'none'";

const CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_ARTIFACT_BYTES: u64 = 12 * 1024 * 1024;
const MAX_MARKDOWN_BYTES: u64 = 192 * 1024;
const MAX_METADATA_BUDGET: usize = 32 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = 12_000;
const MAX_SCAN_DEPTH: usize = 7;
const MAX_FOUND_ITEMS: usize = 4_800;
const MAX_RETURNED_ITEMS: usize = 1_800;
const MAX_REL_PATH_LEN: usize = 380;
const MAX_MARKDOWN_LINE_LEN: usize = 12_000;
const MAX_REFS_BASE: usize = 12;
const MAX_REFS_LINKED: usize = 16;
/// Maximum bytes read from the start of an on-disk HTML file for title/heading/ref indexing.
const MAX_HTML_HEAD_BYTES: u64 = 8 * 1024;
/// Maximum bytes read from each sibling markdown or text file for directory ref indexing.
const MAX_SIBLING_DOC_BYTES: u64 = 16 * 1024;
/// Maximum sibling markdown/text files inspected per directory.
const MAX_SIBLING_DOCS_PER_DIR: usize = 3;
/// Maximum linked reference neighbors retained per key in `catalog.references`.
const MAX_REF_GRAPH_NEIGHBORS: usize = 32;
/// Generic leaf directory names that should inherit their parent directory name as group label.
const GENERIC_ARTIFACT_SUBDIRS: [&str; 12] = [
    "mockup",
    "mockups",
    "preview",
    "previews",
    "plan",
    "plans",
    "screenshots",
    "images",
    "assets",
    "html",
    "out",
    "output",
];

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
    Studies,
}

impl SourceKind {
    const ALL: [Self; 4] = [Self::Briefs, Self::Handoff, Self::Reports, Self::Studies];

    fn as_str(self) -> &'static str {
        match self {
            Self::Briefs => "briefs",
            Self::Handoff => "handoff",
            Self::Reports => "reports",
            Self::Studies => "studies",
        }
    }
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
    pub(crate) studies: Option<String>,
}

impl ArtifactConfig {
    pub(crate) fn from_env() -> Self {
        Self {
            reports: coord_intake::mockup_sync::reports_root_from_env()
                .map(|path| path.to_string_lossy().into_owned()),
            handoff: non_empty_env("COORD_HANDOFF"),
            briefs: non_empty_env("COORD_BRIEFS"),
            studies: coord_intake::mockup_sync::studies_root_from_env()
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }

    fn is_empty(&self) -> bool {
        self.reports.is_none()
            && self.handoff.is_none()
            && self.briefs.is_none()
            && self.studies.is_none()
    }

    fn raw_path(&self, source: SourceKind) -> Option<&str> {
        match source {
            SourceKind::Reports => self.reports.as_deref(),
            SourceKind::Handoff => self.handoff.as_deref(),
            SourceKind::Briefs => self.briefs.as_deref(),
            SourceKind::Studies => self.studies.as_deref(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactFile {
    pub(crate) data: Vec<u8>,
    pub(crate) content_type: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ArtifactRoots {
    #[serde(skip_serializing_if = "Option::is_none")]
    reports: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    studies: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ArtifactCatalogView {
    pub(crate) items: Vec<ArtifactItem>,
    pub(crate) warnings: Vec<String>,
    pub(crate) roots: ArtifactRoots,
    pub(crate) references: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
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
    generation: u64,
    config: ArtifactConfig,
    expires_at: Instant,
    view: ArtifactCatalogView,
    files: BTreeMap<String, IndexedFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheMode {
    Cached,
    Refresh,
}

#[derive(Debug)]
pub(crate) struct ArtifactStore {
    fixed_config: Option<ArtifactConfig>,
    db_path: Option<String>,
    ttl: Duration,
    generation: AtomicU64,
    cache: Mutex<Option<CachedCatalog>>,
}

impl ArtifactStore {
    #[cfg(test)]
    pub(crate) fn from_env() -> Self {
        Self {
            fixed_config: None,
            db_path: None,
            ttl: CACHE_TTL,
            generation: AtomicU64::new(0),
            cache: Mutex::new(None),
        }
    }

    pub(crate) fn with_db_path(db_path: String) -> Self {
        Self {
            fixed_config: None,
            db_path: Some(db_path),
            ttl: CACHE_TTL,
            generation: AtomicU64::new(0),
            cache: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_config(config: ArtifactConfig, ttl: Duration) -> Self {
        Self {
            fixed_config: Some(config),
            db_path: None,
            ttl,
            generation: AtomicU64::new(0),
            cache: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_config_and_db(
        config: ArtifactConfig,
        db_path: String,
        ttl: Duration,
    ) -> Self {
        Self {
            fixed_config: Some(config),
            db_path: Some(db_path),
            ttl,
            generation: AtomicU64::new(0),
            cache: Mutex::new(None),
        }
    }

    /// Clear the cached artifact catalog immediately so newly uploaded or synced files are
    /// visible on the next list or read without waiting for the 30s TTL.
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.cache.try_lock() {
            *guard = None;
        }
    }

    #[cfg(test)]
    pub(crate) async fn list(&self) -> Option<ArtifactCatalogView> {
        self.list_with_mode(CacheMode::Cached).await
    }

    pub(crate) async fn list_with_mode(&self, mode: CacheMode) -> Option<ArtifactCatalogView> {
        let config = self
            .fixed_config
            .clone()
            .unwrap_or_else(ArtifactConfig::from_env);
        let mut guard = self.cache.lock().await;
        if config.is_empty() {
            *guard = None;
            return None;
        }
        let catalog = ensure_cached(
            &mut guard,
            &self.generation,
            config,
            self.db_path.as_deref(),
            self.ttl,
            mode,
        )
        .await;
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
            let catalog = ensure_cached(
                &mut guard,
                &self.generation,
                config,
                self.db_path.as_deref(),
                self.ttl,
                CacheMode::Cached,
            )
            .await;
            catalog.files.get(id).cloned()
        }?;
        let data = read_verified_file(
            &entry.root,
            &entry.rel_path,
            MAX_ARTIFACT_BYTES,
            Some(entry.fingerprint),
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

async fn ensure_cached<'a>(
    slot: &'a mut Option<CachedCatalog>,
    generation: &AtomicU64,
    config: ArtifactConfig,
    db_path: Option<&str>,
    ttl: Duration,
    mode: CacheMode,
) -> &'a CachedCatalog {
    let current_generation = generation.load(Ordering::Acquire);
    let needs_refresh = mode == CacheMode::Refresh
        || match slot.as_ref() {
            Some(cached) => {
                cached.generation != current_generation
                    || cached.config != config
                    || Instant::now() >= cached.expires_at
            }
            None => true,
        };
    if needs_refresh {
        let reference_rows = match db_path {
            Some(path) => coord_intake::load_artifact_reference_rows(path).await,
            None => ReferenceRows::default(),
        };
        let built = build_index(&config, &reference_rows);
        *slot = Some(CachedCatalog {
            generation: current_generation,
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
    dir_docs: BTreeMap<(SourceKind, String), Vec<String>>,
    dir_doc_refs: BTreeMap<(SourceKind, String), Vec<String>>,
    references: BTreeMap<String, Vec<String>>,
}

fn build_index(config: &ArtifactConfig, reference_rows: &ReferenceRows) -> BuiltIndex {
    let mut builder = IndexBuilder::new(config.clone());
    builder.references =
        build_reference_graph(reference_rows, &builder.task_prefix, &builder.issue_prefix);
    builder.resolve_roots();
    builder.scan_all_sources();
    builder.enrich_on_disk_entries();
    builder.link_study_references();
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
            dir_docs: BTreeMap::new(),
            dir_doc_refs: BTreeMap::new(),
            references: BTreeMap::new(),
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
        if source != SourceKind::Briefs
            && is_sibling_doc_path(rel_path)
            && let Some(dir) = rel_dirname(rel_path)
            && (source == SourceKind::Studies || !matches!(dir, "main" | "flows"))
        {
            self.dir_docs
                .entry((source, dir.to_owned()))
                .or_default()
                .push(rel_path.to_owned());
        }
        if source == SourceKind::Studies {
            self.add_entry(source, rel_path, LinkDetail::default());
        } else if Path::new(rel_path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            && (rel_path.starts_with("main/") || rel_path.starts_with("flows/"))
        {
            self.scan_markdown(source, rel_path);
        } else if source != SourceKind::Briefs
            && (source == SourceKind::Handoff
                || is_report_artifact_path(rel_path, &self.task_prefix, &self.issue_prefix))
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
        let Some(bytes) = read_verified_file(root, rel_path, MAX_MARKDOWN_BYTES, None) else {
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
        if !is_allowed_rel_path(rel_path) {
            return;
        }
        let Some(root) = self.roots.get(&source).cloned() else {
            return;
        };
        let Some((content_type, kind)) = content_type_for_source_path(source, rel_path) else {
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
        let fingerprint = inspect_file(&root, rel_path);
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
        let group = derive_group_name(source, rel_path);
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
            let previous = std::mem::take(&mut entry.item.refs);
            let mut merged = if was_linked { previous } else { Vec::new() };
            merge_refs(&mut merged, detail.refs, MAX_REFS_LINKED);
            entry.item.refs = merged;
            if !was_linked && let Some(group) = detail.group {
                entry.item.group = group;
            }
            if entry.item.caption.is_none() && detail.caption.is_some() {
                entry.item.caption = detail.caption;
            }
            entry.linkage = Linkage::Linked;
        }
        if let (Some(expected_sha), Some(fp)) = (detail.sha, fingerprint) {
            let matches_digest = read_verified_file(root, rel_path, MAX_ARTIFACT_BYTES, Some(fp))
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

    fn enrich_on_disk_entries(&mut self) {
        for docs in self.dir_docs.values_mut() {
            docs.sort_by(|a, b| {
                let a_name = rel_basename(a);
                let b_name = rel_basename(b);
                sibling_doc_priority(a_name)
                    .cmp(&sibling_doc_priority(b_name))
                    .then_with(|| a.cmp(b))
            });
            docs.truncate(MAX_SIBLING_DOCS_PER_DIR);
        }
        let mut found = std::mem::take(&mut self.found);
        for entry in found.values_mut() {
            let Some(fp) = entry.fingerprint else {
                continue;
            };
            let path_refs = extract_refs(&entry.rel_path, &self.task_prefix, &self.issue_prefix);
            merge_refs(&mut entry.item.refs, path_refs, MAX_REFS_LINKED);
            if entry.content_type.starts_with("text/html") {
                self.enrich_html_entry(entry, fp);
            }
            if let Some(dir) = rel_dirname(&entry.rel_path) {
                let same_dir_refs = self.cached_dir_doc_refs(entry.source, dir);
                merge_refs(&mut entry.item.refs, same_dir_refs, MAX_REFS_LINKED);
                if let Some(parent_dir) = rel_dirname(dir) {
                    let parent_refs = self.cached_dir_doc_refs(entry.source, parent_dir);
                    merge_refs(&mut entry.item.refs, parent_refs, MAX_REFS_LINKED);
                }
            }
        }
        self.found = found;
    }

    fn enrich_html_entry(&mut self, entry: &mut FoundEntry, fp: FileFingerprint) {
        if self.metadata_budget == 0 {
            return;
        }
        let Some(root) = self.roots.get(&entry.source) else {
            return;
        };
        let Some(bytes) =
            read_verified_prefix(root, &entry.rel_path, MAX_HTML_HEAD_BYTES, Some(fp))
        else {
            return;
        };
        self.metadata_budget = self.metadata_budget.saturating_sub(bytes.len());
        let head = String::from_utf8_lossy(&bytes);
        let (caption, refs) =
            extract_html_head_metadata(&head, &self.task_prefix, &self.issue_prefix);
        if entry.item.caption.is_none() && caption.is_some() {
            entry.item.caption = caption;
        }
        merge_refs(&mut entry.item.refs, refs, MAX_REFS_LINKED);
    }

    fn cached_dir_doc_refs(&mut self, source: SourceKind, dir: &str) -> Vec<String> {
        let key = (source, dir.to_owned());
        if let Some(cached) = self.dir_doc_refs.get(&key) {
            return cached.clone();
        }
        let mut refs = Vec::new();
        if let (Some(root), Some(docs)) = (self.roots.get(&source), self.dir_docs.get(&key)) {
            for doc_rel in docs {
                if self.metadata_budget == 0 {
                    break;
                }
                let Some(bytes) = read_verified_prefix(root, doc_rel, MAX_SIBLING_DOC_BYTES, None)
                else {
                    continue;
                };
                self.metadata_budget = self.metadata_budget.saturating_sub(bytes.len());
                let text = String::from_utf8_lossy(&bytes);
                let extracted = extract_refs(&text, &self.task_prefix, &self.issue_prefix);
                merge_refs(&mut refs, extracted, MAX_REFS_LINKED);
            }
        }
        self.dir_doc_refs.insert(key, refs.clone());
        refs
    }

    fn link_study_references(&mut self) {
        for entry in self.found.values() {
            if entry.source != SourceKind::Studies {
                continue;
            }
            let study_ids: Vec<String> = entry
                .item
                .refs
                .iter()
                .filter(|r| is_study_ref(r))
                .cloned()
                .collect();
            for study_id in &study_ids {
                self.references.entry(study_id.clone()).or_default();
                for peer in &entry.item.refs {
                    if peer == study_id {
                        continue;
                    }
                    add_bounded_ref_neighbor(&mut self.references, study_id, peer);
                    add_bounded_ref_neighbor(&mut self.references, peer, study_id);
                }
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
            let id = compute_entry_id(root, &entry);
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
                    studies: self.config.studies,
                },
                references: self.references,
            },
            files,
        }
    }
}

fn compute_entry_id(root: &Path, entry: &FoundEntry) -> String {
    if entry.fingerprint.is_some() && entry.approved_sha.is_none() {
        let computed = match entry.source {
            SourceKind::Reports => {
                coord_intake::mockup_sync::compute_report_file_id(root, &entry.rel_path)
            }
            SourceKind::Studies => {
                coord_intake::mockup_sync::compute_study_file_id(root, &entry.rel_path)
            }
            SourceKind::Briefs | SourceKind::Handoff => None,
        };
        if let Some(id) = computed {
            return id;
        }
    }
    let id_payload = serde_json::json!([
        root.to_string_lossy(),
        entry.item.path,
        entry.fingerprint.map(|fp| fp.ino),
        entry.fingerprint.map(|fp| fp.size),
        entry.fingerprint.map(|fp| fp.updated_ms),
        entry.approved_sha
    ])
    .to_string();
    sha256_hex(id_payload.as_bytes())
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
            if !is_allowed_rel_path(&rel) {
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

fn is_allowed_rel_path(path: &str) -> bool {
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

fn inspect_file(root: &Path, rel_path: &str) -> Option<FileFingerprint> {
    if !is_allowed_rel_path(rel_path) {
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
) -> Option<Vec<u8>> {
    let stat = inspect_file(root, rel_path)?;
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

fn read_verified_prefix(
    root: &Path,
    rel_path: &str,
    max_bytes: u64,
    expected: Option<FileFingerprint>,
) -> Option<Vec<u8>> {
    let stat = inspect_file(root, rel_path)?;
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
    let to_read = actual.size.min(max_bytes);
    let cap = usize::try_from(to_read).ok()?;
    let mut data = Vec::with_capacity(cap);
    (&file).take(to_read).read_to_end(&mut data).ok()?;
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

fn content_type_for_source_path(
    source: SourceKind,
    path: &str,
) -> Option<(&'static str, ArtifactKind)> {
    let ext = rel_basename(path).rsplit_once('.')?.1.to_ascii_lowercase();
    if source == SourceKind::Studies {
        return match ext.as_str() {
            "md" => Some(("text/markdown; charset=utf-8", ArtifactKind::Html)),
            "html" | "htm" => Some(("text/html", ArtifactKind::Html)),
            "png" => Some(("image/png", ArtifactKind::Image)),
            "jpg" | "jpeg" => Some(("image/jpeg", ArtifactKind::Image)),
            "webp" => Some(("image/webp", ArtifactKind::Image)),
            "svg" => Some(("image/svg+xml", ArtifactKind::Image)),
            _ => None,
        };
    }
    match ext.as_str() {
        "html" => Some(("text/html", ArtifactKind::Html)),
        "png" => Some(("image/png", ArtifactKind::Image)),
        "jpg" | "jpeg" => Some(("image/jpeg", ArtifactKind::Image)),
        "webp" => Some(("image/webp", ArtifactKind::Image)),
        "gif" => Some(("image/gif", ArtifactKind::Image)),
        _ => None,
    }
}

fn is_study_ref(token: &str) -> bool {
    let Some(digits) = token
        .strip_prefix("AUD-")
        .or_else(|| token.strip_prefix("PLN-"))
        .or_else(|| token.strip_prefix("RES-"))
    else {
        return false;
    };
    digits.len() >= 3 && digits.bytes().all(|b| b.is_ascii_digit())
}

fn add_bounded_ref_neighbor(
    references: &mut BTreeMap<String, Vec<String>>,
    key: &str,
    neighbor: &str,
) {
    let entry = references.entry(key.to_owned()).or_default();
    if entry.len() < MAX_REF_GRAPH_NEIGHBORS && !entry.iter().any(|existing| existing == neighbor) {
        entry.push(neighbor.to_owned());
        entry.sort_unstable();
    }
}

fn is_report_artifact_path(path: &str, task_prefix: &str, issue_prefix: &str) -> bool {
    if Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("mock")
        || lower.contains("preview")
        || lower.contains("design")
        || lower.contains("screenshot")
    {
        return true;
    }
    let bytes = lower.as_bytes();
    for (idx, _) in lower.match_indices("plan") {
        if idx == 0 || matches!(bytes[idx - 1], b'/' | b'_' | b'-') {
            return true;
        }
    }
    if let Some(dir) = rel_dirname(path) {
        for segment in dir.split('/') {
            let upper = segment.to_ascii_uppercase();
            if let Some((end, _)) = match_ref_at(&upper, 0, task_prefix, issue_prefix)
                && (end == upper.len() || !upper.as_bytes()[end].is_ascii_alphanumeric())
            {
                return true;
            }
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

fn parse_pr_numbers(text: &str) -> Vec<String> {
    text.split([' ', ',', ';'])
        .filter_map(|part| {
            let trimmed = part.trim();
            let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
            positive_digits_len(digits)
                .filter(|&len| len == digits.len())
                .map(|_| format!("#{digits}"))
        })
        .collect()
}

fn derive_group_name(source: SourceKind, rel_path: &str) -> String {
    let Some(dir) = rel_dirname(rel_path) else {
        return source.as_str().to_owned();
    };
    let leaf = rel_basename(dir);
    let chosen = if GENERIC_ARTIFACT_SUBDIRS
        .iter()
        .any(|generic| leaf.eq_ignore_ascii_case(generic))
        && let Some(parent) = rel_dirname(dir)
    {
        rel_basename(parent)
    } else {
        leaf
    };
    chosen.replace(['-', '_'], " ")
}

fn is_sibling_doc_path(rel_path: &str) -> bool {
    Path::new(rel_path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("txt"))
}

fn sibling_doc_priority(name: &str) -> u8 {
    let lower = name.to_ascii_lowercase();
    if lower == "readme.md" {
        0
    } else if lower.contains("note") || lower.contains("plan") || lower.contains("spec") {
        1
    } else if Path::new(&lower)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        2
    } else {
        3
    }
}

fn merge_refs(target: &mut Vec<String>, extra: impl IntoIterator<Item = String>, limit: usize) {
    for r in extra {
        if target.len() >= limit {
            break;
        }
        if !target.contains(&r) {
            target.push(r);
        }
    }
}

type TaskPrMap = BTreeMap<(String, String), Vec<(i64, String)>>;
type TaskQuestionMap = BTreeMap<String, Vec<(String, Vec<String>, Vec<String>)>>;

fn build_reference_graph(
    rows: &ReferenceRows,
    task_prefix: &str,
    issue_prefix: &str,
) -> BTreeMap<String, Vec<String>> {
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let prs_by_task = index_prs_by_task(&rows.prs, task_prefix, issue_prefix, &mut graph);
    let questions_by_task =
        index_questions_by_task(&rows.questions, task_prefix, issue_prefix, &mut graph);
    for task in &rows.tasks {
        link_task_references(
            task,
            &prs_by_task,
            &questions_by_task,
            task_prefix,
            issue_prefix,
            &mut graph,
        );
    }
    graph
        .into_iter()
        .filter(|(_, neighbors)| !neighbors.is_empty())
        .map(|(key, neighbors)| {
            let bounded: Vec<String> = neighbors
                .into_iter()
                .take(MAX_REF_GRAPH_NEIGHBORS)
                .collect();
            (key, bounded)
        })
        .collect()
}

fn index_prs_by_task(
    prs: &[coord_intake::ReferencePrRow],
    task_prefix: &str,
    issue_prefix: &str,
    graph: &mut BTreeMap<String, BTreeSet<String>>,
) -> TaskPrMap {
    let mut by_task: TaskPrMap = BTreeMap::new();
    for pr in prs {
        if pr.n <= 0 {
            continue;
        }
        let task_key = pr.task.trim().to_ascii_uppercase();
        if task_key.is_empty() {
            let pr_token = format!("#{}", pr.n);
            for r in extract_refs(&pr.title, task_prefix, issue_prefix) {
                link_pair(graph, &pr_token, &r);
            }
        } else {
            by_task
                .entry((pr.project.clone(), task_key))
                .or_default()
                .push((pr.n, pr.title.clone()));
        }
    }
    by_task
}

fn index_questions_by_task(
    questions: &[coord_intake::ReferenceQuestionRow],
    task_prefix: &str,
    issue_prefix: &str,
    graph: &mut BTreeMap<String, BTreeSet<String>>,
) -> TaskQuestionMap {
    let mut by_task: TaskQuestionMap = BTreeMap::new();
    for q in questions {
        let q_ref = q.item_ref.trim().to_ascii_uppercase();
        let q_prs = parse_pr_numbers(&q.prs);
        let q_title_refs = extract_refs(&q.title, task_prefix, issue_prefix);
        let task_key = q.task_id.trim().to_ascii_uppercase();
        let mut q_cluster = BTreeSet::new();
        if !q_ref.is_empty() {
            q_cluster.insert(q_ref.clone());
        }
        for pr_token in &q_prs {
            q_cluster.insert(pr_token.clone());
        }
        if !task_key.is_empty() {
            q_cluster.insert(task_key.clone());
            by_task
                .entry(task_key)
                .or_default()
                .push((q_ref, q_prs, q_title_refs.clone()));
        }
        for r in &q_title_refs {
            if !is_task_ref(r, task_prefix) {
                q_cluster.insert(r.clone());
            }
        }
        link_cluster(graph, &q_cluster);
    }
    by_task
}

fn link_task_references(
    task: &coord_intake::ReferenceTaskRow,
    prs_by_task: &TaskPrMap,
    questions_by_task: &TaskQuestionMap,
    task_prefix: &str,
    issue_prefix: &str,
    graph: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let task_id = task.id.trim().to_ascii_uppercase();
    if task_id.is_empty() {
        return;
    }
    let mut core = BTreeSet::new();
    let mut related_tasks = BTreeSet::new();
    core.insert(task_id.clone());

    if let Some(prs) = prs_by_task.get(&(task.project.clone(), task_id.clone())) {
        for (pr_n, pr_title) in prs {
            core.insert(format!("#{pr_n}"));
            classify_task_refs(
                extract_refs(pr_title, task_prefix, issue_prefix),
                &task_id,
                task_prefix,
                &mut core,
                &mut related_tasks,
            );
        }
    }
    for text in [&task.title, &task.next] {
        classify_task_refs(
            extract_refs(text, task_prefix, issue_prefix),
            &task_id,
            task_prefix,
            &mut core,
            &mut related_tasks,
        );
    }
    if let Some(questions) = questions_by_task.get(&task_id) {
        for (q_ref, q_prs, q_title_refs) in questions {
            if !q_ref.is_empty() {
                core.insert(q_ref.clone());
            }
            for pr_token in q_prs {
                core.insert(pr_token.clone());
            }
            classify_task_refs(
                q_title_refs.clone(),
                &task_id,
                task_prefix,
                &mut core,
                &mut related_tasks,
            );
        }
    }
    link_cluster(graph, &core);
    for other_task in related_tasks {
        link_pair(graph, &task_id, &other_task);
    }
}

fn classify_task_refs(
    refs: Vec<String>,
    own_task_id: &str,
    task_prefix: &str,
    core: &mut BTreeSet<String>,
    related_tasks: &mut BTreeSet<String>,
) {
    for r in refs {
        if r == own_task_id {
            continue;
        }
        if is_task_ref(&r, task_prefix) {
            related_tasks.insert(r);
        } else {
            core.insert(r);
        }
    }
}

fn is_task_ref(token: &str, task_prefix: &str) -> bool {
    token
        .strip_prefix(task_prefix)
        .and_then(positive_digits_len)
        .is_some_and(|len| len == token.len().saturating_sub(task_prefix.len()))
}

fn link_cluster(graph: &mut BTreeMap<String, BTreeSet<String>>, members: &BTreeSet<String>) {
    if members.len() < 2 {
        return;
    }
    for a in members {
        for b in members {
            if a != b {
                graph.entry(a.clone()).or_default().insert(b.clone());
            }
        }
    }
}

fn link_pair(graph: &mut BTreeMap<String, BTreeSet<String>>, a: &str, b: &str) {
    if a.is_empty() || b.is_empty() || a == b {
        return;
    }
    graph.entry(a.to_owned()).or_default().insert(b.to_owned());
    graph.entry(b.to_owned()).or_default().insert(a.to_owned());
}

fn extract_html_head_metadata(
    html: &str,
    task_prefix: &str,
    issue_prefix: &str,
) -> (Option<String>, Vec<String>) {
    let title = extract_html_tag_text(html, "title");
    let h1 = extract_html_tag_text(html, "h1");
    let caption = match (title.as_deref(), h1.as_deref()) {
        (Some(t), Some(h)) if is_generic_html_title(t) => Some(h.to_owned()),
        (Some(t), _) => Some(t.to_owned()),
        (None, Some(h)) => Some(h.to_owned()),
        (None, None) => None,
    };
    let mut refs = Vec::new();
    for heading in [title.as_deref(), h1.as_deref()].into_iter().flatten() {
        merge_refs(
            &mut refs,
            extract_refs(heading, task_prefix, issue_prefix),
            MAX_REFS_LINKED,
        );
    }
    let scannable = extract_html_scannable_text(html);
    merge_refs(
        &mut refs,
        extract_refs(&scannable, task_prefix, issue_prefix),
        MAX_REFS_LINKED,
    );
    (caption, refs)
}

fn is_generic_html_title(title: &str) -> bool {
    matches!(
        title.trim().to_ascii_lowercase().as_str(),
        "" | "document" | "index" | "mockup" | "preview" | "vite app" | "react app" | "untitled"
    )
}

fn extract_html_tag_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open_needle = format!("<{tag}");
    let close_needle = format!("</{tag}>");
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find(&open_needle) {
        let start = cursor + rel;
        let after_name = start + open_needle.len();
        let next_byte = lower.as_bytes().get(after_name).copied();
        if !matches!(next_byte, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
            cursor = after_name;
            continue;
        }
        let gt_rel = lower[after_name..].find('>')?;
        let content_start = after_name + gt_rel + 1;
        let close_rel = lower[content_start..].find(&close_needle)?;
        let raw_inner = &html[content_start..content_start + close_rel];
        let cleaned = sanitize_text(&collapse_whitespace(&decode_html_entities(
            &strip_html_tags(raw_inner),
        )));
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
        cursor = content_start + close_rel + close_needle.len();
    }
    None
}

fn extract_html_scannable_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len().min(4096));
    let mut i = 0;
    while i < html.len() {
        let rest_lower = &lower[i..];
        if rest_lower.starts_with("<!--") {
            let body_start = i + 4;
            if let Some(rel_end) = lower[body_start..].find("-->") {
                out.push(' ');
                out.push_str(&html[body_start..body_start + rel_end]);
                out.push(' ');
                i = body_start + rel_end + 3;
            } else {
                out.push(' ');
                out.push_str(&html[body_start..]);
                break;
            }
            continue;
        }
        if let Some(close_tag) = skip_block_tag(rest_lower) {
            if let Some(rel_end) = rest_lower.find(close_tag) {
                i += rel_end + close_tag.len();
            } else {
                break;
            }
            continue;
        }
        if rest_lower.starts_with('<') {
            if let Some(rel_gt) = html[i..].find('>') {
                out.push(' ');
                i += rel_gt + 1;
            } else {
                break;
            }
            continue;
        }
        let next_lt = html[i..].find('<').map_or(html.len(), |rel| i + rel);
        out.push_str(&html[i..next_lt]);
        i = next_lt;
    }
    decode_html_entities(&out)
}

fn skip_block_tag(rest_lower: &str) -> Option<&'static str> {
    for (open, close) in [("<style", "</style>"), ("<script", "</script>")] {
        if let Some(after) = rest_lower.strip_prefix(open)
            && matches!(
                after.as_bytes().first().copied(),
                Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')
            )
        {
            return Some(close);
        }
    }
    None
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_html_entities(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
        .replace("&middot;", "·")
}

fn collapse_whitespace(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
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
        let prev_blocked = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
        if bytes[i].is_ascii()
            && !prev_blocked
            && let Some((end, token)) = match_ref_at(&upper, i, task_prefix, issue_prefix)
        {
            let next_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if next_ok {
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

fn match_ref_at(
    text: &str,
    start: usize,
    task_prefix: &str,
    issue_prefix: &str,
) -> Option<(usize, String)> {
    let slice = &text[start..];
    for study_prefix in ["AUD-", "PLN-", "RES-"] {
        if let Some(rest) = slice.strip_prefix(study_prefix) {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits >= 3 {
                let end = start + study_prefix.len() + digits;
                return Some((end, text[start..end].to_owned()));
            }
        }
    }
    for prefix in [issue_prefix, "ERP-", "ROY-", task_prefix, "#"] {
        if let Some(rest) = slice.strip_prefix(prefix)
            && let Some(digits) = positive_digits_len(rest)
        {
            let end = start + prefix.len() + digits;
            return Some((end, text[start..end].to_owned()));
        }
    }
    if let Some(rest) = slice.strip_prefix("PR") {
        let (sep_len, after_sep) = match rest.as_bytes().first() {
            Some(b'-') => (1, &rest[1..]),
            _ => (0, rest),
        };
        if let Some(digits) = positive_digits_len(after_sep) {
            let end = start + 2 + sep_len + digits;
            return Some((end, format!("#{}", &after_sep[..digits])));
        }
    }
    if let Some(rest) = slice.strip_prefix("ADR") {
        let (sep_len, after_sep) = match rest.as_bytes().first() {
            Some(b' ' | b'-') => (1, &rest[1..]),
            _ => (0, rest),
        };
        if let Some(digits) = positive_digits_len(after_sep) {
            let end = start + 3 + sep_len + digits;
            return Some((end, text[start..end].to_owned()));
        }
    }
    if let Some(rest) = slice.strip_prefix('T')
        && let Some(first_digits) = positive_digits_len(rest)
    {
        let after_digits = &rest[first_digits..];
        let (letter_len, after_letter) = match after_digits.as_bytes().first() {
            Some(b) if b.is_ascii_uppercase() => (1, &after_digits[1..]),
            _ => (0, after_digits),
        };
        if let Some(after_dot) = after_letter.strip_prefix('.')
            && let Some(sub_digits) = positive_digits_len(after_dot)
        {
            let end = start + 1 + first_digits + letter_len + 1 + sub_digits;
            return Some((end, text[start..end].to_owned()));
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

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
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
                studies: None,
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

    fn seed_on_disk_fixture(reports: &Path) {
        for sub in [
            "w1530-transfer-supplier",
            "erp-165-cash-advance",
            "pr-3024",
            "roy-88_demo",
            "handling-fee-restyle/mockup",
            "fx-cleanup-mockup",
            "main",
        ] {
            fs::create_dir_all(reports.join(sub)).expect("mkdir");
        }
        let files: &[(&str, &[u8])] = &[
            (
                "w1530-transfer-supplier/mockup.html",
                b"<html><head><title>Transfer Supplier</title></head><body>OK</body></html>",
            ),
            ("erp-165-cash-advance/preview.png", b"fake-png-bytes"),
            ("pr-3024/after-preview.png", b"fake-png-bytes"),
            (
                "roy-88_demo/index.html",
                b"<!doctype html><html><head><title>ROY-88 &middot; Payment review</title>\
                  <style>.card { color: #111827; background: #333; }</style></head>\
                  <body><div class=\"pr-4 w-10\"><h1>Spec for W1577 &amp; #3033</h1></div></body></html>",
            ),
            (
                "handling-fee-restyle/README.md",
                b"# Handling fee restyle\nLinked to W1577, ERP-214, pr-3055 and T1218M.9.\n",
            ),
            (
                "handling-fee-restyle/mockup/Main.dc.html",
                b"<html><head><title>Document</title></head><body><h1>Handling Fee Mockup</h1></body></html>",
            ),
            ("fx-cleanup-mockup/notes.md", b"Notes for W1602 cleanup.\n"),
            (
                "fx-cleanup-mockup/FxRule.dc.html",
                b"<html><body>FX Rule</body></html>",
            ),
            ("main/w999.md", b"# W999 unrelated brief\n"),
            (
                "main/standalone.html",
                b"<html><body>Standalone</body></html>",
            ),
        ];
        for (rel, body) in files {
            fs::write(reports.join(rel), body).expect("write fixture file");
        }
    }

    #[tokio::test]
    async fn on_disk_files_extract_refs_from_paths_html_heads_and_sibling_docs() {
        let dir = tempdir().expect("tempdir");
        let reports = dir.path().join("reports");
        seed_on_disk_fixture(&reports);

        let store = ArtifactStore::with_config(
            ArtifactConfig {
                reports: Some(reports.to_string_lossy().into_owned()),
                handoff: None,
                briefs: None,
                studies: None,
            },
            Duration::from_secs(30),
        );
        let catalog = store.list().await.expect("catalog");
        let by_path = |p: &str| {
            catalog
                .items
                .iter()
                .find(|item| item.path == p)
                .unwrap_or_else(|| panic!("missing item {p}"))
        };

        assert_eq!(
            by_path("reports/w1530-transfer-supplier/mockup.html").refs,
            vec!["W1530"]
        );
        assert_eq!(
            by_path("reports/erp-165-cash-advance/preview.png").refs,
            vec!["ERP-165"]
        );
        assert_eq!(
            by_path("reports/pr-3024/after-preview.png").refs,
            vec!["#3024"]
        );

        let roy = by_path("reports/roy-88_demo/index.html");
        assert_eq!(roy.caption.as_deref(), Some("ROY-88 · Payment review"));
        for expected in ["ROY-88", "W1577", "#3033"] {
            assert!(roy.refs.iter().any(|r| r == expected), "{:?}", roy.refs);
        }
        for forbidden in ["#111827", "#333", "#4"] {
            assert!(
                !roy.refs.iter().any(|r| r == forbidden),
                "unexpected ref {forbidden} in {:?}",
                roy.refs
            );
        }

        let handling = by_path("reports/handling-fee-restyle/mockup/Main.dc.html");
        assert_eq!(handling.group, "handling fee restyle");
        assert_eq!(handling.caption.as_deref(), Some("Handling Fee Mockup"));
        for expected in ["W1577", "ERP-214", "#3055", "T1218M.9"] {
            assert!(
                handling.refs.iter().any(|r| r == expected),
                "expected {expected} in {:?}",
                handling.refs
            );
        }
        assert_eq!(
            by_path("reports/fx-cleanup-mockup/FxRule.dc.html").refs,
            vec!["W1602"]
        );
        assert_eq!(by_path("reports/main/standalone.html").refs.len(), 0);
    }

    async fn seed_reference_sqlite(db: &str) {
        let sync_cmd = serde_json::json!({
            "kind": "sync_workboard",
            "project": "rsh-erp",
            "attempt_at": 1_700_000_000,
            "completed_at": 1_700_000_001,
            "prs": [
                { "n": 3033, "task": "W1577", "title": "ERP-214 Handling fee restyle", "state": "open" },
                { "n": 3008, "task": "W1530", "title": "Transfer supplier pricing", "state": "open" }
            ],
            "tasks": [
                {
                    "id": "W1577",
                    "title": "ERP-214 Handling fee restyle",
                    "next": "Verify ROY-42 after #3033 lands",
                    "state": "in-progress"
                },
                { "id": "W1530", "title": "Transfer supplier pricing", "next": "", "state": "in-progress" }
            ]
        });
        let sync_reply = coord_intake::administer(db, &sync_cmd.to_string()).await;
        assert!(sync_reply.succeeded(), "sync failed: {}", sync_reply.json());

        let oq_cmd = serde_json::json!({
            "kind": "import_owner_work",
            "project": "rsh-erp",
            "questions": [
                {
                    "ref": "T1218M.9",
                    "task_id": "W1577",
                    "prs": "3033",
                    "title": "Approve handling fee spacing?",
                    "status": "open",
                    "created_at": 1_700_000_000,
                    "updated_at": 1_700_000_001
                }
            ]
        });
        let oq_reply = coord_intake::administer(db, &oq_cmd.to_string()).await;
        assert!(
            oq_reply.succeeded(),
            "oq import failed: {}",
            oq_reply.json()
        );
    }

    #[tokio::test]
    async fn catalog_references_populate_bidirectionally_from_sqlite() {
        let dir = tempdir().expect("tempdir");
        let reports = dir.path().join("reports");
        fs::create_dir_all(&reports).expect("mkdir");
        fs::write(reports.join("demo.html"), b"<h1>Demo</h1>").expect("write html");
        let db = dir
            .path()
            .join("coord.sqlite")
            .to_string_lossy()
            .into_owned();
        seed_reference_sqlite(&db).await;

        let store = ArtifactStore::with_config_and_db(
            ArtifactConfig {
                reports: Some(reports.to_string_lossy().into_owned()),
                handoff: None,
                briefs: None,
                studies: None,
            },
            db,
            Duration::from_secs(30),
        );
        let catalog = store.list().await.expect("catalog");

        let expected_w1577: Vec<String> = ["#3033", "ERP-214", "ROY-42", "T1218M.9"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(catalog.references.get("W1577"), Some(&expected_w1577));
        for peer in ["#3033", "ERP-214", "ROY-42", "T1218M.9"] {
            let neighbors = catalog
                .references
                .get(peer)
                .unwrap_or_else(|| panic!("missing peer {peer}"));
            assert!(
                neighbors.iter().any(|r| r == "W1577"),
                "{peer}: {neighbors:?}"
            );
            assert!(neighbors.iter().any(|r| r == "#3033") || peer == "#3033");
        }
        assert_eq!(
            catalog.references.get("W1530"),
            Some(&vec!["#3008".to_owned()])
        );
        assert_eq!(
            catalog.references.get("#3008"),
            Some(&vec!["W1530".to_owned()])
        );
        for (key, neighbors) in &catalog.references {
            assert!(
                !neighbors.contains(key),
                "self-link found for {key}: {neighbors:?}"
            );
        }
    }

    #[tokio::test]
    async fn report_images_in_task_issue_or_design_folders_index_and_refresh_bypasses_ttl() {
        let dir = tempdir().expect("tempdir");
        let reports = dir.path().join("reports");
        for sub in [
            "w1582-field-messages",
            "erp-214-fee",
            "billing-design",
            "checkout/screenshots",
            "misc",
        ] {
            fs::create_dir_all(reports.join(sub)).expect("mkdir");
        }
        for rel in [
            "w1582-field-messages/after.png",
            "erp-214-fee/card.png",
            "billing-design/step1.png",
            "checkout/screenshots/desktop.png",
            "misc/logo.png",
        ] {
            fs::write(reports.join(rel), b"fake-png").expect("write png");
        }

        let store = ArtifactStore::with_config(
            ArtifactConfig {
                reports: Some(reports.to_string_lossy().into_owned()),
                handoff: None,
                briefs: None,
                studies: None,
            },
            Duration::from_secs(300),
        );
        let first = store.list().await.expect("initial catalog");
        let first_paths: Vec<&str> = first.items.iter().map(|i| i.path.as_str()).collect();
        for expected in [
            "reports/w1582-field-messages/after.png",
            "reports/erp-214-fee/card.png",
            "reports/billing-design/step1.png",
            "reports/checkout/screenshots/desktop.png",
        ] {
            assert!(
                first_paths.contains(&expected),
                "expected {expected} in {first_paths:?}"
            );
        }
        assert!(
            !first_paths.contains(&"reports/misc/logo.png"),
            "unrelated image should stay excluded: {first_paths:?}"
        );
        let w1582 = first
            .items
            .iter()
            .find(|i| i.path == "reports/w1582-field-messages/after.png")
            .expect("w1582 png");
        assert_eq!(w1582.refs, vec!["W1582"]);

        fs::write(reports.join("w1582-field-messages/mobile.png"), b"new-png")
            .expect("write new png");
        let still_cached = store.list().await.expect("cached catalog");
        assert!(
            !still_cached
                .items
                .iter()
                .any(|i| i.path == "reports/w1582-field-messages/mobile.png")
        );

        let refreshed = store
            .list_with_mode(CacheMode::Refresh)
            .await
            .expect("refreshed catalog");
        assert!(
            refreshed
                .items
                .iter()
                .any(|i| i.path == "reports/w1582-field-messages/mobile.png")
        );
    }

    #[tokio::test]
    async fn artifact_store_invalidate_exposes_uploaded_file_immediately_with_matching_file_id() {
        let dir = tempdir().expect("tempdir");
        let reports = dir.path().join("reports");
        fs::create_dir_all(&reports).expect("mkdir");

        let store = ArtifactStore::with_config(
            ArtifactConfig {
                reports: Some(reports.to_string_lossy().into_owned()),
                handoff: None,
                briefs: None,
                studies: None,
            },
            Duration::from_secs(300),
        );
        let initial = store.list().await.expect("initial catalog");
        assert!(initial.items.is_empty());

        let tiny_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let stored = coord_intake::mockup_sync::store_uploaded_artifact(
            &reports,
            "w1582-instant",
            "after.png",
            tiny_png_b64,
        )
        .expect("store uploaded png");

        // Without invalidation, the 300s cache would still return None (404).
        assert!(
            store.read(&stored.file_id).await.is_none(),
            "stale cache should not yet see uploaded file"
        );

        store.invalidate();

        let fetched = store
            .read(&stored.file_id)
            .await
            .expect("invalidated cache must serve uploaded file immediately");
        assert_eq!(fetched.content_type, "image/png");
        assert_eq!(fetched.data.len(), stored.bytes);

        let catalog = store.list().await.expect("rebuilt catalog");
        let item = catalog
            .items
            .iter()
            .find(|i| i.path == stored.path)
            .expect("uploaded file present in catalog");
        assert_eq!(item.id, stored.file_id);
    }

    #[tokio::test]
    async fn artifact_store_ignores_stale_owner_questions_html() {
        let dir = tempdir().expect("tempdir");
        let reports = dir.path().join("reports");
        fs::create_dir_all(reports.join("legacy-mockup")).expect("mkdir");
        fs::write(
            reports.join("legacy-mockup/real.html"),
            b"<html><body>Real</body></html>",
        )
        .expect("write real html");
        // Write both a parseable legacy export referencing a phantom missing file AND an unparseable
        // export — neither should pollute the catalog or emit warnings.
        let legacy_html = concat!(
            "<!doctype html><script>\n",
            "const D=[{\"ref\":\"Q1\",\"title\":\"Old question\",\"status\":\"answered\",",
            "\"answer\":\"Yes\",\"imgs\":[[\"legacy-mockup/phantom.png\",\"Ghost caption\"]],",
            "\"body\":\"See legacy-mockup/missing.html\"}];const S={};\n",
            "</script>"
        );
        fs::write(reports.join("owner-questions.html"), legacy_html)
            .expect("write legacy owner-questions.html");

        let store = ArtifactStore::with_config(
            ArtifactConfig {
                reports: Some(reports.to_string_lossy().into_owned()),
                handoff: None,
                briefs: None,
                studies: None,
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
        assert_eq!(paths, vec!["reports/legacy-mockup/real.html"]);

        // Corrupt owner-questions.html must also be ignored with no warning.
        fs::write(reports.join("owner-questions.html"), b"not valid export").expect("corrupt");
        store.invalidate();
        let after = store.list().await.expect("catalog after corrupt");
        assert!(after.warnings.is_empty(), "warnings: {:?}", after.warnings);
    }

    #[tokio::test]
    async fn studies_root_indexes_serves_extracts_study_refs_and_rejects_symlinks() {
        let dir = tempdir().expect("tempdir");
        let studies = dir.path().join("studies");
        fs::create_dir_all(studies.join("PLN-001")).expect("mkdir pln");
        fs::create_dir_all(studies.join("AUD-042")).expect("mkdir aud");
        fs::create_dir_all(studies.join("RES-007")).expect("mkdir res");

        let arch_md = b"# PLN-001 Architecture\nCovers W1577 and #3033.\n";
        fs::write(studies.join("PLN-001/ARCHITECTURE.md"), arch_md).expect("write md");
        fs::write(studies.join("PLN-001/diagram.svg"), b"<svg/>").expect("write svg");
        fs::write(studies.join("PLN-001/notes.txt"), b"ignored").expect("write txt");
        fs::write(
            studies.join("AUD-042/summary.htm"),
            b"<html><head><title>CI Audit</title></head><body>ERP-214</body></html>",
        )
        .expect("write htm");
        fs::write(studies.join("RES-007/chart.webp"), b"fake-webp").expect("write webp");

        let external = dir.path().join("outside.md");
        fs::write(&external, b"secret outside").expect("write external");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&external, studies.join("PLN-001/link.md"))
                .expect("symlink");
            fs::hard_link(&external, studies.join("PLN-001/hard.md")).expect("hardlink");
        }

        let store = ArtifactStore::with_config(
            ArtifactConfig {
                reports: None,
                handoff: None,
                briefs: None,
                studies: Some(studies.to_string_lossy().into_owned()),
            },
            Duration::from_secs(30),
        );
        let catalog = store.list().await.expect("catalog");
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert_eq!(
            catalog.roots.studies.as_deref(),
            Some(studies.to_string_lossy().as_ref())
        );

        let by_path = |p: &str| {
            catalog
                .items
                .iter()
                .find(|item| item.path == p)
                .unwrap_or_else(|| panic!("missing item {p}"))
        };

        let md_item = by_path("studies/PLN-001/ARCHITECTURE.md");
        assert_eq!(md_item.kind, "html");
        assert!(md_item.refs.contains(&"PLN-001".to_owned()));
        assert!(md_item.refs.contains(&"W1577".to_owned()));
        assert!(md_item.refs.contains(&"#3033".to_owned()));
        let expected_id =
            coord_intake::mockup_sync::compute_study_file_id(&studies, "PLN-001/ARCHITECTURE.md")
                .expect("expected study file id");
        assert_eq!(md_item.id, expected_id);

        let md_file = store.read(&md_item.id).await.expect("read md");
        assert_eq!(md_file.content_type, "text/markdown; charset=utf-8");
        assert_eq!(md_file.data, arch_md);

        let svg_item = by_path("studies/PLN-001/diagram.svg");
        assert_eq!(svg_item.kind, "image");
        let svg_file = store.read(&svg_item.id).await.expect("read svg");
        assert_eq!(svg_file.content_type, "image/svg+xml");

        let htm_item = by_path("studies/AUD-042/summary.htm");
        assert_eq!(htm_item.kind, "html");
        assert!(htm_item.refs.contains(&"AUD-042".to_owned()));
        assert!(htm_item.refs.contains(&"ERP-214".to_owned()));

        let webp_item = by_path("studies/RES-007/chart.webp");
        assert_eq!(webp_item.kind, "image");
        assert!(webp_item.refs.contains(&"RES-007".to_owned()));

        // Symlinks, hardlinks, and non-allowlisted extensions must be excluded.
        assert!(!catalog.items.iter().any(|i| i.path.ends_with("link.md")));
        assert!(!catalog.items.iter().any(|i| i.path.ends_with("hard.md")));
        assert!(!catalog.items.iter().any(|i| i.path.ends_with("notes.txt")));

        // Study refs appear in catalog.references without self-links.
        let pln_links = catalog
            .references
            .get("PLN-001")
            .expect("PLN-001 in catalog.references");
        assert!(pln_links.contains(&"W1577".to_owned()), "{pln_links:?}");
        assert!(pln_links.contains(&"#3033".to_owned()), "{pln_links:?}");
        assert!(catalog.references.contains_key("AUD-042"));
        assert!(catalog.references.contains_key("RES-007"));
        for (key, neighbors) in &catalog.references {
            assert!(
                !neighbors.contains(key),
                "self-link found for {key}: {neighbors:?}"
            );
        }
    }
}
