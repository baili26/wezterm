//! The snippet palette: scan a directory of snippet files, search them, and
//! insert the selected one into a pane.
//!
//! Personal-fork feature.  Snippets are plain files; the first `---` block is
//! optional front matter:
//!
//! ```text
//! ---
//! title: 查看某命名空间的 pod
//! desc: 宽格式列出
//! tags: [k8s, pod]
//! kind: command
//! danger: true
//! pin: true
//! ---
//! kubectl -n ? get pod -o wide
//! ```
//!
//! A single `?` in a *single-line* snippet marks where the cursor should
//! land after insertion; `??` is a literal `?`.  Multi-line snippets never
//! move the cursor: getting back to a line in the middle needs up-arrow
//! presses, which are unreliable across soft-wrap and wide characters.
use crate::overlay::selector::{matcher_pattern, matcher_score};
use crate::termwindow::list_preview::{
    display_width, truncate_to_width, AcceptCtx, InputMode, ListPreviewSource, ListRowText,
    PreviewLine, Span,
};
use frecency::Frecency;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use wezterm_term::{KeyCode, KeyModifiers};

/// The marker that names the cursor landing spot in a single-line snippet.
///
/// `$|$` rather than a bare `?`: prompt strings and shell globs legitimately
/// contain `?`, which made `?` unusable as a marker.
pub const PLACEHOLDER: &str = "$|$";

#[derive(Debug, Clone)]
pub struct Snippet {
    /// Absolute path
    pub abs_path: PathBuf,
    /// Path relative to the snippet directory; also the identity used for
    /// frecency so renaming the directory doesn't lose history.
    pub rel: String,
    pub title: String,
    pub desc: String,
    pub tags: Vec<String>,
    pub kind: String,
    pub danger: bool,
    pub pin: bool,
    /// Body with the placeholder removed, ready to insert.
    pub text: String,
    /// Body as written, with the placeholder still in place.  Used by the
    /// preview so the landing spot is visible.
    pub display_text: String,
    /// Body with `#|` comment lines removed but the placeholder still in
    /// place.  Inserted when `placeholder = false`: comments must never reach
    /// the pane.
    pub insert_display_text: String,
    /// Number of characters between the placeholder and the end of the line.
    /// `None` when the snippet has no placeholder, is multi-line, or the
    /// feature is disabled.
    pub chars_after: Option<usize>,
    pub is_multiline: bool,
}

impl Snippet {
    /// Preview block: the metadata header, a short rule, then the body.
    ///
    /// `show_meta` controls the header; `Ctrl+I` toggles it at runtime, which
    /// is why the header can afford to be complete: people who don't want the
    /// vertical cost turn it off once and keep it off.
    pub fn preview_lines(&self, width: usize, wrap: bool, show_meta: bool) -> Vec<PreviewLine> {
        let mut out: Vec<PreviewLine> = vec![];

        if show_meta {
            out.push(meta_line("title:", &self.title, width));
            out.push(meta_line("path:", &self.rel, width));
            if !self.tags.is_empty() {
                out.push(meta_line("tags:", &self.tags.join(", "), width));
            }
            if !self.desc.is_empty() {
                out.push(meta_line("desc:", &self.desc, width));
            }
            let mut flags = vec![self.kind.clone()];
            if self.pin {
                flags.push("pinned".to_string());
            }
            if self.danger {
                flags.push("danger".to_string());
            }
            if self.is_multiline {
                flags.push("multiline".to_string());
            }
            out.push(meta_line("kind:", &flags.join(" "), width));
            if let Some(after) = self.chars_after {
                // Where the cursor lands: 1-based column of the marker in the
                // body as written.  `self.text` is the body with the marker
                // already removed, so back up over the characters that
                // followed it.
                let column = self.text.chars().count() - after + 1;
                out.push(meta_line("cursor:", &format!("column {column}"), width));
            }
            let rule_w = (width / 2).max(4).min(width);
            out.push(vec![Span::dim("\u{2500}".repeat(rule_w))]);
        }

        for line in self.display_text.lines() {
            // A comment line stays dim across all of its wrapped segments.
            let is_comment = is_comment_line(line);
            if wrap {
                for part in wrap_line(line, width) {
                    out.push(if is_comment {
                        vec![Span::dim(part)]
                    } else {
                        Self::placeholder_spans(&part, 0)
                    });
                }
            } else {
                let part = truncate_to_width(line, width);
                out.push(if is_comment {
                    vec![Span::dim(part)]
                } else {
                    Self::placeholder_spans(&part, 0)
                });
            }
        }
        out
    }

    /// Split one preview line so the placeholder marker is highlighted.
    fn placeholder_spans(line: &str, _width: usize) -> PreviewLine {
        match line.find(PLACEHOLDER) {
            Some(pos) => {
                let mut spans = vec![];
                let before = &line[..pos];
                let after = &line[pos + PLACEHOLDER.len()..];
                if !before.is_empty() {
                    spans.push(Span::normal(before.to_string()));
                }
                spans.push(Span::highlight(PLACEHOLDER.to_string()));
                if !after.is_empty() {
                    spans.push(Span::normal(after.to_string()));
                }
                spans
            }
            None => vec![Span::normal(line.to_string())],
        }
    }
}

/// One `label: value` line of the preview header.
///
/// The label is dim and padded to a fixed width so the values line up in a
/// column; the value keeps the normal color so it reads as the content.
fn meta_line(label: &str, value: &str, width: usize) -> PreviewLine {
    // Pad to the longest label (`cursor:`) so every value starts in the
    // same column.
    let label = format!("{label:<8}");
    let label_w = display_width(&label);
    if label_w >= width {
        return vec![Span::dim(truncate_to_width(&label, width))];
    }
    let value = truncate_to_width(value, width - label_w);
    vec![Span::dim(label), Span::normal(value)]
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let mut out = vec![];
    let mut cur = String::new();
    let mut w = 0;
    for c in line.chars() {
        let cw = display_width(&c.to_string());
        if w + cw > width && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            w = 0;
        }
        cur.push(c);
        w += cw;
    }
    out.push(cur);
    out
}

// ---------------------------------------------------------------------
// Front matter
// ---------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct FrontMatter {
    pub title: Option<String>,
    pub desc: Option<String>,
    pub tags: Vec<String>,
    pub kind: Option<String>,
    pub danger: Option<bool>,
    pub pin: Option<bool>,
}

