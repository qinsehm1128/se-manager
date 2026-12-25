//! Search options shared by the desktop commands and the `/search` routes.
//!
//! Paths are filtered here rather than with ripgrep's `-g`: an include glob
//! there overrides ignore files and the built-in exclusions, and in `--files`
//! mode it widens the file name match instead of narrowing it.

use std::io::{BufRead, BufReader};
use std::process::Stdio;

use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;

use crate::commands::{configure_background_command, detect_rg_path};

const MAX_PATTERNS: usize = 64;
const MAX_RANGES: usize = 100;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    /// Globs or folder names; empty searches everywhere.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl SearchOptions {
    /// Whether file names need more than "contains, ignoring case".
    pub fn changes_matching(&self) -> bool {
        self.case_sensitive || self.whole_word || self.regex
    }

    /// The query as ripgrep reads it with the same options.
    pub fn matcher(&self, query: &str) -> Result<Regex, SearchError> {
        let mut pattern = if self.regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        if self.whole_word {
            // The boundaries of `rg -w`, which also let "-x" match as a word.
            pattern = format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}");
        }
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .build()
            .map_err(|error| SearchError {
                code: "INVALID_REGEX",
                message: format!("Invalid regular expression: {error}"),
            })
    }
}

#[derive(Debug)]
pub struct SearchError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub struct SearchFilter {
    root: String,
    include: Option<GlobSet>,
    exclude: Option<GlobSet>,
    name: Option<Regex>,
}

impl SearchFilter {
    pub fn new(query: &str, root: &str, options: &SearchOptions) -> Result<Self, SearchError> {
        let matcher = options.matcher(query)?;
        Ok(Self {
            root: plain(root).trim_end_matches('/').to_string(),
            include: globs(&options.include)?,
            exclude: globs(&options.exclude)?,
            name: options.changes_matching().then_some(matcher),
        })
    }

    pub fn accepts(&self, path: &str) -> bool {
        if self.include.is_none() && self.exclude.is_none() {
            return true;
        }
        let path = plain(path);
        let relative = path
            .strip_prefix(&self.root)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(&path);
        self.include
            .as_ref()
            .is_none_or(|set| set.is_match(relative))
            && !self
                .exclude
                .as_ref()
                .is_some_and(|set| set.is_match(relative))
    }

    /// [`Self::accepts`] for a file name search, where the name must match too.
    pub fn accepts_name(&self, path: &str) -> bool {
        let path = path.replace('\\', "/");
        let name = path.rsplit('/').next().unwrap_or(&path);
        self.name
            .as_ref()
            .is_none_or(|matcher| matcher.is_match(name))
            && self.accepts(&path)
    }
}

/// Where a ripgrep `match` message matched, as UTF-16 offsets into `line`.
pub fn match_ranges(message: &serde_json::Value, line: &str) -> Vec<[usize; 2]> {
    let mut ranges = Vec::new();
    let (mut bytes, mut units) = (0, 0);
    let mut advance = |to: usize| -> Option<usize> {
        units += line.get(bytes..to)?.encode_utf16().count();
        bytes = to;
        Some(units)
    };
    let found = message["data"]["submatches"].as_array();
    for part in found.into_iter().flatten().take(MAX_RANGES) {
        let offset = |key: &str| part[key].as_u64().map(|at| (at as usize).min(line.len()));
        let (Some(start), Some(end)) = (offset("start"), offset("end")) else {
            break;
        };
        if start == end {
            continue;
        }
        let (Some(start), Some(end)) = (advance(start), advance(end)) else {
            break;
        };
        ranges.push([start, end]);
    }
    ranges
}

/// The accepted paths ripgrep prints, and whether there were more than `limit`.
/// Reads them one by one, so a huge tree stops at the limit.
pub fn list_paths(
    args: Vec<String>,
    limit: usize,
    accepts: impl Fn(&str) -> bool,
) -> Result<(Vec<String>, bool), String> {
    let mut command = std::process::Command::new(detect_rg_path());
    command
        .arg("--null")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_background_command(&mut command);
    let mut child = command
        .spawn()
        .map_err(|error| format!("rg spawn failed: {error}"))?;
    let mut paths = Vec::new();
    let mut truncated = false;
    let mut failure = None;
    match child.stdout.take() {
        Some(stdout) => {
            for line in BufReader::new(stdout).split(b'\0') {
                // A name that is not UTF-8 cannot be passed on as text.
                let path = match line.map(String::from_utf8) {
                    Ok(Ok(path)) => path,
                    Ok(Err(_)) => continue,
                    Err(error) => {
                        failure = Some(format!("stdout read error: {error}"));
                        break;
                    }
                };
                if !accepts(&path) {
                    continue;
                }
                if paths.len() >= limit {
                    truncated = true;
                    break;
                }
                paths.push(path);
            }
        }
        None => failure = Some("failed to capture rg stdout".to_string()),
    }
    // Stopped early: nobody drains the pipe any more, so rg would never exit.
    if truncated || failure.is_some() {
        if let Err(error) = child.kill() {
            log::warn!("[Search] operation=list_paths stage=kill error={error}");
        }
    }
    let status = child
        .wait()
        .map_err(|error| format!("rg wait failed: {error}"))?;
    if let Some(failure) = failure {
        return Err(failure);
    }
    // 1 means "no matches"; 2 also covers a single unreadable folder.
    if !truncated && !matches!(status.code(), Some(0 | 1)) {
        if paths.is_empty() {
            return Err(format!("rg failed ({status})"));
        }
        log::warn!("[Search] operation=list_paths stable_code=PARTIAL status={status}");
    }
    Ok((paths, truncated))
}

