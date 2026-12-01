//! Embedded markdown skill packs, copied from `strix/skills`.
//!
//! The packs are data: `load_skill` and the prompt renderer read them without
//! touching the source tree at runtime.

use include_dir::{include_dir, Dir};
use sha2::{Digest, Sha256};

static SKILLS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/assets/skills");

/// The SHA-256 of all skill paths and contents, in sorted order.
pub const CHECKSUM: &str = "94787ca8be26c25d826c218c101913a768f64c584352c97eec582f0e4098075e";

/// One embedded skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Bare skill name (`xss`).
    pub name: String,
    /// Directory category (`vulnerabilities`).
    pub category: String,
    /// Frontmatter description, when present.
    pub description: String,
    /// Repository-relative path inside the skill tree.
    pub path: String,
    /// Full markdown body, including frontmatter.
    pub content: String,
}

/// Every embedded skill.
#[must_use]
pub fn all() -> Vec<Skill> {
    let mut skills = Vec::new();
    collect(&SKILLS, &mut skills);
    skills.sort_by(|left, right| left.path.cmp(&right.path));
    skills
}

fn collect(dir: &Dir<'_>, out: &mut Vec<Skill>) {
    for file in dir.files() {
        let path = file.path().to_string_lossy().replace('\\', "/");
        let Some(content) = file.contents_utf8() else {
            continue;
        };
        let mut parts = path.split('/');
        let category = parts.next().unwrap_or("").to_owned();
        let name = path
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim_end_matches(".md")
            .to_owned();
        out.push(Skill {
            name,
            category,
            description: description(content),
            path,
            content: content.to_owned(),
        });
    }
    for child in dir.dirs() {
        collect(child, out);
    }
}

fn description(content: &str) -> String {
    let mut in_front = false;
    for line in content.lines() {
        let line = line.trim();
        if line == "---" {
            if in_front {
                break;
            }
            in_front = true;
            continue;
        }
        if in_front {
            if let Some(value) = line.strip_prefix("description:") {
                return value.trim().to_owned();
            }
        }
    }
    String::new()
}

/// Find a skill by bare name or `category/name`, case-insensitively.
#[must_use]
pub fn load(query: &str) -> Option<Skill> {
    let query = query.trim().to_lowercase();
    all().into_iter().find(|skill| {
        skill.name.to_lowercase() == query
            || skill.path.trim_end_matches(".md").to_lowercase() == query
    })
}

/// Verify the embedded packs against the compiled checksum.
///
/// # Errors
///
/// Returns the computed checksum and the expected one on mismatch.
pub fn verify_integrity() -> Result<(), (String, String)> {
    let mut hasher = Sha256::new();
    for skill in all() {
        hasher.update(skill.path.as_bytes());
        hasher.update([0]);
        hasher.update(skill.content.as_bytes());
        hasher.update([0]);
    }
    let actual = format!("{:x}", hasher.finalize());
    if actual == CHECKSUM {
        Ok(())
    } else {
        Err((actual, CHECKSUM.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn all_python_skills_are_embedded() {
        assert_eq!(all().len(), 78);
        assert!(verify_integrity().is_ok());
    }

    #[test]
    fn a_skill_can_be_loaded_by_bare_name_or_path() {
        assert!(load("xss").is_some());
        assert!(load("vulnerabilities/xss").is_some());
        assert!(load("XSS").is_some());
        assert!(load("no-such-skill").is_none());
    }

    #[test]
    fn frontmatter_descriptions_are_parsed() {
        let skill = load("xss").expect("xss");
        assert_eq!(skill.category, "vulnerabilities");
        assert!(skill.description.to_lowercase().contains("xss"));
    }
}