impl FrontMatter {
    fn has_known_key(&self) -> bool {
        self.title.is_some()
            || self.desc.is_some()
            || !self.tags.is_empty()
            || self.kind.is_some()
            || self.danger.is_some()
            || self.pin.is_some()
    }
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 {
        let first = s.as_bytes()[0];
        let last = s.as_bytes()[s.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// Interpret a y/n (or true/false) answer for a boolean metadata field.
fn parse_bool_text(text: &str) -> &'static str {
    match text.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" | "true" | "1" | "on" => "true",
        _ => "false",
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Some(true),
        "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_list(s: &str) -> Vec<String> {
    let s = s.trim();
    let inner = if s.starts_with('[') && s.ends_with(']') {
        &s[1..s.len() - 1]
    } else {
        s
    };
    inner
        .split(',')
        .map(|t| unquote(t.trim()))
        .filter(|t| !t.is_empty())
        .collect()
}

/// Split an optional front-matter block off the front of `body`.
///
/// Only treats the leading `---` block as front matter when it actually
/// contains one of the keys we understand, so a k8s yaml file that legitimately
/// begins with `---` is not mistaken for metadata.
pub fn split_front_matter(body: &str) -> (FrontMatter, String) {
    let normalized = body.replace("\r\n", "\n");
    let rest = match normalized.strip_prefix("---\n") {
        Some(rest) => rest,
        None => return (FrontMatter::default(), normalized),
    };
    let end = match rest.find("\n---\n") {
        Some(idx) => idx,
        None => match rest.find("\n---") {
            // a file that is only front matter, with no trailing newline
            Some(idx) if rest[idx + 4..].trim().is_empty() => idx,
            _ => return (FrontMatter::default(), normalized),
        },
    };

    let meta_text = &rest[..end];
    let after = {
        let tail = &rest[end + 4..];
        tail.strip_prefix('\n').unwrap_or(tail).to_string()
    };

    let mut meta = FrontMatter::default();
    for line in meta_text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once(':') {
            Some(kv) => kv,
            None => continue,
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "title" => meta.title = Some(unquote(value)),
            "desc" | "description" => meta.desc = Some(unquote(value)),
            "tags" | "tag" => meta.tags = parse_list(value),
            "kind" => meta.kind = Some(unquote(value)),
            "danger" => meta.danger = parse_bool(value),
            "pin" | "pinned" | "favorite" => meta.pin = parse_bool(value),
            _ => {}
        }
    }

    if !meta.has_known_key() {
        return (FrontMatter::default(), normalized);
    }

    (meta, after)
}

/// Replace (or insert) one front-matter key, leaving every other line alone.
pub fn set_front_matter_key(body: &str, key: &str, value: &str) -> String {
    let normalized = body.replace("\r\n", "\n");
    let (meta, after) = split_front_matter(&normalized);
    if !meta.has_known_key() {
        // No front matter yet: prepend a new block.
        return format!("---\n{key}: {value}\n---\n{normalized}");
    }

    // Re-derive the metadata block boundaries so we can rewrite only the
    // matching line.
    let header_len = 4; // "---\n"
    let rest = &normalized[header_len..];
    let end = rest.find("\n---\n").or_else(|| rest.find("\n---")).unwrap();
    let meta_text = &rest[..end];
    let tail = &rest[end + 4..];
    let tail = tail.strip_prefix('\n').unwrap_or(tail);

    let mut rewritten = String::new();
    let mut found = false;
    for line in meta_text.lines() {
        let line_key = line
            .split_once(':')
            .map(|(k, _)| k.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if line_key == key.to_ascii_lowercase() {
            rewritten.push_str(&format!("{key}: {value}\n"));
            found = true;
        } else {
            rewritten.push_str(line);
            rewritten.push('\n');
        }
    }
    if !found {
        rewritten.push_str(&format!("{key}: {value}\n"));
    }

    let _ = after;
    format!("---\n{rewritten}---\n{tail}")
}

// ---------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------

fn guess_kind(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".json")
        || lower.ends_with(".toml")
        || lower.ends_with(".conf")
    {
        "config".to_string()
    } else {
        "command".to_string()
    }
}

/// Extract the placeholder from a body.
///
/// Returns `(text_without_marker, display_text, chars_after)`.  `chars_after`
/// is `None` when there is no marker.  Only a single-line body is eligible:
/// getting back to a line in the middle needs up-arrow presses, which are
/// unreliable across soft-wrap and wide characters.
fn extract_placeholder(text: &str) -> (String, String, Option<usize>) {
    if text.contains('\n') {
        return (text.to_string(), text.to_string(), None);
    }
    let Some(pos) = text.find(PLACEHOLDER) else {
        return (text.to_string(), text.to_string(), None);
    };
    let before = &text[..pos];
    let after = &text[pos + PLACEHOLDER.len()..];
    let removed = format!("{before}{after}");
    (removed, text.to_string(), Some(after.chars().count()))
}

/// A body line that exists only for the human reader.  `#|` was chosen over
/// `#`/`--`/`//` so a real comment in the target language is still inserted.
fn is_comment_line(line: &str) -> bool {
    line.trim_start().starts_with("#|")
}

/// Split a body into `(preview text, insert text)`: comment lines stay in the
/// preview but are dropped from what is inserted.
fn split_comment_lines(body: &str) -> (String, String) {
    let mut display = Vec::new();
    let mut insert = Vec::new();
    for line in body.lines() {
        display.push(line);
        if !is_comment_line(line) {
            insert.push(line);
        }
    }
    (
        display.join("\n"),
        insert.join("\n").trim_end_matches('\n').to_string(),
    )
}

fn parse_file(dir: &Path, rel: &str) -> Option<Snippet> {
    let abs_path = dir.join(rel);
    let body = std::fs::read_to_string(&abs_path).ok()?;
    let (meta, raw_text) = split_front_matter(&body);
    // Keep blank lines inside the body, but drop a trailing newline.
    let raw_text = raw_text.trim_end_matches('\n').to_string();
    let (display_text, insert_display_text) = split_comment_lines(&raw_text);
    if insert_display_text.trim().is_empty() {
        // A snippet with no insertable body is not usable: skip it entirely,
        // otherwise it shows up as an untitled empty row.
        return None;
    }

    let is_multiline = insert_display_text.contains('\n');
    let (text, _, chars_after) = extract_placeholder(&insert_display_text);

    Some(Snippet {
        abs_path,
        rel: rel.to_string(),
        title: meta
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| rel.to_string()),
        desc: meta.desc.clone().unwrap_or_default(),
        tags: meta.tags.clone(),
        kind: meta.kind.clone().unwrap_or_else(|| guess_kind(rel)),
        danger: meta.danger.unwrap_or(false),
        pin: meta.pin.unwrap_or(false),
        text,
        display_text,
        insert_display_text,
        chars_after,
        is_multiline,
    })
}

/// Maximum directory depth for the folder picker.  `scan()` keeps files up to
/// depth 4, so a folder at depth 4 would hide a moved file.
const FOLDER_MAX_DEPTH: usize = 3;
/// `.trash/` adds one path level to every moved snippet.
const TRASH_MAX_DEPTH: usize = 5;

/// Read every snippet under `dir`.  Directories such as `.trash/` are skipped.
pub fn scan(dir: &Path) -> Vec<Snippet> {
    scan_depth(dir, 4)
}

fn scan_depth(dir: &Path, max_depth: usize) -> Vec<Snippet> {
    let mut out = vec![];
    let walker = walkdir::WalkDir::new(dir)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            // Skip hidden files/directories such as `.trash/`; `inbox/` is
            // deliberately included so newly created snippets show up.
            e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.')
        });

    for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = match entry.path().strip_prefix(dir) {
            Ok(rel) => rel.to_string_lossy().to_string(),
            Err(_) => continue,
        };
        if let Some(snippet) = parse_file(dir, &rel) {
            out.push(snippet);
        }
    }

    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    out
}

/// Real folders a snippet can be moved into, relative to the snippet dir.
/// `""` is the root entry.
fn scan_folders(dir: &Path) -> Vec<String> {
    let mut out = vec![String::new()];
    let walker = walkdir::WalkDir::new(dir)
        .min_depth(1)
        .max_depth(FOLDER_MAX_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'));

    for entry in walker.flatten() {
        if !entry.file_type().is_dir() {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(dir) {
            out.push(rel.to_string_lossy().to_string());
        }
    }

    out.sort();
    out.dedup();
    out
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Turn a title into a readable file name: CJK and alphanumerics are kept,
/// everything else (spaces, `-`, `|`, quotes, slashes, ...) collapses to a
/// single `-`.  Empty results let the caller fall back to a timestamp.
fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in title.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        } else {
            pending_dash = true;
        }
    }
    let truncated: String = out.chars().take(48).collect();
    truncated.trim_end_matches('-').to_string()
}

