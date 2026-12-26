//! State that persists across runs: the last folder, recent folders and the theme.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// The user's home folder (`HOME`, or the profile folder on Windows).
pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| !home.as_os_str().is_empty())
}

/// An environment variable holding an absolute path; relative ones are ignored, as the XDG
/// spec asks.
fn path_var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Where Moth keeps its settings and state: `~/Library/Application Support/moth` on macOS,
/// `%APPDATA%\moth` on Windows and `$XDG_CONFIG_HOME/moth` (or `~/.config/moth`) elsewhere.
pub fn state_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        home_dir()?.join("Library/Application Support")
    } else if cfg!(windows) {
        path_var("APPDATA").or_else(home_dir)?
    } else {
        path_var("XDG_CONFIG_HOME").or_else(|| Some(home_dir()?.join(".config")))?
    };
    Some(base.join("moth"))
}

/// What can be thrown away (downloaded updates): `~/Library/Caches/moth` on macOS,
/// `%LOCALAPPDATA%\moth\cache` on Windows and `$XDG_CACHE_HOME/moth` (or `~/.cache/moth`)
/// elsewhere.
pub fn cache_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(home_dir()?.join("Library/Caches/moth"))
    } else if cfg!(windows) {
        Some(
            path_var("LOCALAPPDATA")
                .or_else(|| path_var("APPDATA"))?
                .join("moth/cache"),
        )
    } else {
        let base = path_var("XDG_CACHE_HOME").or_else(|| Some(home_dir()?.join(".cache")))?;
        Some(base.join("moth"))
    }
}

/// Where the log goes: `~/Library/Logs/moth` on macOS, `%LOCALAPPDATA%\moth\logs` on Windows
/// and `$XDG_STATE_HOME/moth` (or `~/.local/state/moth`) elsewhere.
pub fn log_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(home_dir()?.join("Library/Logs/moth"))
    } else if cfg!(windows) {
        Some(
            path_var("LOCALAPPDATA")
                .or_else(|| path_var("APPDATA"))?
                .join("moth/logs"),
        )
    } else {
        let base = path_var("XDG_STATE_HOME").or_else(|| Some(home_dir()?.join(".local/state")))?;
        Some(base.join("moth"))
    }
}

/// The app used to be called terminalapp (only on macOS): if its folder is still around and
/// there's no Moth folder yet, move the whole thing over (settings, themes, hosts, session,
/// recent folders) so nothing is lost.
pub fn migrate_legacy_dir() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let (Some(home), Some(dir)) = (home_dir(), state_dir()) else {
        return;
    };
    let legacy = home.join("Library/Application Support/terminalapp");
    if let Err(err) = migrate(&legacy, &dir) {
        crate::log::error(format!(
            "couldn't move {} to {}: {err}",
            legacy.display(),
            dir.display()
        ));
    }
}

fn migrate(legacy: &Path, dir: &Path) -> std::io::Result<()> {
    if !legacy.is_dir() || dir.exists() {
        return Ok(());
    }
    std::fs::rename(legacy, dir)?;
    // The zsh integration gets reinstalled under the new name.
    std::fs::remove_file(dir.join("shell/zsh/terminalapp.zsh")).ok();
    Ok(())
}

/// The last saved folder, if it still exists.
pub fn last_cwd() -> Option<PathBuf> {
    read_last_cwd(&state_dir()?)
}

const MAX_RECENT_DIRS: usize = 15;

/// Folders used, most recent first, only those that still exist.
pub fn recent_dirs() -> Vec<PathBuf> {
    state_dir().map(|dir| read_recent(&dir)).unwrap_or_default()
}

/// Saves `cwd` as the last folder and moves it to the front of the recent ones.
pub fn record_dir(cwd: &Path) {
    // Each pane records its folder from the background pool, several at once on startup:
    // one at a time, or a read-modify-write of the recent folders loses another's.
    static RECORDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _recording = RECORDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(dir) = state_dir() {
        let result = write_last_cwd(&dir, cwd).and_then(|()| write_recent(&dir, cwd));
        if let Err(err) = result {
            crate::log::error(format!("couldn't save the current folder: {err}"));
        }
    }
}

