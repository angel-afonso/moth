//! Repository status of the current folder, read with the system `git`.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Maximum files kept per category in [`GitDetails`] so huge dirty trees stay snappy.
pub const MAX_DETAIL_FILES: usize = 100;
/// Maximum commits kept per direction (ahead / behind) in [`GitDetails`].
pub const MAX_DETAIL_COMMITS: usize = 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitStatus {
    /// `None` with a detached HEAD.
    pub branch: Option<String>,
    /// Current commit, abbreviated (or empty in a repo with no commits).
    pub head: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub staged: u32,
    pub modified: u32,
    pub untracked: u32,
    pub conflicted: u32,
    /// Unique changed entries (a file both staged and modified counts once).
    pub total_changes: u32,
    /// Local branches, most recently committed first.
    pub branches: Vec<String>,
}

impl GitStatus {
    /// Display name: the branch, or the commit if HEAD is detached.
    pub fn display_name(&self) -> String {
        match &self.branch {
            Some(branch) => branch.clone(),
            None if self.head.is_empty() => "HEAD".into(),
            None => self.head.clone(),
        }
    }

    pub fn is_clean(&self) -> bool {
        self.total_changes == 0
    }
}

/// A file entry parsed from `git status --porcelain=v2`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitFile {
    /// Single-letter status code (`A`, `M`, `D`, `R`, `C`, `T`, `U`, `?`).
    pub code: char,
    /// Path relative to the repository root.
    pub path: String,
    /// Original path for renames and copies.
    pub orig_path: Option<String>,
}

/// A commit pending push (`ahead`) or pull (`behind`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommit {
    pub hash: String,
    pub subject: String,
}

/// Detailed repository status loaded on demand for the Git Status popover.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitDetails {
    pub status: GitStatus,
    pub repo_root: PathBuf,
    pub staged: Vec<GitFile>,
    pub modified: Vec<GitFile>,
    pub untracked: Vec<GitFile>,
    pub conflicted: Vec<GitFile>,
    pub ahead_commits: Vec<GitCommit>,
    pub behind_commits: Vec<GitCommit>,
}

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    // No optional locks: don't compete with a `git` the user is running.
    // `core.quotepath=false` keeps non-ASCII paths readable instead of octal-escaped.
    command
        .arg("--no-optional-locks")
        .args(["-c", "core.quotepath=false"])
        .arg("-C")
        .arg(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    command
}