/// Append `-2`, `-3`, ... before the extension until the path is free.
fn unique_path(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "snippet".to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut n = 2u32;
    loop {
        let candidate = path.with_file_name(format!("{stem}-{n}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

/// True for the `inbox/1794896149.snip` names created by older versions.
fn is_timestamp_stem(rel: &str) -> bool {
    let stem = Path::new(rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    !stem.is_empty() && stem.len() <= 12 && stem.chars().all(|c| c.is_ascii_digit())
}

/// The slug used when moving a numeric-timestamp file: its real front-matter
/// title, else the first insertable body line, else empty (keep the name).
fn snippet_file_slug(snippet: &Snippet) -> String {
    if snippet.title != snippet.rel {
        let slug = slugify(&snippet.title);
        if !slug.is_empty() {
            return slug;
        }
    }
    snippet
        .insert_display_text
        .lines()
        .find(|line| !line.trim().is_empty() && !is_comment_line(line))
        .map(|line| slugify(line.trim()))
        .unwrap_or_default()
}

/// Validate a folder typed into the picker; returns the normalized rel path.
fn valid_new_folder(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() || Path::new(input).is_absolute() {
        return None;
    }
    let name = input.trim_matches('/');
    if name.is_empty() {
        return None;
    }
    for comp in Path::new(name).components() {
        match comp {
            std::path::Component::Normal(part) if !part.to_string_lossy().starts_with('.') => {}
            _ => return None,
        }
    }
    Some(name.to_string())
}

// ---------------------------------------------------------------------
// Frecency
// ---------------------------------------------------------------------

#[derive(Serialize, Deserialize, Debug, Clone)]
struct Recent {
    rel: String,
    frecency: Frecency,
}

fn recent_file_name() -> PathBuf {
    config::DATA_DIR.join("snippet-frecency.json")
}

fn load_recents() -> Vec<Recent> {
    std::fs::File::open(recent_file_name())
        .ok()
        .and_then(|f| serde_json::from_reader::<_, Vec<Recent>>(f).ok())
        .unwrap_or_default()
}

fn save_recent(rel: &str) {
    let mut recents = load_recents();
    if let Some(recent) = recents.iter_mut().find(|r| r.rel == rel) {
        recent.frecency.register_access();
    } else {
        let mut frecency = Frecency::new();
        frecency.register_access();
        recents.push(Recent {
            rel: rel.to_string(),
            frecency,
        });
    }
    if let Ok(json) = serde_json::to_string(&recents) {
        if let Err(err) = std::fs::write(recent_file_name(), json) {
            log::error!("snippet: failed to save frecency: {err:#}");
        }
    }
}

// ---------------------------------------------------------------------
// Filtering
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    /// `#tag`
    Tag(String),
    /// `@dir`
    Dir(String),
    /// `kind:command`
    Kind(String),
    /// `!`
    Danger,
    /// `/text` — also search the body
    Body(String),
    /// Free text, fuzzy matched
    Fuzzy(String),
}

fn parse_query(query: &str) -> Vec<Term> {
    let mut terms = vec![];
    for raw in query.split_whitespace() {
        if raw == "!" {
            terms.push(Term::Danger);
        } else if let Some(rest) = raw.strip_prefix('#') {
            if !rest.is_empty() {
                terms.push(Term::Tag(rest.to_ascii_lowercase()));
            }
        } else if let Some(rest) = raw.strip_prefix('@') {
            if !rest.is_empty() {
                terms.push(Term::Dir(rest.to_ascii_lowercase()));
            }
        } else if let Some(rest) = raw.strip_prefix('/') {
            if !rest.is_empty() {
                terms.push(Term::Body(rest.to_ascii_lowercase()));
            }
        } else if let Some(rest) = raw.strip_prefix("kind:") {
            if !rest.is_empty() {
                terms.push(Term::Kind(rest.to_ascii_lowercase()));
            }
        } else {
            terms.push(Term::Fuzzy(raw.to_string()));
        }
    }
    terms
}

fn dir_of(rel: &str) -> &str {
    match rel.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    }
}

fn score_snippet(snippet: &Snippet, terms: &[Term]) -> Option<u32> {
    let mut score = 0u32;
    for term in terms {
        match term {
            Term::Danger => {
                if !snippet.danger {
                    return None;
                }
            }
            Term::Tag(tag) => {
                let hit = snippet
                    .tags
                    .iter()
                    .any(|t| t.to_ascii_lowercase().contains(tag.as_str()))
                    || dir_of(&snippet.rel)
                        .to_ascii_lowercase()
                        .contains(tag.as_str());
                if !hit {
                    return None;
                }
                score += 50;
            }
            Term::Dir(dir) => {
                if !snippet.rel.to_ascii_lowercase().starts_with(dir.as_str()) {
                    return None;
                }
                score += 50;
            }
            Term::Kind(kind) => {
                if !snippet.kind.to_ascii_lowercase().contains(kind.as_str()) {
                    return None;
                }
                score += 50;
            }
            Term::Body(text) => {
                if !snippet.text.to_ascii_lowercase().contains(text.as_str()) {
                    return None;
                }
                score += 50;
            }
            Term::Fuzzy(text) => {
                // Match field by field, best one wins.  Concatenating the
                // fields let characters come from different places - `tmux`
                // matched "systemctl ..." via `t`,`m`,`u` in the title and
                // `x` in the file name - so the row appeared with a partial
                // highlight or none at all and there was no way to tell why
                // it matched.
                //
                // The file name is left out on purpose: `k8s` used to hit
                // "kubectl get pods ..." through `8` and `s` in
                // "inbox/1794896149.snip".  An untitled snippet still matches
                // by file name, because its title *is* the path.
                let tags = snippet.tags.join(" ");
                let pattern = matcher_pattern(text);
                let best = [
                    snippet.title.as_str(),
                    snippet.desc.as_str(),
                    tags.as_str(),
                    dir_of(&snippet.rel),
                ]
                .into_iter()
                .filter_map(|field| matcher_score(&pattern, field))
                .max()?;
                score = score.saturating_add(best);
            }
        }
    }
    Some(score)
}

// ---------------------------------------------------------------------
// The source
// ---------------------------------------------------------------------

/// Which list the modal is showing.  `Snippets` always keeps the main scan so
/// the folder picker can look up the item being moved.
#[derive(Debug, Clone, PartialEq, Eq)]
enum View {
    Snippets,
    Trash,
    Folders { from_rel: String },
}

/// A management action waiting for the shared `Confirm` prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingAction {
    Trash(String),
    Purge(String),
    EmptyTrash,
}

pub struct SnippetSource {
    dir: PathBuf,
    snippets: RefCell<Vec<Snippet>>,
    trash_items: RefCell<Vec<Snippet>>,
    folders: RefCell<Vec<String>>,
    /// Last folder-picker query, used to label the "new folder" row.
    folder_query: RefCell<String>,
    recents: RefCell<HashMap<String, f64>>,
    trash_enabled: bool,
    view: RefCell<View>,
    /// Bumped whenever the visible data changes, so the modal re-filters even
    /// when the query string is unchanged.
    generation: RefCell<u64>,
    /// Body captured for a pending `Ctrl+N`, waiting for the title prompt.
    pending_body: RefCell<Option<String>>,
    /// Management action picked for a pending `Confirm`.
    pending_action: RefCell<Option<PendingAction>>,
    /// Which metadata field the pending prompt is editing.
    pending_meta: RefCell<Option<MetaField>>,
    /// The item the metadata edit applies to.
    pending_meta_target: RefCell<Option<usize>>,
}

/// The fields `Ctrl+T` walks through, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MetaField {
    Title,
    Tags,
    Desc,
    Pin,
    Danger,
}

impl MetaField {
    fn key(&self) -> &'static str {
        match self {
            MetaField::Title => "title",
            MetaField::Tags => "tags",
            MetaField::Desc => "desc",
            MetaField::Pin => "pin",
            MetaField::Danger => "danger",
        }
    }

    fn next(&self) -> Option<MetaField> {
        match self {
            MetaField::Title => Some(MetaField::Tags),
            MetaField::Tags => Some(MetaField::Desc),
            MetaField::Desc => Some(MetaField::Pin),
            MetaField::Pin => Some(MetaField::Danger),
            MetaField::Danger => None,
        }
    }

    fn prompt(&self) -> &'static str {
        match self {
            MetaField::Title => "title",
            MetaField::Tags => "tags (comma separated)",
            MetaField::Desc => "description",
            MetaField::Pin => "pinned? [y/N]",
            MetaField::Danger => "danger? [y/N]",
        }
    }
}

impl SnippetSource {
    pub fn new(dir: PathBuf, placeholder_enabled: bool, trash_enabled: bool) -> Self {
        let _ = placeholder_enabled;
        let recents = load_recents()
            .into_iter()
            .map(|r| (r.rel, r.frecency.score()))
            .collect();
        let snippets = scan(&dir);
        let trash_items = scan_depth(&dir.join(".trash"), TRASH_MAX_DEPTH);
        let folders = scan_folders(&dir);
        Self {
            dir,
            snippets: RefCell::new(snippets),
            trash_items: RefCell::new(trash_items),
            folders: RefCell::new(folders),
            folder_query: RefCell::new(String::new()),
            recents: RefCell::new(recents),
            trash_enabled,
            view: RefCell::new(View::Snippets),
            generation: RefCell::new(0),
            pending_body: RefCell::new(None),
            pending_action: RefCell::new(None),
            pending_meta: RefCell::new(None),
            pending_meta_target: RefCell::new(None),
        }
    }

    fn trash_dir(&self) -> PathBuf {
        self.dir.join(".trash")
    }

    /// Switch lists and refresh everything.  Callers that also change the
    /// query set `ctx.clear_query`; this only resets the data.
    fn set_view(&self, view: View) {
        *self.view.borrow_mut() = view;
        self.rescan();
    }

    fn bump_generation(&self) {
        *self.generation.borrow_mut() += 1;
    }

    /// Rename a frecency key after a move/restore so usage history survives.
    fn rename_recent(&self, old: &str, new: &str) {
        if old == new {
            return;
        }
        let old_score = self.recents.borrow_mut().remove(old);
        if let Some(score) = old_score {
            self.recents.borrow_mut().insert(new.to_string(), score);
        }
        let mut recents = load_recents();
        if let Some(recent) = recents.iter_mut().find(|r| r.rel == old) {
            recent.rel = new.to_string();
            if let Ok(json) = serde_json::to_string(&recents) {
                if let Err(err) = std::fs::write(recent_file_name(), json) {
                    log::error!("snippet: failed to rewrite frecency: {err:#}");
                }
            }
        }
    }

    fn start_metadata_prompt(&self, ctx: &mut AcceptCtx, idx: usize) {
        let snippet = match self.snippet(idx) {
            Some(s) => s,
            None => return,
        };
        let field = MetaField::Title;
        let current = snippet.title.clone();
        *self.pending_meta.borrow_mut() = Some(field.clone());
        *self.pending_meta_target.borrow_mut() = Some(idx);
        ctx.prompt_for(
            format!("{} (esc to cancel)", field.prompt()),
            current,
            Some(idx),
        );
    }

    fn advance_metadata(&self, ctx: &mut AcceptCtx, idx: usize, field: &MetaField) {
        let next = match field.next() {
            Some(next) => next,
            None => {
                *self.pending_meta.borrow_mut() = None;
                *self.pending_meta_target.borrow_mut() = None;
                self.rescan();
                return;
            }
        };
        let snippet = match self.snippet(idx) {
            Some(s) => s,
            None => {
                *self.pending_meta.borrow_mut() = None;
                return;
            }
        };
        let current = match next {
            MetaField::Title => snippet.title.clone(),
            MetaField::Tags => snippet.tags.join(", "),
            MetaField::Desc => snippet.desc.clone(),
            MetaField::Pin => if snippet.pin { "y" } else { "n" }.to_string(),
            MetaField::Danger => if snippet.danger { "y" } else { "n" }.to_string(),
        };
        *self.pending_meta.borrow_mut() = Some(next.clone());
        ctx.prompt_for(
            format!("{} (esc to cancel)", next.prompt()),
            current,
            Some(idx),
        );
    }

    fn update_metadata(&self, snippet: &Snippet, key: &str, value: &str) -> anyhow::Result<()> {
        let body = std::fs::read_to_string(&snippet.abs_path)?;
        let updated = set_front_matter_key(&body, key, value);
        std::fs::write(&snippet.abs_path, updated)?;
        // Re-read so the next metadata prompt shows the new values and the
        // list reflects the change.
        self.rescan();
        Ok(())
    }

    fn snippet(&self, idx: usize) -> Option<Snippet> {
        self.snippets.borrow().get(idx).cloned()
    }