/// Replaces `path` with `bytes` so that it's never left half-written: they go to a temp
/// file of their own (two writers never share one), flushed to disk, and renamed over it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Name of the theme picked last time.
pub fn saved_theme() -> Option<String> {
    let text = std::fs::read_to_string(state_dir()?.join("theme")).ok()?;
    Some(text.trim().to_string()).filter(|name| !name.is_empty())
}

pub fn save_theme(name: &str) {
    let Some(dir) = state_dir() else {
        return;
    };
    let result = write_atomic(&dir.join("theme"), name.as_bytes());
    if let Err(err) = result {
        crate::log::error(format!("couldn't save the theme: {err}"));
    }
}

fn read_recent(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(dir.join("recent_dirs"))
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect()
}

fn write_recent(dir: &Path, cwd: &Path) -> std::io::Result<()> {
    let mut dirs = read_recent(dir);
    dirs.retain(|d| d != cwd);
    dirs.insert(0, cwd.to_path_buf());
    dirs.truncate(MAX_RECENT_DIRS);
    let text: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
    write_atomic(&dir.join("recent_dirs"), text.join("\n").as_bytes())
}

fn read_last_cwd(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join("last_cwd")).ok()?;
    let path = PathBuf::from(text.trim_end_matches('\n'));
    path.is_dir().then_some(path)
}

fn write_last_cwd(dir: &Path, cwd: &Path) -> std::io::Result<()> {
    write_atomic(&dir.join("last_cwd"), cwd.as_os_str().as_encoded_bytes())
}

/// Terminal text size, validated before use.
pub fn saved_font_size() -> f32 {
    state_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("font_size")).ok())
        .and_then(|text| text.trim().parse::<f32>().ok())
        .filter(|size| size.is_finite() && (8.0..=32.0).contains(size))
        .unwrap_or(13.5)
}

pub fn save_font_size(size: f32) {
    if let Some(dir) = state_dir()
        && let Err(err) = write_atomic(&dir.join("font_size"), size.to_string().as_bytes())
    {
        crate::log::error(format!("couldn't save the text size: {err}"));
    }
}

/// Whether ⌥/Alt acts as Meta in the terminal. Off by default on macOS, where ⌥ types
/// characters (`@`, `#`, `|` on many layouts); on by default elsewhere, as in Linux terminals.
pub fn option_as_meta() -> bool {
    let saved =
        state_dir().and_then(|dir| std::fs::read_to_string(dir.join("option_as_meta")).ok());
    match saved {
        // An empty file is how it was saved before there was a way to turn it off.
        Some(text) => text.trim() != "0",
        None => !cfg!(target_os = "macos"),
    }
}

pub fn save_option_as_meta(enabled: bool) {
    let Some(dir) = state_dir() else {
        return;
    };
    let value = if enabled { "1" } else { "0" };
    let result = write_atomic(&dir.join("option_as_meta"), value.as_bytes());
    if let Err(err) = result {
        crate::log::error(format!("couldn't save Option as Meta: {err}"));
    }
}