/// Forward slashes, without the prefix Windows puts on canonical paths.
fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("//?/").unwrap_or(&path).to_string()
}

fn globs(patterns: &[String]) -> Result<Option<GlobSet>, SearchError> {
    let invalid = |message: String| SearchError {
        code: "INVALID_GLOB",
        message,
    };
    if patterns.len() > MAX_PATTERNS {
        return Err(invalid(format!("More than {MAX_PATTERNS} path patterns")));
    }
    let mut set = GlobSetBuilder::new();
    let mut any = false;
    for pattern in patterns {
        let pattern = pattern.trim().replace('\\', "/");
        let pattern = pattern.trim_start_matches("./").trim_end_matches('/');
        if pattern.is_empty() {
            continue;
        }
        any = true;
        // Without a slash it names a file or folder at any depth.
        let anchored = match pattern.strip_prefix('/') {
            Some(from_root) => from_root.to_string(),
            None if pattern.contains('/') => pattern.to_string(),
            None => format!("**/{pattern}"),
        };
        for glob in [anchored.clone(), format!("{anchored}/**")] {
            set.add(Glob::new(&glob).map_err(|error| {
                invalid(format!(
                    "Invalid path pattern \"{pattern}\": {}",
                    error.kind()
                ))
            })?);
        }
    }
    if !any {
        return Ok(None);
    }
    set.build()
        .map(Some)
        .map_err(|error| invalid(format!("Invalid path patterns: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(query: &str, options: SearchOptions) -> SearchFilter {
        SearchFilter::new(query, "/work/app", &options).unwrap()
    }

    fn paths(include: &[&str], exclude: &[&str]) -> SearchOptions {
        let owned = |list: &[&str]| list.iter().map(|item| item.to_string()).collect();
        SearchOptions {
            include: owned(include),
            exclude: owned(exclude),
            ..Default::default()
        }
    }

    #[test]
    fn folders_and_globs_select_paths_below_the_root() {
        let only = filter("x", paths(&["src", "*.md"], &["src/gen", "*.test.ts"]));
        assert!(only.accepts("/work/app/src/a.ts"));
        assert!(only.accepts("/work/app/packages/one/src/a.ts"));
        assert!(only.accepts("/work/app/docs/readme.md"));
        assert!(!only.accepts("/work/app/lib/a.ts"));
        assert!(!only.accepts("/work/app/src/gen/a.ts"));
        assert!(!only.accepts("/work/app/src/a.test.ts"));
        // A folder above the root must not count as a match.
        assert!(!filter("x", paths(&["work"], &[])).accepts("/work/app/a.ts"));
        assert!(filter("x", paths(&[" ", ""], &[])).accepts("/work/app/a.ts"));
    }

    #[test]
    fn windows_paths_are_compared_with_forward_slashes() {
        let only = SearchFilter::new("x", r"\\?\C:\work\app", &paths(&["src/ui"], &[])).unwrap();
        assert!(only.accepts(r"C:\work\app\src\ui\a.ts"));
        assert!(!only.accepts(r"C:\work\app\src\b.ts"));
    }

    #[test]
    fn file_names_follow_every_option_and_the_paths() {
        let options = SearchOptions {
            case_sensitive: true,
            whole_word: true,
            include: vec!["src".into()],
            ..Default::default()
        };
        let names = filter("Tab", options);
        assert!(names.accepts_name("/work/app/src/Tab.tsx"));
        assert!(!names.accepts_name("/work/app/src/tab.tsx"));
        assert!(!names.accepts_name("/work/app/src/TabBar.tsx"));
        assert!(!names.accepts_name("/work/app/lib/Tab.tsx"));
        // Only the name counts, never a folder on the way to it.
        assert!(!names.accepts_name("/work/app/src/Tab/index.ts"));
    }

    #[test]
    fn unusable_patterns_are_reported_with_a_code() {
        let regex = SearchOptions {
            regex: true,
            ..Default::default()
        };
        let error = SearchFilter::new("(", "/r", &regex).unwrap_err();
        assert_eq!(error.code, "INVALID_REGEX");
        assert!(SearchFilter::new("(", "/r", &SearchOptions::default()).is_ok());
        let error = SearchFilter::new("x", "/r", &paths(&["{a"], &[])).unwrap_err();
        assert_eq!(error.code, "INVALID_GLOB");
        let many = vec!["a"; MAX_PATTERNS + 1];
        assert!(SearchFilter::new("x", "/r", &paths(&[], &many)).is_err());
    }

    #[test]
    fn match_ranges_count_like_the_renderer() {
        let line = "名😀tab, tab";
        let at = line.find("tab").unwrap();
        let last = line.rfind("tab").unwrap();
        let message = serde_json::json!({ "data": { "submatches": [
            { "start": 0, "end": 0 },
            { "start": at, "end": at + 3 },
            { "start": last, "end": last + 40 },
        ] } });
        assert_eq!(match_ranges(&message, line), [[3, 6], [8, 11]]);
        assert!(match_ranges(&serde_json::json!({}), line).is_empty());
    }

    #[test]
    fn whole_words_follow_ripgrep_even_next_to_punctuation() {
        let words = SearchOptions {
            whole_word: true,
            ..Default::default()
        };
        let flag = words.matcher("-x").unwrap();
        assert!(flag.is_match("run -x now"));
        assert!(!flag.is_match("run -xy now"));
        let word = words.matcher("tab").unwrap();
        assert!(word.is_match("a tab."));
        assert!(!word.is_match("table"));
    }
}