    fn write_text(&self, ctx: &mut AcceptCtx, snippet: &Snippet, exec: bool) {
        if !ctx.paste(&snippet.text) {
            ctx.notify_inline("could not insert: no usable pane");
            return;
        }

        let mut can_exec = exec;
        if snippet.danger {
            // The panel is closed by now, so the footer cannot carry this:
            // always surface it as a desktop notification.
            ctx.notify_always(format!(
                "danger snippet \"{}\": inserted but not run. Press enter to run it.",
                snippet.title
            ));
            can_exec = false;
        }
        if let Some(after) = snippet.chars_after {
            ctx.move_cursor_left(after);
            if exec {
                ctx.notify_inline("snippet has a cursor placeholder; inserted but not run");
            }
            can_exec = false;
        }

        if can_exec {
            ctx.submit_line();
        }

        save_recent(&snippet.rel);
        let mut frecency = Frecency::new();
        frecency.register_access();
        self.recents
            .borrow_mut()
            .insert(snippet.rel.clone(), frecency.score());
    }

    fn create(&self, title: &str, body: &str) -> Option<String> {
        let inbox = self.dir.join("inbox");
        if let Err(err) = std::fs::create_dir_all(&inbox) {
            log::error!("snippet: create inbox: {err:#}");
            return None;
        }
        let mut slug = slugify(title);
        if slug.is_empty() {
            slug = now_secs().to_string();
        }
        let path = unique_path(inbox.join(format!("{slug}.snip")));
        let name = path.file_name()?.to_string_lossy().to_string();
        let quoted = title.replace('"', "'");
        let body = body.trim_end();
        if body.trim().is_empty() {
            log::error!("snippet: refusing to create an empty snippet");
            return None;
        }
        let content = format!("---\ntitle: \"{quoted}\"\n---\n{body}\n");
        if let Err(err) = std::fs::write(&path, content) {
            log::error!("snippet: write {path:?}: {err:#}");
            return None;
        }
        self.rescan();
        Some(format!("inbox/{name}"))
    }

    pub fn trash(&self, rel: &str) -> anyhow::Result<PathBuf> {
        let from = self.dir.join(rel);
        let mut to = self.trash_dir().join(rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if to.exists() {
            let stamp = now_secs();
            let file_name = to
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "snippet".to_string());
            to.set_file_name(format!("{file_name}.{stamp}"));
        }
        std::fs::rename(&from, &to)?;
        self.rescan();
        Ok(to)
    }

    /// Where a snippet would land, and whether it gets auto-renamed.
    ///
    /// Returns `(new_rel, renamed, noop)`.  `noop` means it is already in the
    /// chosen folder with the name it would keep.
    fn plan_move(&self, from_rel: &str, folder_rel: &str) -> Option<(String, bool, bool)> {
        let snippet = self
            .snippets
            .borrow()
            .iter()
            .find(|s| s.rel == from_rel)
            .cloned()
            .or_else(|| parse_file(&self.dir, from_rel))?;
        let file_name = Path::new(from_rel)
            .file_name()?
            .to_string_lossy()
            .to_string();
        let mut name = file_name.clone();
        if is_timestamp_stem(from_rel) {
            let slug = snippet_file_slug(&snippet);
            if !slug.is_empty() {
                let ext = Path::new(&file_name)
                    .extension()
                    .map(|e| format!(".{}", e.to_string_lossy()))
                    .unwrap_or_default();
                name = format!("{slug}{ext}");
            }
        }
        let renamed = name != file_name;
        let candidate_rel = if folder_rel.is_empty() {
            name
        } else {
            format!("{folder_rel}/{name}")
        };
        if candidate_rel == from_rel {
            return Some((from_rel.to_string(), renamed, true));
        }
        let dest = unique_path(self.dir.join(&candidate_rel));
        let new_rel = dest
            .strip_prefix(&self.dir)
            .ok()?
            .to_string_lossy()
            .to_string();
        Some((new_rel, renamed, false))
    }

    fn move_snippet(
        &self,
        from_rel: &str,
        folder_rel: &str,
    ) -> anyhow::Result<(String, bool, bool)> {
        let (new_rel, renamed, noop) = self
            .plan_move(from_rel, folder_rel)
            .ok_or_else(|| anyhow::anyhow!("snippet not found: {from_rel}"))?;
        if noop {
            return Ok((new_rel, renamed, true));
        }
        std::fs::create_dir_all(self.dir.join(folder_rel))?;
        std::fs::rename(self.dir.join(from_rel), self.dir.join(&new_rel))?;
        self.rename_recent(from_rel, &new_rel);
        Ok((new_rel, renamed, false))
    }