/// Folders of closed tabs; commands are neither saved nor re-run.
pub fn closed_dirs() -> Vec<PathBuf> {
    state_dir()
        .and_then(|dir| std::fs::read(dir.join("closed_tabs.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|dir| dir.is_dir())
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

pub fn save_closed_dirs(dirs: &[PathBuf]) {
    let Some(dir) = state_dir() else {
        return;
    };
    let result = (|| -> anyhow::Result<()> {
        write_atomic(&dir.join("closed_tabs.json"), &serde_json::to_vec(dirs)?)?;
        Ok(())
    })();
    if let Err(err) = result {
        crate::log::error(format!("couldn't save the closed tabs: {err}"));
    }
}

/// Model and reasoning effort chosen in Agent Mode, stored per agent name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentModelSelection {
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub fn saved_agent_model(agent: &str) -> AgentModelSelection {
    state_dir()
        .map(|dir| read_agent_model(&dir, agent))
        .unwrap_or_default()
}

pub fn save_agent_model(agent: &str, selection: &AgentModelSelection) {
    let Some(dir) = state_dir() else {
        return;
    };
    if let Err(err) = write_agent_model(&dir, agent, selection) {
        crate::log::error(format!("couldn't save the agent model: {err}"));
    }
}

fn read_agent_models(dir: &Path) -> BTreeMap<String, AgentModelSelection> {
    std::fs::read(dir.join("agent_mode_models.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn read_agent_model(dir: &Path, agent: &str) -> AgentModelSelection {
    read_agent_models(dir)
        .remove(&agent.to_lowercase())
        .unwrap_or_default()
}

fn write_agent_model(
    dir: &Path,
    agent: &str,
    selection: &AgentModelSelection,
) -> anyhow::Result<()> {
    let mut map = read_agent_models(dir);
    map.insert(agent.to_lowercase(), selection.clone());
    write_atomic(
        &dir.join("agent_mode_models.json"),
        &serde_json::to_vec_pretty(&map)?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_the_old_folder_only_once() {
        let root = std::env::temp_dir().join(format!("moth-migrate-{}", std::process::id()));
        let legacy = root.join("terminalapp");
        let dir = root.join("moth");
        std::fs::create_dir_all(legacy.join("shell/zsh")).unwrap();
        std::fs::write(legacy.join("config.json"), "{}").unwrap();
        std::fs::write(legacy.join("shell/zsh/terminalapp.zsh"), "").unwrap();
        migrate(&legacy, &dir).unwrap();
        assert!(!legacy.exists());
        assert!(dir.join("config.json").exists());
        assert!(!dir.join("shell/zsh/terminalapp.zsh").exists());
        // If a Moth folder already exists, the old one doesn't overwrite it.
        std::fs::create_dir_all(&legacy).unwrap();
        migrate(&legacy, &dir).unwrap();
        assert!(legacy.exists());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn round_trips_and_ignores_missing_dirs() {
        let dir = std::env::temp_dir().join(format!("moth-state-{}", std::process::id()));
        let existing = dir.join("project with spaces");
        std::fs::create_dir_all(&existing).unwrap();

        assert_eq!(read_last_cwd(&dir), None);
        write_last_cwd(&dir, &existing).unwrap();
        assert_eq!(read_last_cwd(&dir), Some(existing.clone()));

        write_last_cwd(&dir, &dir.join("no-longer-exists")).unwrap();
        assert_eq!(read_last_cwd(&dir), None);

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn keeps_recent_dirs_unique_and_most_recent_first() {
        let dir = std::env::temp_dir().join(format!("moth-recent-{}", std::process::id()));
        let a = dir.join("a");
        let b = dir.join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();

        write_recent(&dir, &a).unwrap();
        write_recent(&dir, &b).unwrap();
        write_recent(&dir, &a).unwrap();
        assert_eq!(read_recent(&dir), vec![a, b]);

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn saves_agent_model_per_agent() {
        let dir = std::env::temp_dir().join(format!("moth-agent-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let codex = AgentModelSelection {
            model: Some("gpt-5.4".into()),
            effort: Some("medium".into()),
        };
        let claude = AgentModelSelection {
            model: Some("sonnet".into()),
            effort: None,
        };
        write_agent_model(&dir, "Codex", &codex).unwrap();
        write_agent_model(&dir, "Claude", &claude).unwrap();

        assert_eq!(read_agent_model(&dir, "codex"), codex);
        assert_eq!(read_agent_model(&dir, "claude"), claude);
        assert_eq!(
            read_agent_model(&dir, "gemini"),
            AgentModelSelection::default()
        );

        std::fs::remove_dir_all(dir).ok();
    }
}