fn read_branches(dir: &Path) -> Vec<String> {
    let Ok(output) = git(dir)
        .args([
            "for-each-ref",
            "--sort=-committerdate",
            "--count=60",
            "--format=%(refname:short)",
            "refs/heads/",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .filter(|b| !b.is_empty())
        .collect()
}

fn read_repo_root(dir: &Path) -> PathBuf {
    git(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
            (!root.is_empty()).then(|| PathBuf::from(root))
        })
        .unwrap_or_else(|| dir.to_path_buf())
}

fn read_commits(dir: &Path, range: &str) -> Vec<GitCommit> {
    let max = format!("--max-count={MAX_DETAIL_COMMITS}");
    let Ok(output) = git(dir)
        .args(["log", "--format=%h%x09%s", &max, range, "--"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_commits(&String::from_utf8_lossy(&output.stdout))
}

/// `None` if the folder isn't in a repository or `git` isn't installed.
/// Blocking: call from the background executor.
pub fn read_status(dir: &Path) -> Option<GitStatus> {
    let output = git(dir)
        .args(["status", "--porcelain=v2", "--branch"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut status = parse_porcelain(&String::from_utf8_lossy(&output.stdout));
    status.branches = read_branches(dir);
    Some(status)
}

/// Detailed status including changed file lists and commits pending pull/push.
/// Returns `Ok(None)` when `dir` is not inside a git repository, or `Err(message)`
/// when `git` fails unexpectedly so the popover can surface an error state.
/// Blocking: call from the background executor.
pub fn read_details(dir: &Path) -> Result<Option<GitDetails>, String> {
    let output = git(dir)
        .args(["status", "--porcelain=v2", "--branch"])
        .output()
        .map_err(|err| format!("Couldn't run git: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.to_ascii_lowercase().contains("not a git repository") {
            return Ok(None);
        }
        let reason = if stderr.is_empty() {
            format!("git status exited with {}", output.status)
        } else {
            stderr
        };
        return Err(reason);
    }
    let mut details = parse_porcelain_details(&String::from_utf8_lossy(&output.stdout));
    details.repo_root = read_repo_root(dir);
    details.status.branches = read_branches(dir);
    if details.status.upstream.is_some() {
        if details.status.ahead > 0 {
            details.ahead_commits = read_commits(dir, "@{u}..HEAD");
        }
        if details.status.behind > 0 {
            details.behind_commits = read_commits(dir, "HEAD..@{u}");
        }
    }
    Ok(Some(details))
}

/// Files with changes under `dir`, relative to it, with what changed: modified, deleted or
/// untracked. What `git add` or `git restore` would take. Blocking, but only asked for when
/// one of them is what can be typed.
pub fn changed_files(dir: &Path) -> Vec<(String, String)> {
    let Ok(output) = git(dir)
        .args([
            "ls-files",
            "-z",
            "-t",
            "--modified",
            "--deleted",
            "--others",
            "--exclude-standard",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_changed(&String::from_utf8_lossy(&output.stdout))
}

/// Entries of `git ls-files -z -t`: a status letter, a space and the path. A deleted file
/// is listed as modified too, so the first one of each path wins after sorting deletions
/// first.
fn parse_changed(output: &str) -> Vec<(String, String)> {
    const MAX_CHANGED: usize = 300;
    let mut files: Vec<(String, String)> = Vec::new();
    let mut entries: Vec<(&str, &str)> = output
        .split('\0')
        .filter_map(|entry| entry.split_once(' '))
        .collect();
    entries.sort_by_key(|(tag, _)| *tag != "R");
    for (tag, path) in entries {
        if files.iter().any(|(seen, _)| seen == path) {
            continue;
        }
        let change = match tag {
            "R" => "deleted",
            "C" => "modified",
            "?" => "untracked",
            _ => continue,
        };
        files.push((path.to_string(), change.to_string()));
        if files.len() == MAX_CHANGED {
            break;
        }
    }
    files
}

pub fn parse_porcelain(output: &str) -> GitStatus {
    parse_porcelain_details(output).status
}

pub fn parse_porcelain_details(output: &str) -> GitDetails {
    let mut details = GitDetails::default();
    for line in output.lines() {
        if let Some(header) = line.strip_prefix("# ") {
            let (key, value) = header.split_once(' ').unwrap_or((header, ""));
            match key {
                "branch.oid" if value != "(initial)" => {
                    details.status.head = value.chars().take(7).collect();
                }
                "branch.head" if value != "(detached)" => {
                    details.status.branch = Some(value.to_string());
                }
                "branch.upstream" => details.status.upstream = Some(value.to_string()),
                "branch.ab" => {
                    for part in value.split_whitespace() {
                        if let Some(n) = part.strip_prefix('+') {
                            details.status.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = part.strip_prefix('-') {
                            details.status.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("1 ") {
            let mut fields = rest.splitn(8, ' ');
            let xy = fields.next().unwrap_or("..").as_bytes();
            let path = unquote_path(fields.nth(6).unwrap_or(""));
            record_xy(&mut details, xy, path, None);
        } else if let Some(rest) = line.strip_prefix("2 ") {
            let mut fields = rest.splitn(9, ' ');
            let xy = fields.next().unwrap_or("..").as_bytes();
            let raw = fields.nth(7).unwrap_or("");
            let (new_raw, orig_raw) = match raw.split_once('\t') {
                Some((new, orig)) => (new, Some(orig)),
                None => (raw, None),
            };
            let path = unquote_path(new_raw);
            let orig_path = orig_raw.map(unquote_path);
            record_xy(&mut details, xy, path, orig_path);
        } else if let Some(rest) = line.strip_prefix("u ") {
            let mut fields = rest.splitn(10, ' ');
            let _xy = fields.next();
            let path = unquote_path(fields.nth(8).unwrap_or(""));
            details.status.conflicted += 1;
            details.status.total_changes += 1;
            if details.conflicted.len() < MAX_DETAIL_FILES && !path.is_empty() {
                details.conflicted.push(GitFile {
                    code: 'U',
                    path,
                    orig_path: None,
                });
            }
        } else if let Some(raw_path) = line.strip_prefix("? ") {
            let path = unquote_path(raw_path);
            details.status.untracked += 1;
            details.status.total_changes += 1;
            if details.untracked.len() < MAX_DETAIL_FILES && !path.is_empty() {
                details.untracked.push(GitFile {
                    code: '?',
                    path,
                    orig_path: None,
                });
            }
        }
    }
    details
}

fn record_xy(details: &mut GitDetails, xy: &[u8], path: String, orig_path: Option<String>) {
    let staged_code = xy.first().copied().filter(|&x| x != b'.').map(char::from);
    let worktree_code = xy.get(1).copied().filter(|&y| y != b'.').map(char::from);
    if staged_code.is_some() || worktree_code.is_some() {
        details.status.total_changes += 1;
    }
    if let Some(code) = staged_code {
        details.status.staged += 1;
        if details.staged.len() < MAX_DETAIL_FILES && !path.is_empty() {
            details.staged.push(GitFile {
                code,
                path: path.clone(),
                orig_path,
            });
        }
    }
    if let Some(code) = worktree_code {
        details.status.modified += 1;
        if details.modified.len() < MAX_DETAIL_FILES && !path.is_empty() {
            details.modified.push(GitFile {
                code,
                path,
                orig_path: None,
            });
        }
    }
}

fn parse_commits(output: &str) -> Vec<GitCommit> {
    output
        .lines()
        .filter_map(|line| {
            let (hash, subject) = line.split_once('\t')?;
            if hash.is_empty() {
                return None;
            }
            Some(GitCommit {
                hash: hash.to_string(),
                subject: subject.to_string(),
            })
        })
        .collect()
}

/// Unescapes a C-quoted git path (`"..."`), returning non-quoted paths as-is.
fn unquote_path(raw: &str) -> String {
    let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return raw.to_string();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'\\' => {
                    out.push(b'\\');
                    i += 2;
                }
                b'"' => {
                    out.push(b'"');
                    i += 2;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                }
                b'0'..=b'7'
                    if i + 3 < bytes.len()
                        && (b'0'..=b'7').contains(&bytes[i + 2])
                        && (b'0'..=b'7').contains(&bytes[i + 3]) =>
                {
                    let val = ((bytes[i + 1] - b'0') << 6)
                        | ((bytes[i + 2] - b'0') << 3)
                        | (bytes[i + 3] - b'0');
                    out.push(val);
                    i += 4;
                }
                other => {
                    out.push(other);
                    i += 2;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Shell command to switch branches, with the name in single quotes.
pub fn switch_command(branch: &str) -> String {
    format!("git switch '{}'", branch.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_and_changes() {
        let details = parse_porcelain_details(
            "# branch.oid 3f2a9c1e0d\n\
             # branch.head feat/tabs\n\
             # branch.upstream origin/feat/tabs\n\
             # branch.ab +1 -2\n\
             1 M. N... 100644 100644 100644 abc def src/a.rs\n\
             1 .M N... 100644 100644 100644 abc def src/b.rs\n\
             1 MM N... 100644 100644 100644 abc def src/c.rs\n\
             2 R. N... 100644 100644 100644 abc def R100 new.rs\told.rs\n\
             u UU N... 100644 100644 100644 100644 a b c conflict.rs\n\
             ? notes.md\n",
        );
        let status = &details.status;
        assert_eq!(status.branch.as_deref(), Some("feat/tabs"));
        assert_eq!(status.head, "3f2a9c1");
        assert_eq!(status.upstream.as_deref(), Some("origin/feat/tabs"));
        assert_eq!((status.ahead, status.behind), (1, 2));
        assert_eq!((status.staged, status.modified), (3, 2));
        assert_eq!((status.untracked, status.conflicted), (1, 1));
        // `src/c.rs` is both staged and modified, so unique dirty entries = 6.
        assert_eq!(status.total_changes, 6);
        assert!(!status.is_clean());

        assert_eq!(
            details.staged,
            vec![
                GitFile {
                    code: 'M',
                    path: "src/a.rs".into(),
                    orig_path: None,
                },
                GitFile {
                    code: 'M',
                    path: "src/c.rs".into(),
                    orig_path: None,
                },
                GitFile {
                    code: 'R',
                    path: "new.rs".into(),
                    orig_path: Some("old.rs".into()),
                },
            ]
        );
        assert_eq!(
            details.modified,
            vec![
                GitFile {
                    code: 'M',
                    path: "src/b.rs".into(),
                    orig_path: None,
                },
                GitFile {
                    code: 'M',
                    path: "src/c.rs".into(),
                    orig_path: None,
                },
            ]
        );
        assert_eq!(
            details.conflicted,
            vec![GitFile {
                code: 'U',
                path: "conflict.rs".into(),
                orig_path: None,
            }]
        );
        assert_eq!(
            details.untracked,
            vec![GitFile {
                code: '?',
                path: "notes.md".into(),
                orig_path: None,
            }]
        );
    }

    #[test]
    fn parses_spaces_and_quoted_paths() {
        let details = parse_porcelain_details(
            "1 A. N... 000000 100644 100644 000 abc docs/my file.md\n\
             ? \"dir/file with \\\"quote\\\".txt\"\n\
             ? \"caf\\303\\251.txt\"\n",
        );
        assert_eq!(details.status.total_changes, 3);
        assert_eq!(details.staged[0].path, "docs/my file.md");
        assert_eq!(details.untracked[0].path, "dir/file with \"quote\".txt");
        assert_eq!(details.untracked[1].path, "café.txt");
    }

    #[test]
    fn parses_commit_lines() {
        let commits =
            parse_commits("a1b2c3d\tfeat: add git status\n9f8e7d6\tfix: tab\tin subject\n");
        assert_eq!(
            commits,
            vec![
                GitCommit {
                    hash: "a1b2c3d".into(),
                    subject: "feat: add git status".into(),
                },
                GitCommit {
                    hash: "9f8e7d6".into(),
                    subject: "fix: tab\tin subject".into(),
                },
            ]
        );
    }

    #[test]
    fn detached_and_initial() {
        let detached = parse_porcelain("# branch.oid 1234567890\n# branch.head (detached)\n");
        assert_eq!(detached.branch, None);
        assert_eq!(detached.display_name(), "1234567");
        assert!(detached.is_clean());

        let initial = parse_porcelain("# branch.oid (initial)\n# branch.head main\n");
        assert_eq!(initial.display_name(), "main");
        assert_eq!(initial.total_changes, 0);
        assert!(initial.is_clean());
    }

    #[test]
    fn lists_changed_files_once() {
        let output = "C src/main.rs\0C old.rs\0R old.rs\0? notes with space.md\0H kept.rs\0";
        assert_eq!(
            parse_changed(output),
            vec![
                ("old.rs".to_string(), "deleted".to_string()),
                ("src/main.rs".to_string(), "modified".to_string()),
                ("notes with space.md".to_string(), "untracked".to_string()),
            ]
        );
    }

    #[test]
    fn caps_detail_file_lists_while_preserving_exact_counts() {
        let mut output = String::new();
        for i in 0..(MAX_DETAIL_FILES + 25) {
            output.push_str(&format!("? file_{i}.txt\n"));
        }
        let details = parse_porcelain_details(&output);
        assert_eq!(details.status.untracked as usize, MAX_DETAIL_FILES + 25);
        assert_eq!(details.status.total_changes as usize, MAX_DETAIL_FILES + 25);
        assert_eq!(details.untracked.len(), MAX_DETAIL_FILES);
    }

    #[test]
    fn quotes_branch_names() {
        assert_eq!(switch_command("feat/tabs"), "git switch 'feat/tabs'");
        assert_eq!(switch_command("it's"), r"git switch 'it'\''s'");
    }
}
