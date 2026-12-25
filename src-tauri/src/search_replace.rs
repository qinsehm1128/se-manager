//! Replace across a project, shared by the desktop commands and the `/search`
//! routes: first a preview of every change, then a write of the chosen files,
//! each only while it still has the content that was previewed.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::commands::{matching_files_args, validated_search_root, MAX_SEARCH_QUERY_LEN};
use crate::search_filter::{list_paths, SearchError, SearchFilter, SearchOptions};
use crate::write_lock;

const MAX_FILES: usize = 500;
/// The size above which content search skips a file (`--max-filesize 1M`).
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_LINES_PER_FILE: usize = 50;
const MAX_LINES: usize = 2000;
const MAX_SHOWN_CHARS: usize = 300;
const CHARS_BEFORE_MATCH: usize = 60;
const MAX_REWRITE_BYTES: usize = 4 * 1024 * 1024;
const MAX_REPLACEMENTS: usize = 100_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceRequest {
    pub scope_root: String,
    pub root_path: String,
    pub query: String,
    /// With `options.regex`, `$1` and `${name}` insert what a group matched.
    pub replacement: String,
    #[serde(default)]
    pub options: SearchOptions,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceApplyRequest {
    #[serde(flatten)]
    pub replace: ReplaceRequest,
    pub files: Vec<ReplaceTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplaceTarget {
    /// Relative to the search root, with forward slashes.
    pub path: String,
    /// The `digest` its preview came with.
    pub digest: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacePreview {
    /// The search root with symbolic links resolved.
    pub root: String,
    pub files: Vec<ReplaceFile>,
    /// More files match than are listed.
    pub truncated: bool,
    /// Matching files that could not be read as UTF-8 text.
    pub skipped: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceFile {
    pub path: String,
    pub digest: String,
    /// Replacements in the whole file, also those on lines not shown.
    pub count: usize,
    pub lines: Vec<ReplaceLine>,
    /// Changed lines left out of `lines`.
    pub hidden_lines: usize,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceLine {
    pub line_number: usize,
    pub parts: Vec<ReplacePart>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct ReplacePart {
    pub text: String,
    /// What `text` becomes; absent where the line stays as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ReplaceResult {
    pub replaced: Vec<ReplacedFile>,
    pub failed: Vec<ReplaceFailure>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReplacedFile {
    pub path: String,
    pub count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReplaceFailure {
    pub path: String,
    pub code: String,
    pub message: String,
}

/// Runs [`preview`] or [`apply`] off the async runtime.
pub async fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, SearchError> + Send + 'static,
) -> Result<T, SearchError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(failure("REPLACE_ERROR", format!("task failed: {error}"))))
}

pub fn preview(request: &ReplaceRequest) -> Result<ReplacePreview, SearchError> {
    let (root, matcher) = prepare(request)?;
    let filter = SearchFilter::new(&request.query, &root, &request.options)?;
    let args = matching_files_args(&request.query, &root, &request.options);
    let (paths, truncated) = list_paths(args, MAX_FILES, |path| filter.accepts(path))
        .map_err(|message| failure("SEARCH_ERROR", message))?;

    let mut found = ReplacePreview {
        root: root.replace('\\', "/"),
        truncated,
        ..Default::default()
    };
    let mut lines_left = MAX_LINES;
    for path in paths {
        let path = PathBuf::from(path);
        let Ok(relative) = path.strip_prefix(&root) else {
            continue;
        };
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("[Replace] operation=preview stage=read error={error}");
                found.skipped += 1;
                continue;
            }
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            found.skipped += 1;
            continue;
        };
        let edited = rewrite(text, &matcher, request, lines_left.min(MAX_LINES_PER_FILE))?;
        if edited.count == 0 {
            continue;
        }
        lines_left -= edited.lines.len();
        found.files.push(ReplaceFile {
            path: relative.to_string_lossy().replace('\\', "/"),
            digest: digest(&bytes),
            count: edited.count,
            lines: edited.lines,
            hidden_lines: edited.hidden_lines,
        });
    }
    Ok(found)
}

pub fn apply(request: &ReplaceApplyRequest) -> Result<ReplaceResult, SearchError> {
    let (root, matcher) = prepare(&request.replace)?;
    if request.files.len() > MAX_FILES {
        return Err(failure(
            "TOO_MANY_FILES",
            format!("At most {MAX_FILES} files can be changed at once"),
        ));
    }
    let mut result = ReplaceResult::default();
    for target in &request.files {
        match replace_in_file(Path::new(&root), target, &matcher, &request.replace) {
            Ok(count) => result.replaced.push(ReplacedFile {
                path: target.path.clone(),
                count,
            }),
            Err(error) => {
                log::warn!("[Replace] operation=apply stable_code={}", error.code);
                result.failed.push(ReplaceFailure {
                    path: target.path.clone(),
                    code: error.code.to_string(),
                    message: error.message,
                });
            }
        }
    }
    log::info!(
        "[Replace] operation=apply replaced={} failed={}",
        result.replaced.len(),
        result.failed.len()
    );
    Ok(result)
}

fn failure(code: &'static str, message: impl Into<String>) -> SearchError {
    SearchError {
        code,
        message: message.into(),
    }
}

fn prepare(request: &ReplaceRequest) -> Result<(String, Regex), SearchError> {
    if request.query.is_empty() {
        return Err(failure("EMPTY_QUERY", "Nothing to search for"));
    }
    if request.query.chars().count() > MAX_SEARCH_QUERY_LEN {
        return Err(failure(
            "QUERY_TOO_LONG",
            format!("Search query too long (max {MAX_SEARCH_QUERY_LEN} characters)"),
        ));
    }
    let root = validated_search_root(&request.scope_root, &request.root_path).map_err(|error| {
        failure(
            "PATH_VALIDATION_FAILED",
            format!("Invalid search path: {error}"),
        )
    })?;
    Ok((root, request.options.matcher(&request.query)?))
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

struct Rewrite {
    text: String,
    count: usize,
    lines: Vec<ReplaceLine>,
    hidden_lines: usize,
}

struct Edit {
    start: usize,
    end: usize,
    replacement: String,
}

/// Matches line by line, as ripgrep does, and keeps every line ending.
fn rewrite(
    text: &str,
    matcher: &Regex,
    request: &ReplaceRequest,
    show: usize,
) -> Result<Rewrite, SearchError> {
    let mut out = Rewrite {
        text: String::with_capacity(text.len()),
        count: 0,
        lines: Vec::new(),
        hidden_lines: 0,
    };
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    out.text.push_str(&text[..text.len() - body.len()]);

    let mut output_len = text.len();
    for (index, line) in body.split_inclusive('\n').enumerate() {
        let content = line.trim_end_matches(['\r', '\n']);
        let mut edits = Vec::new();
        for captures in matcher.captures_iter(content) {
            let Some(found) = captures.get(0).filter(|found| !found.is_empty()) else {
                continue;
            };
            if out.count >= MAX_REPLACEMENTS {
                return Err(failure(
                    "REPLACEMENT_LIMIT_EXCEEDED",
                    format!("More than {MAX_REPLACEMENTS} replacements"),
                ));
            }
            let replacement_len = if request.options.regex {
                expanded_len(&captures, &request.replacement)
            } else {
                request.replacement.len()
            };
            output_len = output_len
                .checked_add(replacement_len)
                .and_then(|length| length.checked_sub(found.len()))
                .ok_or_else(|| failure("REPLACEMENT_LIMIT_EXCEEDED", "Replacement is too large"))?;
            if output_len > MAX_REWRITE_BYTES {
                return Err(failure(
                    "REPLACEMENT_LIMIT_EXCEEDED",
                    format!("Expanded file exceeds {MAX_REWRITE_BYTES} bytes"),
                ));
            }
            let mut replacement = String::with_capacity(replacement_len);
            if request.options.regex {
                captures.expand(&request.replacement, &mut replacement);
            } else {
                replacement.push_str(&request.replacement);
            }
            if replacement != found.as_str() {
                edits.push(Edit {
                    start: found.start(),
                    end: found.end(),
                    replacement,
                });
            }
        }

        let mut copied = 0;
        for edit in &edits {
            out.text.push_str(&line[copied..edit.start]);
            out.text.push_str(&edit.replacement);
            copied = edit.end;
        }
        out.text.push_str(&line[copied..]);

        out.count += edits.len();
        if edits.is_empty() {
            continue;
        }
        if out.lines.len() < show {
            out.lines.push(ReplaceLine {
                line_number: index + 1,
                parts: shown_parts(content, &edits),
            });
        } else {
            out.hidden_lines += 1;
        }
    }
    Ok(out)
}

fn expanded_len(captures: &regex::Captures<'_>, template: &str) -> usize {
    let bytes = template.as_bytes();
    let mut total = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'$' {
            total += 1;
            at += 1;
            continue;
        }
        at += 1;
        if at < bytes.len() && bytes[at] == b'{' {
            at += 1;
            let name_start = at;
            while at < bytes.len() && bytes[at] != b'}' {
                at += 1;
            }
            if at < bytes.len() {
                if let Ok(name) = std::str::from_utf8(&bytes[name_start..at]) {
                    total += captures.name(name).map_or(0, |value| value.as_str().len());
                }
                at += 1;
                continue;
            }
        } else {
            let name_start = at;
            while at < bytes.len()
                && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_')
            {
                at += 1;
            }
            if at > name_start {
                if let Ok(name) = std::str::from_utf8(&bytes[name_start..at]) {
                    total += name
                        .parse::<usize>()
                        .ok()
                        .and_then(|index| captures.get(index))
                        .or_else(|| captures.name(name))
                        .map_or(0, |value| value.as_str().len());
                }
                continue;
            }
        }
        total += 1;
    }
    total
}

/// The part of a line around its first change, so minified files stay small.
fn shown_parts(line: &str, edits: &[Edit]) -> Vec<ReplacePart> {
    let first = edits.first().map_or(0, |edit| edit.start);
    let from = line[..first]
        .char_indices()
        .rev()
        .nth(CHARS_BEFORE_MATCH)
        .map_or(0, |(at, _)| at);
    let to = from + clip(&line[from..]).len();
    let mut parts = Vec::new();
    let mut at = from;
    for edit in edits.iter().take_while(|edit| edit.start < to) {
        if edit.start > at {
            parts.push(ReplacePart {
                text: line[at..edit.start].to_string(),
                replacement: None,
            });
        }
        at = edit.end.min(to);
        parts.push(ReplacePart {
            text: line[edit.start..at].to_string(),
            replacement: Some(clip(&edit.replacement).to_string()),
        });
    }
    if at < to {
        parts.push(ReplacePart {
            text: line[at..to].to_string(),
            replacement: None,
        });
    }
    parts
}

fn clip(text: &str) -> &str {
    text.char_indices()
        .nth(MAX_SHOWN_CHARS)
        .map_or(text, |(end, _)| &text[..end])
}

fn replace_in_file(
    root: &Path,
    target: &ReplaceTarget,
    matcher: &Regex,
    request: &ReplaceRequest,
) -> Result<usize, SearchError> {
    let _write_guard = write_lock::acquire();
    let relative = Path::new(&target.path);
    let plain = relative
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if !plain || target.path.is_empty() {
        return Err(failure("PATH_VALIDATION_FAILED", "Invalid file path"));
    }
    let path = root.join(relative);
    let unreadable = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => failure("CHANGED", "The file no longer exists"),
        _ => failure("READ_ERROR", error.to_string()),
    };
    // Equal only when no part of the path is a link, which could lead outside.
    if path.canonicalize().map_err(unreadable)? != path {
        return Err(failure(
            "PATH_VALIDATION_FAILED",
            "The path goes through a symbolic link",
        ));
    }
    let metadata = fs::metadata(&path).map_err(unreadable)?;
    if !metadata.is_file() {
        return Err(failure("PATH_VALIDATION_FAILED", "Not a file"));
    }
    if metadata.permissions().readonly() {
        return Err(failure("READ_ONLY", "The file is read-only"));
    }
    let changed = || failure("CHANGED", "The file changed after the preview");
    if metadata.len() > MAX_FILE_BYTES {
        return Err(changed());
    }
    let bytes = fs::read(&path).map_err(unreadable)?;
    if digest(&bytes) != target.digest {
        return Err(changed());
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| failure("READ_ERROR", "The file is not UTF-8 text"))?;
    let edited = rewrite(text, matcher, request, 0)?;
    if edited.count == 0 {
        return Ok(0);
    }

    let temporary = Temporary::write(&path, edited.text.as_bytes(), metadata.permissions())
        .map_err(|error| failure("WRITE_ERROR", error.to_string()))?;
    if fs::read(&path).map_err(unreadable)? != bytes {
        return Err(changed());
    }
    temporary
        .replace(&path)
        .map_err(|error| failure("WRITE_ERROR", error.to_string()))?;
    Ok(edited.count)
}

/// The new content next to its target, removed unless it takes its place.
struct Temporary(Option<PathBuf>);

impl Temporary {
    fn write(target: &Path, bytes: &[u8], permissions: fs::Permissions) -> io::Result<Self> {
        let path = target.with_file_name(format!(".se-replace-{}.tmp", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            ;
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        let temporary = Self(Some(path));
        file.write_all(bytes)?;
        file.set_permissions(permissions)?;
        file.sync_all()?;
        Ok(temporary)
    }

    fn replace(mut self, target: &Path) -> io::Result<()> {
        if let Some(path) = &self.0 {
            fs::rename(path, target)?;
        }
        self.0 = None;
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            if let Err(error) = fs::remove_file(path) {
                log::warn!("[Replace] operation=apply stage=remove_temporary error={error}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let base = std::env::temp_dir().canonicalize().unwrap();
        let dir = tempfile::tempdir_in(base).unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    fn request(dir: &Path, query: &str, replacement: &str, regex: bool) -> ReplaceRequest {
        let root = dir.to_string_lossy().to_string();
        ReplaceRequest {
            scope_root: root.clone(),
            root_path: root,
            query: query.to_string(),
            replacement: replacement.to_string(),
            options: SearchOptions {
                regex,
                ..Default::default()
            },
        }
    }

    fn apply_all(replace: ReplaceRequest, found: &ReplacePreview) -> ReplaceResult {
        let files = found
            .files
            .iter()
            .map(|file| ReplaceTarget {
                path: file.path.clone(),
                digest: file.digest.clone(),
            })
            .collect();
        apply(&ReplaceApplyRequest { replace, files }).unwrap()
    }

    fn read(dir: &Path, path: &str) -> String {
        fs::read_to_string(dir.join(path)).unwrap()
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with(".se-replace-")
            })
            .count()
    }

    #[test]
    fn replace_previews_first_and_keeps_line_endings() {
        let text = "\u{feff}Old one\r\nkeep\r\nold, OLD";
        let dir = project(&[("src/a.txt", text), ("b.txt", "nothing")]);
        let replace = request(dir.path(), "old", "$1new", false);
        let found = preview(&replace).unwrap();
        assert_eq!(read(dir.path(), "src/a.txt"), text);
        assert_eq!(found.files.len(), 1);
        let file = &found.files[0];
        assert_eq!((file.path.as_str(), file.count), ("src/a.txt", 3));
        let part = |text: &str, replacement: Option<&str>| ReplacePart {
            text: text.to_string(),
            replacement: replacement.map(str::to_string),
        };
        assert_eq!(
            file.lines,
            [
                ReplaceLine {
                    line_number: 1,
                    parts: vec![part("Old", Some("$1new")), part(" one", None)],
                },
                ReplaceLine {
                    line_number: 3,
                    parts: vec![
                        part("old", Some("$1new")),
                        part(", ", None),
                        part("OLD", Some("$1new")),
                    ],
                },
            ]
        );

        let result = apply_all(replace, &found);
        assert!(result.failed.is_empty(), "{:?}", result.failed);
        assert_eq!(result.replaced[0].count, 3);
        assert_eq!(
            read(dir.path(), "src/a.txt"),
            "\u{feff}$1new one\r\nkeep\r\n$1new, $1new"
        );
        assert_eq!(leftovers(&dir.path().join("src")), 0);
    }

    #[test]
    fn replace_expands_groups_only_for_regular_expressions() {
        let dir = project(&[("a.ts", "get(name)\nget(size)\n")]);
        let replace = request(dir.path(), r"get\((\w+)\)", "read_${1}()", true);
        let found = preview(&replace).unwrap();
        apply_all(replace, &found);
        assert_eq!(read(dir.path(), "a.ts"), "read_name()\nread_size()\n");
        // Empty matches would insert text between all characters.
        assert!(preview(&request(dir.path(), "x*", "y", true))
            .unwrap()
            .files
            .is_empty());
    }

    #[test]
    fn replace_leaves_files_that_changed_after_the_preview() {
        let dir = project(&[("a.txt", "old"), ("b.txt", "old"), ("c.txt", "old")]);
        let replace = request(dir.path(), "old", "new", false);
        let found = preview(&replace).unwrap();
        fs::write(dir.path().join("a.txt"), "old and edited").unwrap();
        fs::remove_file(dir.path().join("b.txt")).unwrap();
        let result = apply_all(replace, &found);
        let codes: Vec<_> = result
            .failed
            .iter()
            .map(|file| file.code.as_str())
            .collect();
        assert_eq!(codes, ["CHANGED", "CHANGED"]);
        assert_eq!(read(dir.path(), "a.txt"), "old and edited");
        assert!(!dir.path().join("b.txt").exists());
        assert_eq!(read(dir.path(), "c.txt"), "new");
        assert_eq!(leftovers(dir.path()), 0);
    }

    #[test]
    fn replace_never_writes_outside_the_root() {
        let dir = project(&[("app/a.txt", "old"), ("secret.txt", "old")]);
        let digest = digest(b"old");
        let outside = dir.path().join("secret.txt").to_string_lossy().to_string();
        let files = ["../secret.txt", outside.as_str(), ""]
            .map(|path| ReplaceTarget {
                path: path.to_string(),
                digest: digest.clone(),
            })
            .to_vec();
        let replace = request(&dir.path().join("app"), "old", "new", false);
        let result = apply(&ReplaceApplyRequest { replace, files }).unwrap();
        assert!(result.replaced.is_empty());
        assert!(result
            .failed
            .iter()
            .all(|file| file.code == "PATH_VALIDATION_FAILED"));
        assert_eq!(read(dir.path(), "secret.txt"), "old");
    }

    #[cfg(unix)]
    #[test]
    fn replace_respects_links_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = project(&[
            ("app/run.sh", "old"),
            ("app/fixed.txt", "old"),
            ("out/x.txt", "old"),
        ]);
        let app = dir.path().join("app");
        symlink(dir.path().join("out"), app.join("linked")).unwrap();
        let mode = |path: &str, mode| {
            fs::set_permissions(app.join(path), fs::Permissions::from_mode(mode)).unwrap();
        };
        mode("run.sh", 0o755);
        mode("fixed.txt", 0o444);
        let files = ["run.sh", "fixed.txt", "linked/x.txt"]
            .map(|path| ReplaceTarget {
                path: path.to_string(),
                digest: digest(b"old"),
            })
            .to_vec();
        let replace = request(&app, "old", "new", false);
        let result = apply(&ReplaceApplyRequest { replace, files }).unwrap();
        let codes: Vec<_> = result
            .failed
            .iter()
            .map(|file| file.code.as_str())
            .collect();
        assert_eq!(codes, ["READ_ONLY", "PATH_VALIDATION_FAILED"]);
        assert_eq!(read(&app, "run.sh"), "new");
        let kept = fs::metadata(app.join("run.sh")).unwrap().permissions();
        assert_eq!(kept.mode() & 0o777, 0o755);
        assert_eq!(read(dir.path(), "out/x.txt"), "old");
    }

    #[test]
    fn replace_shows_long_lines_around_the_change() {
        let line = format!("{}old{}", "é".repeat(5000), "x".repeat(5000));
        let dir = project(&[("min.js", &line)]);
        let found = preview(&request(dir.path(), "old", "new", false)).unwrap();
        let parts = &found.files[0].lines[0].parts;
        assert_eq!(parts[1].text, "old");
        let shown: usize = parts.iter().map(|part| part.text.chars().count()).sum();
        assert_eq!(shown, MAX_SHOWN_CHARS);
    }

    #[test]
    fn replace_rejects_unusable_requests() {
        let dir = project(&[("a.txt", "old")]);
        let code = |request: ReplaceRequest| preview(&request).unwrap_err().code;
        assert_eq!(code(request(dir.path(), "", "x", false)), "EMPTY_QUERY");
        assert_eq!(code(request(dir.path(), "(", "x", true)), "INVALID_REGEX");
        let missing = dir.path().join("missing");
        assert_eq!(
            code(request(&missing, "old", "x", false)),
            "PATH_VALIDATION_FAILED"
        );
    }
}
