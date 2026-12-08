//! Reading and writing dotenv-style files.
//!
//! The engine reads its configuration from the process environment, and a
//! dotenv file is the convention for keeping it: `.env` in the working
//! directory or the nearest ancestor. The GUI edits that file, so the
//! parsing and the writing live here, next to the settings that read them.

use std::path::{Path, PathBuf};

/// The name of the dotenv file the engine looks for.
pub const ENV_FILE_NAME: &str = ".env";

/// Read a dotenv-style file into key/value pairs.
///
/// Blank lines and `#` comments are ignored, values may be quoted, and a line
/// without `=` is skipped. Kept pure so it is testable without touching the
/// process environment.
#[must_use]
pub fn parse_env_file(content: &str) -> Vec<(String, String)> {
    content
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                return None;
            }
            let value = value.trim().trim_matches(['"', '\'']);
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Load a dotenv-style file into the process environment.
///
/// Variables that are already set are left untouched.
///
/// # Errors
///
/// Returns a readable error when the file cannot be read.
pub fn load_env_file(path: &Path) -> Result<(), String> {
    let content = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    for (key, value) in parse_env_file(&content) {
        if std::env::var_os(&key).is_none() {
            std::env::set_var(key, value);
        }
    }
    Ok(())
}

/// Load `.env` from the current directory or its nearest ancestor.
///
/// Existing environment variables always win, so an explicit `export` is never
/// shadowed by a checked-in file. Returns the path that was loaded, if any.
///
/// # Errors
///
/// Returns an error when a discovered file cannot be read.
pub fn load_default_env() -> Result<Option<PathBuf>, String> {
    let current = std::env::current_dir().map_err(|error| format!("cannot read cwd: {error}"))?;
    let Some(path) = find_dotenv_from(&current) else {
        return Ok(None);
    };
    load_env_file(&path)?;
    Ok(Some(path))
}

/// The `.env` file at or above a directory.
#[must_use]
pub fn find_dotenv_from(start: &Path) -> Option<PathBuf> {
    let mut directory = Some(start);
    while let Some(current) = directory {
        let candidate = current.join(ENV_FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
        directory = current.parent();
    }
    None
}

/// Write key/value pairs into a dotenv file, keeping the rest of it.
///
/// A key that is already in the file is replaced in place, so the comments and
/// the order around it survive; a key that is not in the file is appended.
///
/// # Errors
///
/// Returns a readable error when the file cannot be read or written.
pub fn update_env_file(path: &Path, entries: &[(String, String)]) -> Result<(), String> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    for (key, value) in entries {
        let rendered = format!("{key}={value}");
        let mut replaced = false;
        for line in &mut lines {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((existing_key, _)) = trimmed.split_once('=') else {
                continue;
            };
            if existing_key.trim() == key {
                line.clone_from(&rendered);
                replaced = true;
                break;
            }
        }
        if !replaced {
            lines.push(rendered);
        }
    }
    let mut content = lines.join("\n");
    if !content.ends_with('\n') {
        content.push('\n');
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
    }
    std::fs::write(path, content)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// The values a dotenv file holds, in file order.
#[must_use]
pub fn read_env_file(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .map(|content| parse_env_file(&content))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_dotenv_is_parsed_into_pairs() {
        let pairs = parse_env_file(
            "# a comment\n\nSTRIX_LLM=qwen3\nLLM_API_BASE=\"http://127.0.0.1:8080/v1\"\nBROKEN\n",
        );
        assert_eq!(
            pairs,
            vec![
                ("STRIX_LLM".to_owned(), "qwen3".to_owned()),
                (
                    "LLM_API_BASE".to_owned(),
                    "http://127.0.0.1:8080/v1".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn an_existing_key_is_replaced_in_place() {
        let dir = std::env::temp_dir().join(format!("strix-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(".env");
        std::fs::write(&path, "# keep me\nSTRIX_LLM=old\nOTHER=1\n").expect("write");
        update_env_file(
            &path,
            &[
                ("STRIX_LLM".to_owned(), "new".to_owned()),
                (
                    "LLM_API_BASE".to_owned(),
                    "http://127.0.0.1:8080/v1".to_owned(),
                ),
            ],
        )
        .expect("update");
        let content = std::fs::read_to_string(&path).expect("read");
        assert!(content.contains("# keep me"));
        assert!(content.contains("STRIX_LLM=new"));
        assert!(content.contains("OTHER=1"));
        assert!(content.contains("LLM_API_BASE=http://127.0.0.1:8080/v1"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_file_is_created() {
        let dir = std::env::temp_dir().join(format!("strix-env-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(".env");
        update_env_file(&path, &[("STRIX_LLM".to_owned(), "qwen3".to_owned())]).expect("update");
        assert_eq!(
            read_env_file(&path),
            vec![("STRIX_LLM".to_owned(), "qwen3".to_owned())]
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