    fn restore(&self, rel: &str) -> anyhow::Result<String> {
        let from = self.trash_dir().join(rel);
        let dest = unique_path(self.dir.join(rel));
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&from, &dest)?;
        let new_rel = dest.strip_prefix(&self.dir)?.to_string_lossy().to_string();
        self.rename_recent(rel, &new_rel);
        Ok(new_rel)
    }

    fn purge(&self, rel: &str) -> anyhow::Result<()> {
        let path = self.trash_dir().join(rel);
        std::fs::remove_file(&path)?;
        let trash_root = self.trash_dir();
        let mut parent = path.parent().map(Path::to_path_buf);
        while let Some(dir) = parent {
            if dir == trash_root || !dir.starts_with(&trash_root) {
                break;
            }
            if std::fs::remove_dir(&dir).is_err() {
                break;
            }
            parent = dir.parent().map(Path::to_path_buf);
        }
        Ok(())
    }

    fn empty_trash(&self) -> anyhow::Result<()> {
        match std::fs::remove_dir_all(self.trash_dir()) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    fn filter_snippets(&self, snippets: &[Snippet], query: &str) -> Vec<usize> {
        let terms = parse_query(query);
        let recents = self.recents.borrow();

        let mut scored: Vec<(usize, u32)> = snippets
            .iter()
            .enumerate()
            .filter_map(|(idx, snippet)| score_snippet(snippet, &terms).map(|s| (idx, s)))
            .collect();

        if terms.is_empty() {
            scored.sort_by(|(a_idx, _), (b_idx, _)| {
                let a = &snippets[*a_idx];
                let b = &snippets[*b_idx];
                b.pin.cmp(&a.pin).then_with(|| {
                    let a_score = recents.get(&a.rel).copied().unwrap_or(0.);
                    let b_score = recents.get(&b.rel).copied().unwrap_or(0.);
                    b_score
                        .partial_cmp(&a_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.title.cmp(&b.title))
                })
            });
        } else {
            scored.sort_by(|(a_idx, a_score), (b_idx, b_score)| {
                b_score.cmp(a_score).then_with(|| {
                    let a = &snippets[*a_idx];
                    let b = &snippets[*b_idx];
                    let a_rec = recents.get(&a.rel).copied().unwrap_or(0.);
                    let b_rec = recents.get(&b.rel).copied().unwrap_or(0.);
                    b_rec
                        .partial_cmp(&a_rec)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            });
        }

        scored.into_iter().map(|(idx, _)| idx).collect()
    }

    fn filter_folders(&self, query: &str) -> Vec<usize> {
        let folders = self.folders.borrow();
        let pattern = if query.trim().is_empty() {
            None
        } else {
            Some(matcher_pattern(query))
        };
        let mut out = Vec::new();
        for (idx, rel) in folders.iter().enumerate() {
            let label = if rel.is_empty() {
                "(root)"
            } else {
                rel.as_str()
            };
            let hit = match &pattern {
                None => true,
                Some(pattern) => matcher_score(pattern, label).is_some(),
            };
            if hit {
                out.push(idx);
            }
        }
        out.push(folders.len());
        out
    }

    fn snippet_row(snippets: &[Snippet], idx: usize, trash: bool) -> ListRowText {
        match snippets.get(idx) {
            Some(snippet) => ListRowText {
                gutter: if trash {
                    "↩".to_string()
                } else if snippet.danger {
                    "!".to_string()
                } else if snippet.pin {
                    "*".to_string()
                } else {
                    " ".to_string()
                },
                title: snippet.title.clone(),
                accent: snippet.is_multiline,
                badges: format!(
                    "{}{}",
                    dir_of(&snippet.rel),
                    if snippet.tags.is_empty() {
                        String::new()
                    } else {
                        format!(" #{}", snippet.tags.join(" #"))
                    }
                ),
            },
            None => ListRowText::default(),
        }
    }

    fn folder_row(&self, idx: usize) -> ListRowText {
        let current = match &*self.view.borrow() {
            View::Folders { from_rel } => dir_of(from_rel).to_string(),
            _ => String::new(),
        };
        let folders = self.folders.borrow();
        if idx < folders.len() {
            let rel = &folders[idx];
            ListRowText {
                gutter: "▸".to_string(),
                title: if rel.is_empty() {
                    "(root)".to_string()
                } else {
                    rel.clone()
                },
                accent: false,
                badges: if *rel == current {
                    "current".to_string()
                } else {
                    String::new()
                },
            }
        } else {
            ListRowText {
                gutter: "+".to_string(),
                title: "+ new folder…".to_string(),
                accent: false,
                badges: String::new(),
            }
        }
    }

    fn folder_preview(&self, idx: usize, from_rel: &str, width: usize) -> Vec<PreviewLine> {
        let folders = self.folders.borrow();
        let folder = folders.get(idx).cloned();
        drop(folders);

        let mut out = Vec::new();
        if let Some(folder) = folder {
            let label = if folder.is_empty() {
                "(root)".to_string()
            } else {
                folder.clone()
            };
            out.push(vec![Span::dim(truncate_to_width(
                &format!("move {from_rel}"),
                width,
            ))]);
            match self.plan_move(from_rel, &folder) {
                Some((_dest, _renamed, true)) => {
                    out.push(vec![Span::normal(truncate_to_width(
                        &format!("→ already in {label}"),
                        width,
                    ))]);
                }
                Some((dest, renamed, _)) => {
                    out.push(vec![Span::normal(truncate_to_width(
                        &format!("→ {dest}"),
                        width,
                    ))]);
                    if renamed {
                        out.push(vec![Span::dim(truncate_to_width(
                            "renames the numeric timestamp file",
                            width,
                        ))]);
                    }
                }
                None => out.push(vec![Span::dim("snippet not found")]),
            }
        } else {
            let query = self.folder_query.borrow().clone();
            match valid_new_folder(&query) {
                Some(name) => {
                    out.push(vec![Span::dim(truncate_to_width(
                        &format!("create folder {name}"),
                        width,
                    ))]);
                    if let Some((dest, renamed, _)) = self.plan_move(from_rel, &name) {
                        out.push(vec![Span::normal(truncate_to_width(
                            &format!("→ {dest}"),
                            width,
                        ))]);
                        if renamed {
                            out.push(vec![Span::dim(truncate_to_width(
                                "renames the numeric timestamp file",
                                width,
                            ))]);
                        }
                    }
                }
                None if query.trim().is_empty() => {
                    out.push(vec![Span::dim(truncate_to_width(
                        "type a folder name, or enter to open the prompt",
                        width,
                    ))]);
                }
                None => out.push(vec![Span::dim(truncate_to_width(
                    "invalid folder name (no absolute paths or dot components)",
                    width,
                ))]),
            }
        }
        out
    }

    fn accept_snippet(&self, ctx: &mut AcceptCtx, idx: usize, exec: bool) {
        if let Some(snippet) = self.snippet(idx) {
            let placeholder_enabled = ctx.placeholder;
            let snippet = if !placeholder_enabled {
                // Insert the body as written but without `#|` comments.
                let mut s = snippet;
                if s.chars_after.is_some() {
                    s.text = s.insert_display_text.clone();
                    s.chars_after = None;
                }
                s
            } else {
                snippet
            };
            self.write_text(ctx, &snippet, exec);
        }
    }

    fn accept_folder(&self, ctx: &mut AcceptCtx, from_rel: &str, idx: usize) {
        let folders = self.folders.borrow().clone();
        let query = ctx.query.trim().to_string();
        let folder = if idx < folders.len() {
            folders[idx].clone()
        } else if query.is_empty() {
            ctx.prompt_for(
                "new folder name (esc to cancel)".to_string(),
                String::new(),
                None,
            );
            ctx.stay_open = true;
            return;
        } else {
            match valid_new_folder(&query) {
                Some(name) => name,
                None => {
                    ctx.notify_inline("invalid folder name: no absolute paths or dot components");
                    ctx.stay_open = true;
                    return;
                }
            }
        };

        match self.move_snippet(from_rel, &folder) {
            Ok((new_rel, renamed, noop)) => {
                self.set_view(View::Snippets);
                if let Some(pos) = self.snippets.borrow().iter().position(|s| s.rel == new_rel) {
                    ctx.select_request = Some(pos);
                }
                ctx.clear_query = true;
                ctx.stay_open = true;
                let msg = if noop {
                    format!("already in {new_rel}")
                } else if renamed {
                    format!("moved to {new_rel} (renamed)")
                } else {
                    format!("moved to {new_rel}")
                };
                ctx.notify_inline(msg);
            }
            Err(err) => {
                ctx.notify_inline(format!("move failed: {err:#}"));
                ctx.stay_open = true;
            }
        }
    }

    fn folder_prompt_accept(&self, ctx: &mut AcceptCtx, from_rel: &str, text: &str) {
        let name = match valid_new_folder(text) {
            Some(name) => name,
            None => {
                ctx.notify_inline("invalid folder name: no absolute paths or dot components");
                ctx.prompt_for(
                    "new folder name (esc to cancel)".to_string(),
                    text.to_string(),
                    None,
                );
                return;
            }
        };
        match self.move_snippet(from_rel, &name) {
            Ok((new_rel, renamed, noop)) => {
                self.set_view(View::Snippets);
                if let Some(pos) = self.snippets.borrow().iter().position(|s| s.rel == new_rel) {
                    ctx.select_request = Some(pos);
                }
                ctx.clear_query = true;
                let msg = if noop {
                    format!("already in {new_rel}")
                } else if renamed {
                    format!("moved to {new_rel} (renamed)")
                } else {
                    format!("moved to {new_rel}")
                };
                ctx.notify_inline(msg);
            }
            Err(err) => ctx.notify_inline(format!("move failed: {err:#}")),
        }
    }
}

impl ListPreviewSource for SnippetSource {
    fn source_name(&self) -> &str {
        match &*self.view.borrow() {
            View::Snippets => "snippets",
            View::Trash => "trash",
            View::Folders { .. } => "move to",
        }
    }

    fn rescan(&self) {
        *self.snippets.borrow_mut() = scan(&self.dir);
        *self.trash_items.borrow_mut() = scan_depth(&self.trash_dir(), TRASH_MAX_DEPTH);
        *self.folders.borrow_mut() = scan_folders(&self.dir);
        self.bump_generation();
    }

    fn generation(&self) -> u64 {
        *self.generation.borrow()
    }

    fn filter(&self, query: &str) -> Vec<usize> {
        match &*self.view.borrow() {
            View::Snippets => self.filter_snippets(&self.snippets.borrow(), query),
            View::Trash => self.filter_snippets(&self.trash_items.borrow(), query),
            View::Folders { .. } => {
                *self.folder_query.borrow_mut() = query.to_string();
                self.filter_folders(query)
            }
        }
    }

    fn total(&self) -> usize {
        match &*self.view.borrow() {
            View::Snippets => self.snippets.borrow().len(),
            View::Trash => self.trash_items.borrow().len(),
            View::Folders { .. } => self.folders.borrow().len() + 1,
        }
    }

    fn row(&self, idx: usize) -> ListRowText {
        match &*self.view.borrow() {
            View::Snippets => Self::snippet_row(&self.snippets.borrow(), idx, false),
            View::Trash => Self::snippet_row(&self.trash_items.borrow(), idx, true),
            View::Folders { .. } => self.folder_row(idx),
        }
    }

    fn preview_lines(
        &self,
        idx: usize,
        width: usize,
        wrap: bool,
        show_meta: bool,
    ) -> Vec<PreviewLine> {
        match &*self.view.borrow() {
            View::Snippets => match self.snippets.borrow().get(idx) {
                Some(snippet) => snippet.preview_lines(width, wrap, show_meta),
                None => vec![],
            },
            View::Trash => match self.trash_items.borrow().get(idx) {
                Some(snippet) => snippet.preview_lines(width, wrap, show_meta),
                None => vec![],
            },
            View::Folders { from_rel } => self.folder_preview(idx, from_rel, width),
        }
    }

    fn accept(&self, ctx: &mut AcceptCtx, idx: usize, exec: bool) {
        let view = self.view.borrow().clone();
        match view {
            View::Snippets => self.accept_snippet(ctx, idx, exec),
            View::Trash => {
                let rel = match self.trash_items.borrow().get(idx) {
                    Some(snippet) => snippet.rel.clone(),
                    None => return,
                };
                match self.restore(&rel) {
                    Ok(new_rel) => {
                        self.rescan();
                        ctx.stay_open = true;
                        ctx.notify_inline(format!("restored {new_rel}"));
                    }
                    Err(err) => {
                        ctx.stay_open = true;
                        ctx.notify_inline(format!("restore failed: {err:#}"));
                    }
                }
            }
            View::Folders { from_rel } => self.accept_folder(ctx, &from_rel, idx),
        }
    }
    fn custom_key(
        &self,
        ctx: &mut AcceptCtx,
        idx: Option<usize>,
        key: KeyCode,
        mods: KeyModifiers,
    ) -> bool {
        let view = self.view.borrow().clone();
        match (key, mods) {
            // Alt+M: open/close the folder picker for the selected snippet.
            (KeyCode::Char('m'), KeyModifiers::ALT) => {
                match &view {
                    View::Snippets => {
                        let idx = match idx {
                            Some(idx) => idx,
                            None => {
                                ctx.notify_inline("select a snippet to move first");
                                return true;
                            }
                        };
                        let snippet = match self.snippet(idx) {
                            Some(snippet) => snippet,
                            None => return true,
                        };
                        self.set_view(View::Folders {
                            from_rel: snippet.rel,
                        });
                        ctx.clear_query = true;
                    }
                    View::Folders { from_rel } => {
                        let from_rel = from_rel.clone();
                        self.set_view(View::Snippets);
                        if let Some(pos) = self
                            .snippets
                            .borrow()
                            .iter()
                            .position(|s| s.rel == from_rel)
                        {
                            ctx.select_request = Some(pos);
                        }
                        ctx.clear_query = true;
                    }
                    View::Trash => ctx.notify_inline("move is only available in the snippet list"),
                }
                true
            }
            // Alt+D: toggle the trash view.
            (KeyCode::Char('d'), KeyModifiers::ALT) => {
                if !self.trash_enabled {
                    ctx.notify_inline("trash is disabled (snippet_panel.enable_trash = false)");
                    return true;
                }
                match &view {
                    View::Snippets => {
                        self.set_view(View::Trash);
                        ctx.clear_query = true;
                    }
                    View::Trash => {
                        self.set_view(View::Snippets);
                        ctx.clear_query = true;
                    }
                    View::Folders { from_rel } => {
                        let from_rel = from_rel.clone();
                        self.set_view(View::Snippets);
                        if let Some(pos) = self
                            .snippets
                            .borrow()
                            .iter()
                            .position(|s| s.rel == from_rel)
                        {
                            ctx.select_request = Some(pos);
                        }
                        ctx.clear_query = true;
                    }
                }
                true
            }
            // Alt+E: empty the trash (only meaningful in the trash view).
            (KeyCode::Char('e'), KeyModifiers::ALT) => {
                if !self.trash_enabled {
                    ctx.notify_inline("trash is disabled (snippet_panel.enable_trash = false)");
                    return true;
                }
                if !matches!(&view, View::Trash) {
                    return true;
                }
                let n = self.trash_items.borrow().len();
                if n == 0 {
                    ctx.notify_inline("trash is already empty");
                    return true;
                }
                *self.pending_action.borrow_mut() = Some(PendingAction::EmptyTrash);
                ctx.request_mode(InputMode::Confirm {
                    prompt: format!(
                        "permanently delete everything under .trash/? ({n} snippets, y to confirm)"
                    ),
                });
                true
            }
            (KeyCode::Char('n'), KeyModifiers::CTRL) if matches!(&view, View::Snippets) => {
                let body = match ctx.term_window.get_active_pane_or_overlay() {
                    Some(pane) => ctx.term_window.selection_text(&pane),
                    None => String::new(),
                };
                // Creating a snippet with nothing selected would produce an
                // empty file, which is never what the user wants.
                if body.trim().is_empty() {
                    ctx.notify_inline(
                        "nothing selected: select text first, Ctrl+N uses it as the body",
                    );
                    return true;
                }
                *self.pending_body.borrow_mut() = Some(body);
                // Start with an empty field: the default title is only a
                // fallback for an empty answer.
                ctx.prompt_for(
                    "new snippet title (enter = first line of the body)".to_string(),
                    String::new(),
                    None,
                );
                true
            }
            (KeyCode::Char('d'), KeyModifiers::CTRL) => {
                if !self.trash_enabled {
                    ctx.notify_inline("delete is disabled (snippet_panel.enable_trash = false)");
                    return true;
                }
                match &view {
                    View::Snippets => {
                        let idx = match idx {
                            Some(idx) => idx,
                            None => return true,
                        };
                        let snippet = match self.snippet(idx) {
                            Some(s) => s,
                            None => return true,
                        };
                        *self.pending_action.borrow_mut() =
                            Some(PendingAction::Trash(snippet.rel.clone()));
                        ctx.request_mode(InputMode::Confirm {
                            prompt: format!("move to .trash/ ? (y to confirm)  {}", snippet.title),
                        });
                    }
                    View::Trash => {
                        let idx = match idx {
                            Some(idx) => idx,
                            None => return true,
                        };
                        let snippet = match self.trash_items.borrow().get(idx) {
                            Some(s) => s.clone(),
                            None => return true,
                        };
                        *self.pending_action.borrow_mut() =
                            Some(PendingAction::Purge(snippet.rel.clone()));
                        ctx.request_mode(InputMode::Confirm {
                            prompt: format!(
                                "permanently delete? (y to confirm)  {}",
                                snippet.title
                            ),
                        });
                    }
                    View::Folders { .. } => {}
                }
                true
            }
            (KeyCode::Char('e'), KeyModifiers::CTRL) if matches!(&view, View::Snippets) => {
                let idx = match idx {
                    Some(idx) => idx,
                    None => return true,
                };
                let snippet = match self.snippet(idx) {
                    Some(s) => s,
                    None => return true,
                };
                let editor_cmd = std::env::var("EDITOR").unwrap_or_else(|_| "vi".to_string());
                let mut args: Vec<String> = shlex::Shlex::new(&editor_cmd).collect();
                if args.is_empty() {
                    args.push("vi".to_string());
                }
                let path = snippet.abs_path.display().to_string();
                // Plain editor invocation: wrapping it in `sh -c` made the
                // pane inherit a mangled argv and print garbage.
                args.push(path);
                // Let the editor pane close itself when the editor exits even
                // under a global `exit_behavior = "Hold"`; the env hint is
                // consumed by `LocalDomain::spawn_pane`.
                // `snippet_panel.edit_exit_behavior` can put it back under the
                // global setting ('Global') or force Hold.
                let set_environment_variables = ctx
                    .term_window
                    .config
                    .snippet_panel
                    .edit_exit_behavior
                    .env_hint()
                    .map(|hint| {
                        let mut env = std::collections::HashMap::new();
                        env.insert(mux::domain::EXIT_BEHAVIOR_ENV.to_string(), hint.to_string());
                        env
                    })
                    .unwrap_or_default();
                ctx.term_window.spawn_command(
                    &config::keyassignment::SpawnCommand {
                        args: Some(args),
                        cwd: Some(self.dir.clone()),
                        set_environment_variables,
                        ..Default::default()
                    },
                    crate::spawn::SpawnWhere::SplitPane(mux::tab::SplitRequest {
                        direction: mux::tab::SplitDirection::Horizontal,
                        target_is_second: true,
                        size: mux::tab::SplitSize::Percent(40),
                        top_level: false,
                    }),
                );
                // The editor now owns the screen; get out of its way.
                ctx.request_close();
                true
            }
            (KeyCode::Char('t'), KeyModifiers::CTRL) if matches!(&view, View::Snippets) => {
                let idx = match idx {
                    Some(idx) => idx,
                    None => return true,
                };
                self.start_metadata_prompt(ctx, idx);
                true
            }
            // Snippet-management keys only exist in the snippet list; swallow
            // them elsewhere instead of leaking them into the search box.
            (KeyCode::Char('n'), KeyModifiers::CTRL)
            | (KeyCode::Char('e'), KeyModifiers::CTRL)
            | (KeyCode::Char('t'), KeyModifiers::CTRL) => true,
            _ => false,
        }
    }

    fn accept_prompt(&self, ctx: &mut AcceptCtx, idx: usize, text: &str) {
        // A pending body means this prompt was started by Ctrl+N.
        if let Some(body) = self.pending_body.borrow_mut().take() {
            // A body made only of blank lines would create an empty snippet
            // that shows up as a nameless row: refuse it here as well.
            if body.trim().is_empty() {
                ctx.notify_inline("nothing selected: the snippet body would be empty");
                return;
            }
            let default_title = body
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().chars().take(40).collect::<String>())
                .unwrap_or_else(|| "untitled".to_string());
            let title = if text.trim().is_empty() {
                default_title
            } else {
                text.trim().to_string()
            };
            match self.create(&title, &body) {
                Some(rel) => {
                    ctx.notify_inline(format!("created {rel}"));
                    // Select the new snippet so it's visible immediately.
                    if let Some(idx) = self.snippets.borrow().iter().position(|s| s.rel == rel) {
                        ctx.select_request = Some(idx);
                    }
                }
                None => ctx.notify_inline("could not create the snippet"),
            }
            return;
        }

        // A prompt started from the folder picker's "new folder" row.
        let view = self.view.borrow().clone();
        if let View::Folders { from_rel } = view {
            self.folder_prompt_accept(ctx, &from_rel, text);
            return;
        }

        // Otherwise it was a metadata field edit.
        let field = match self.pending_meta.borrow().clone() {
            Some(field) => field,
            None => return,
        };
        let snippet = match self.snippet(idx) {
            Some(s) => s,
            None => return,
        };
        let value = match &field {
            MetaField::Title => format!("\"{}\"", text.trim().replace('"', "'")),
            MetaField::Tags => format!(
                "[{}]",
                text.split(',')
                    .map(|t| t.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            MetaField::Desc => format!("\"{}\"", text.trim().replace('"', "'")),
            MetaField::Pin => parse_bool_text(text).to_string(),
            MetaField::Danger => parse_bool_text(text).to_string(),
        };
        match self.update_metadata(&snippet, field.key(), &value) {
            Ok(()) => {
                self.advance_metadata(ctx, idx, &field);
                if self.pending_meta.borrow().is_none() {
                    ctx.notify_inline("metadata updated");
                }
            }
            Err(err) => ctx.notify_inline(format!("write failed: {err:#}")),
        }
    }

    fn confirm(&self, ctx: &mut AcceptCtx, _idx: usize) {
        let action = match self.pending_action.borrow_mut().take() {
            Some(action) => action,
            None => return,
        };
        match action {
            PendingAction::Trash(rel) => match self.trash(&rel) {
                Ok(path) => ctx.notify_inline(format!("moved to {}", path.display())),
                Err(err) => ctx.notify_inline(format!("delete failed: {err:#}")),
            },
            PendingAction::Purge(rel) => {
                match self.purge(&rel) {
                    Ok(()) => ctx.notify_inline(format!("deleted {rel}")),
                    Err(err) => ctx.notify_inline(format!("delete failed: {err:#}")),
                }
                self.rescan();
            }
            PendingAction::EmptyTrash => {
                match self.empty_trash() {
                    Ok(()) => ctx.notify_inline("trash emptied"),
                    Err(err) => ctx.notify_inline(format!("empty failed: {err:#}")),
                }
                self.rescan();
            }
        }
    }

    fn footer(&self) -> String {
        match &*self.view.borrow() {
            View::Snippets => {
                "enter insert  ^enter run  alt+m move  alt+d trash  ^e edit  ^h=keys  esc close"
                    .to_string()
            }
            View::Trash => {
                "enter restore  ^d purge  alt+e empty  alt+d back  ^r rescan".to_string()
            }
            View::Folders { .. } => "enter move  type to filter  alt+m back  esc close".to_string(),
        }
    }

    fn help_text(&self) -> &str {
        match &*self.view.borrow() {
            View::Snippets => {
                "arrows select  alt+1..9 nth  ^n new  alt+m move  alt+d trash  ^d delete  ^e edit  ^t edit-meta  ^r rescan  ^j/^k scroll  alt+w wrap  pgup/pgdn page"
            }
            View::Trash => {
                "enter restore  ^d purge  alt+e empty  alt+d back  ^r rescan  ^j/^k scroll"
            }
            View::Folders { .. } => {
                "enter move  arrows select  type filter  alt+m back  ^r rescan"
            }
        }
    }

    fn preview_override(
        &self,
        width: usize,
        wrap: bool,
        draft_title: &str,
        show_meta: bool,
    ) -> Option<Vec<PreviewLine>> {
        // While Ctrl+T is editing metadata, keep showing the item being edited
        // even if the user clicks another row.
        if let Some(idx) = *self.pending_meta_target.borrow() {
            if let Some(snippet) = self.snippet(idx) {
                if self.pending_body.borrow().is_none() {
                    return Some(snippet.preview_lines(width, wrap, show_meta));
                }
            }
        }
        // While Ctrl+N is collecting a title, show what is about to be
        // created: the body comes from the current selection.
        let body = self.pending_body.borrow().clone()?;
        let title = if draft_title.trim().is_empty() {
            "(new snippet)".to_string()
        } else {
            draft_title.trim().to_string()
        };
        let body = body.trim_end().to_string();
        let draft = Snippet {
            abs_path: PathBuf::new(),
            rel: "inbox/<new>.snip".to_string(),
            title,
            desc: String::new(),
            tags: vec![],
            kind: "command".to_string(),
            danger: false,
            pin: false,
            display_text: body.clone(),
            insert_display_text: body.clone(),
            text: body.clone(),
            chars_after: None,
            is_multiline: body.contains('\n'),
        };
        let mut lines = draft.preview_lines(width, wrap, true);
        if body.trim().is_empty() {
            lines.push(vec![Span::dim(
                "(no selection - the snippet body will be empty)",
            )]);
        }
        Some(lines)
    }
}

/// Exposed for tests / other consumers that want to reuse the parser.
#[cfg(test)]
pub fn front_matter_keys_are_known(body: &str) -> bool {
    split_front_matter(body).0.has_known_key()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_front_matter() {
        let body = "---\ntitle: 查看 pod\ndesc: 宽格式\ntags: [k8s, pod]\nkind: command\ndanger: true\npin: yes\n---\nkubectl get pod\n";
        let (meta, text) = split_front_matter(body);
        assert_eq!(meta.title.as_deref(), Some("查看 pod"));
        assert_eq!(meta.desc.as_deref(), Some("宽格式"));
        assert_eq!(meta.tags, vec!["k8s", "pod"]);
        assert_eq!(meta.kind.as_deref(), Some("command"));
        assert_eq!(meta.danger, Some(true));
        assert_eq!(meta.pin, Some(true));
        assert_eq!(text.trim(), "kubectl get pod");
    }

    #[test]
    fn no_front_matter_keeps_whole_body() {
        let body = "ss -lntp | grep :80\n";
        let (meta, text) = split_front_matter(body);
        assert!(!meta.has_known_key());
        assert_eq!(text, body);
    }

    #[test]
    fn k8s_yaml_starting_with_dashes_is_not_front_matter() {
        let body = "---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: x\n";
        let (meta, text) = split_front_matter(body);
        // `kind:` is one of our keys, but it needs a closing `---` too; there
        // is none here, so the whole file stays as body.
        assert!(!meta.has_known_key());
        assert_eq!(text, body);
    }

    #[test]
    fn update_keeps_unknown_keys_and_comments() {
        let body = "---\n# keep me\ntitle: old\ncustom: value\n---\nkubectl get pod\n";
        let updated = set_front_matter_key(body, "pin", "true");
        assert!(updated.contains("# keep me"));
        assert!(updated.contains("custom: value"));
        assert!(updated.contains("pin: true"));
        assert!(updated.contains("title: old"));
        assert!(updated.ends_with("kubectl get pod\n"));
    }

    #[test]
    fn adds_front_matter_when_absent() {
        let updated = set_front_matter_key("echo hi\n", "title", "\"hi\"");
        assert_eq!(updated, "---\ntitle: \"hi\"\n---\necho hi\n");
    }

    #[test]
    fn placeholder_positions() {
        let (text, display, after) = extract_placeholder("kubectl -n $|$ get pod -o wide");
        assert_eq!(text, "kubectl -n  get pod -o wide");
        assert_eq!(display, "kubectl -n $|$ get pod -o wide");
        assert_eq!(after, Some(" get pod -o wide".chars().count()));

        // A bare `?` is ordinary text now, so prompt strings survive.
        let (text, _, after) = extract_placeholder("echo $?");
        assert_eq!(text, "echo $?");
        assert_eq!(after, None);

        let (text, _, after) = extract_placeholder("no placeholder here");
        assert_eq!(text, "no placeholder here");
        assert_eq!(after, None);

        let (text, _, after) = extract_placeholder("$|$tail");
        assert_eq!(text, "tail");
        assert_eq!(after, Some(4));
    }

    #[test]
    fn multi_line_has_no_placeholder() {
        let (text, _, after) = extract_placeholder("line1\n$|$line2");
        assert_eq!(text, "line1\n$|$line2");
        assert_eq!(after, None);
    }

    #[test]
    fn filters_by_tag_dir_kind_danger_and_body() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("k8s")).unwrap();
        std::fs::write(
            dir.path().join("k8s/pod.snip"),
            "---\ntitle: pod\ntags: [k8s, debug]\n---\nkubectl -n ? get pod\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("k8s/deploy.yaml"),
            "---\ntitle: deploy\nkind: config\n---\napiVersion: v1\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("danger.snip"),
            "---\ntitle: boom\ndanger: true\n---\ndrop table users;\n",
        )
        .unwrap();

        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let titles = |q: &str| {
            let snippets = source.snippets.borrow();
            source
                .filter(q)
                .into_iter()
                .map(|i| snippets[i].title.clone())
                .collect::<Vec<_>>()
        };

        assert_eq!(source.total(), 3);
        assert_eq!(titles("#debug"), vec!["pod"]);
        assert_eq!(titles("@k8s"), vec!["deploy", "pod"]);
        assert_eq!(titles("kind:config"), vec!["deploy"]);
        assert_eq!(titles("!"), vec!["boom"]);
        // Body searches are single tokens: whitespace splits the query.
        assert_eq!(titles("/drop"), vec!["boom"]);
        assert_eq!(titles("#debug !").len(), 0);

        // The file name must not be searchable: a fuzzy hit on
        // "inbox/1794896149.snip" made a row match with nothing highlighted,
        // so the user could not tell why it was found.
        assert_eq!(titles("1794896149"), Vec::<String>::new());
        // ...but the directory still is, because it is shown as a badge.
        assert_eq!(titles("8s"), vec!["deploy", "pod"]);
    }

    #[test]
    fn multiline_snippets_get_accent_titles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("one.snip"),
            "---\ntitle: one\n---\necho hi\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("many.snip"),
            "---\ntitle: many\n---\necho a\necho b\n",
        )
        .unwrap();

        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let rows: Vec<(String, bool)> = (0..source.total())
            .map(|i| {
                let row = source.row(i);
                (row.title, row.accent)
            })
            .collect();
        assert!(rows.contains(&("many".to_string(), true)));
        assert!(rows.contains(&("one".to_string(), false)));
    }

    #[test]
    fn trash_moves_file_and_rescans() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.snip"), "echo hi\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        assert_eq!(source.total(), 1);

        let to = source.trash("a.snip").unwrap();
        assert!(to.starts_with(dir.path().join(".trash")));
        assert!(to.exists());
        assert!(!dir.path().join("a.snip").exists());
        // hidden directory is not scanned
        assert_eq!(source.total(), 0);
    }

    #[test]
    fn slugify_collapses_separators_and_keeps_cjk() {
        assert_eq!(slugify("查看 pod | 详情"), "查看-pod-详情");
        assert_eq!(
            slugify("kubectl -n foo | grep \"x\""),
            "kubectl-n-foo-grep-x"
        );
        assert_eq!(slugify("a  ||  b"), "a-b");
        assert_eq!(slugify("---"), "");
        assert_eq!(slugify("   "), "");
        assert_eq!(slugify("_keep_"), "_keep_");
        let slug = slugify(&"a".repeat(200));
        assert_eq!(slug.chars().count(), 48);
        assert!(!slug.ends_with('-'));
    }

    #[test]
    fn create_uses_slug_and_collision_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let rel = source.create("查看 pod | 详情", "kubectl get pod").unwrap();
        assert_eq!(rel, "inbox/查看-pod-详情.snip");
        assert!(dir.path().join("inbox/查看-pod-详情.snip").exists());
        let rel2 = source.create("查看 pod | 详情", "kubectl get pod").unwrap();
        assert_eq!(rel2, "inbox/查看-pod-详情-2.snip");
    }

    #[test]
    fn timestamp_stem_detection() {
        assert!(is_timestamp_stem("inbox/1794896149.snip"));
        assert!(is_timestamp_stem("123"));
        assert!(!is_timestamp_stem("123-2.snip"));
        assert!(!is_timestamp_stem("abc.snip"));
        assert!(!is_timestamp_stem("inbox/1234567890123.snip"));
    }

    #[test]
    fn move_renames_timestamp_into_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("inbox")).unwrap();
        std::fs::write(
            dir.path().join("inbox/1794896149.snip"),
            "---\ntitle: 查看 pod\n---\nkubectl get pod\n",
        )
        .unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let (new_rel, renamed, noop) = source.move_snippet("inbox/1794896149.snip", "k8s").unwrap();
        assert_eq!(new_rel, "k8s/查看-pod.snip");
        assert!(renamed);
        assert!(!noop);
        assert!(dir.path().join("k8s/查看-pod.snip").exists());
        assert!(!dir.path().join("inbox/1794896149.snip").exists());
    }

    #[test]
    fn move_numeric_file_without_title_uses_first_body_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("inbox")).unwrap();
        std::fs::write(
            dir.path().join("inbox/1794896149.snip"),
            "kubectl get pod\n#| note\n",
        )
        .unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let (new_rel, renamed, _) = source.move_snippet("inbox/1794896149.snip", "k8s").unwrap();
        assert_eq!(new_rel, "k8s/kubectl-get-pod.snip");
        assert!(renamed);
    }

    #[test]
    fn move_keeps_name_and_collision_gets_suffix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a")).unwrap();
        std::fs::create_dir_all(dir.path().join("b")).unwrap();
        std::fs::write(dir.path().join("a/deploy.yaml"), "kind: A\n").unwrap();
        std::fs::write(dir.path().join("b/deploy.yaml"), "kind: B\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let (new_rel, renamed, noop) = source.move_snippet("a/deploy.yaml", "b").unwrap();
        assert_eq!(new_rel, "b/deploy-2.yaml");
        assert!(!renamed);
        assert!(!noop);
    }

    #[test]
    fn move_to_same_folder_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("k8s")).unwrap();
        std::fs::write(dir.path().join("k8s/foo.snip"), "echo hi\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let (new_rel, renamed, noop) = source.move_snippet("k8s/foo.snip", "k8s").unwrap();
        assert_eq!(new_rel, "k8s/foo.snip");
        assert!(!renamed);
        assert!(noop);
        assert!(!dir.path().join("k8s/foo-2.snip").exists());
    }

    #[test]
    fn valid_new_folder_rejects_unsafe_paths() {
        assert_eq!(valid_new_folder(" k8s "), Some("k8s".to_string()));
        assert_eq!(valid_new_folder("ceph/rbd/"), Some("ceph/rbd".to_string()));
        assert_eq!(valid_new_folder(""), None);
        assert_eq!(valid_new_folder("."), None);
        assert_eq!(valid_new_folder(".."), None);
        assert_eq!(valid_new_folder("/abs"), None);
        assert_eq!(valid_new_folder("a/.hidden"), None);
    }

    #[test]
    fn scan_folders_excludes_hidden_and_too_deep() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("k8s/sub")).unwrap();
        std::fs::create_dir_all(dir.path().join(".trash/inbox")).unwrap();
        std::fs::create_dir_all(dir.path().join("a/b/c/d")).unwrap();
        std::fs::create_dir_all(dir.path().join("inbox")).unwrap();
        let folders = scan_folders(dir.path());
        assert!(folders.contains(&String::new()));
        assert!(folders.contains(&"k8s".to_string()));
        assert!(folders.contains(&"k8s/sub".to_string()));
        assert!(folders.contains(&"inbox".to_string()));
        assert!(!folders.iter().any(|f| f.starts_with('.')));
        // Depth 4 would put a moved file beyond scan()'s max_depth(4).
        assert!(folders.contains(&"a/b/c".to_string()));
        assert!(!folders.contains(&"a/b/c/d".to_string()));
    }

    #[test]
    fn trash_scan_sees_depth_four_snippets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b/c")).unwrap();
        std::fs::write(dir.path().join("a/b/c/deep.snip"), "echo deep\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        assert_eq!(source.total(), 1);
        source.trash("a/b/c/deep.snip").unwrap();
        source.set_view(View::Trash);
        assert_eq!(source.total(), 1);
    }

    #[test]
    fn trash_restore_purge_and_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.snip"), "echo a\n").unwrap();
        std::fs::write(dir.path().join("b.snip"), "echo b\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        source.trash("a.snip").unwrap();
        source.trash("b.snip").unwrap();
        source.set_view(View::Trash);
        assert_eq!(source.total(), 2);

        assert_eq!(source.restore("a.snip").unwrap(), "a.snip");
        assert!(dir.path().join("a.snip").exists());
        source.rescan();
        assert_eq!(source.total(), 1);

        // Restoring over an existing file must not overwrite it.
        source.trash("a.snip").unwrap();
        source.set_view(View::Trash);
        std::fs::write(dir.path().join("a.snip"), "new a\n").unwrap();
        assert_eq!(source.restore("a.snip").unwrap(), "a-2.snip");
        assert!(dir.path().join("a-2.snip").exists());
        source.rescan();

        let rel = source.trash_items.borrow()[0].rel.clone();
        source.purge(&rel).unwrap();
        source.rescan();
        assert_eq!(source.trash_items.borrow().len(), 0);

        source.empty_trash().unwrap();
        assert!(!source.trash_dir().exists());
    }

    #[test]
    fn comment_lines_reach_preview_but_not_insert_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.snip"),
            "---\ntitle: a\n---\nkubectl -n $|$ get pod\n  #| 宽格式\n#| 第二行注释\n",
        )
        .unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        {
            let snippets = source.snippets.borrow();
            let snippet = &snippets[0];
            assert_eq!(snippet.text, "kubectl -n  get pod");
            assert_eq!(snippet.insert_display_text, "kubectl -n $|$ get pod");
            assert!(snippet.display_text.contains("#| 宽格式"));
            assert_eq!(snippet.chars_after, Some(" get pod".chars().count()));
            assert!(!snippet.is_multiline);
        }
        // Comments are not body-searchable.
        assert!(source
            .filter_snippets(&source.snippets.borrow(), "/宽格式")
            .is_empty());
    }

    #[test]
    fn indented_comment_lines_are_dim_in_preview() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.snip"),
            "---\ntitle: t\n---\napiVersion: v1\nspec:\n  #| note\n  accessModes:\n",
        )
        .unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let snippet = source.snippets.borrow()[0].clone();
        let lines = snippet.preview_lines(80, false, false);
        let comment = lines
            .iter()
            .find(|line| line.iter().any(|span| span.text.contains("#|")))
            .expect("comment line in preview");
        assert!(comment.iter().all(|span| span.dim), "{comment:?}");
    }

    #[test]
    fn real_world_yaml_comments_are_dim_in_preview() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.snip"),
            "---\ntitle: \"pvc-tmp.yaml\"\n---\napiVersion: v1\nkind: PersistentVolumeClaim\nmetadata:\n  name: xsky-pvc-001\nspec:\n  #| 访问模式，块只能单节点挂载\n  accessModes:\n    - ReadWriteOnce\n  resources:\n    requests:\n      storage: 1Gi\n  #| 存储类\n  storageClassName: csi-iscsi-sc\n",
        )
        .unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let snippet = source.snippets.borrow()[0].clone();
        let lines = snippet.preview_lines(80, false, false);
        let comments: Vec<_> = lines
            .iter()
            .filter(|line| line.iter().any(|span| span.text.contains("#|")))
            .collect();
        assert_eq!(comments.len(), 2);
        for comment in comments {
            assert!(comment.iter().all(|span| span.dim), "{comment:?}");
        }
    }

    #[test]
    fn comment_lines_are_dim_in_preview() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.snip"), "#| note\nkubectl get pod\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let snippet = source.snippets.borrow()[0].clone();
        let lines = snippet.preview_lines(80, false, false);
        assert!(lines[0][0].dim);
        assert!(!lines[1][0].dim);
    }

    #[test]
    fn only_pipe_comments_are_stripped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.snip"),
            "echo hi\n# shell comment\n-- sql comment\n",
        )
        .unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        let snippets = source.snippets.borrow();
        assert!(snippets[0].text.contains("# shell comment"));
        assert!(snippets[0].text.contains("-- sql comment"));
    }

    #[test]
    fn comment_only_body_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.snip"), "#| only a note\n").unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        assert_eq!(source.total(), 0);
    }

    #[test]
    fn folder_view_lists_root_folders_and_new_row() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("k8s")).unwrap();
        std::fs::create_dir_all(dir.path().join("ceph")).unwrap();
        std::fs::create_dir_all(dir.path().join(".trash")).unwrap();
        let source = SnippetSource::new(dir.path().to_path_buf(), true, true);
        source.set_view(View::Folders {
            from_rel: "inbox/1794896149.snip".to_string(),
        });
        let all = source.filter("");
        assert_eq!(source.total(), all.len());
        assert_eq!(*all.last().unwrap(), source.folders.borrow().len());
        let hits = source.filter("k8");
        assert!(hits.iter().any(|&i| source.row(i).title == "k8s"));
        assert_eq!(*hits.last().unwrap(), source.folders.borrow().len());
    }
}
