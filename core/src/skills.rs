use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub scope: String, // "user" (~/.agents/skills) | "project" (<cwd>/.agents/skills)
    pub path: String,
    pub dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDetail {
    pub summary: SkillSummary,
    pub instructions: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedPromptSkills {
    pub invoked: Vec<SkillSummary>,
    pub augmented_prompt: String,
}

/// Returns the user skills root (`~/.agents/skills` or `$NEOAGENT_SKILLS_DIR` override for tests).
pub fn user_skills_dir() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("NEOAGENT_SKILLS_DIR") {
        if !custom.trim().is_empty() {
            return Some(PathBuf::from(custom));
        }
    }
    dirs::home_dir().map(|h| h.join(".agents").join("skills"))
}

/// Discovers skills from `~/.agents/skills` (user scope) and `<cwd>/.agents/skills` (project scope).
/// Project-scoped skills with the same name override user-scoped skills.
pub fn discover_skills(cwd: Option<&str>) -> Vec<SkillSummary> {
    let mut by_name: BTreeMap<String, SkillSummary> = BTreeMap::new();

    if let Some(user_dir) = user_skills_dir() {
        scan_skills_root(&user_dir, "user", &mut by_name);
    }

    if let Some(c) = cwd {
        if !c.trim().is_empty() {
            let proj_dir = Path::new(c).join(".agents").join("skills");
            scan_skills_root(&proj_dir, "project", &mut by_name);
        }
    }

    by_name.into_values().collect()
}

pub fn load_skill(name: &str, cwd: Option<&str>) -> Option<SkillDetail> {
    let target = name.trim().trim_start_matches('$').to_lowercase();
    if target.is_empty() {
        return None;
    }
    let all = discover_skills(cwd);
    let summary = all
        .into_iter()
        .find(|s| s.name.to_lowercase() == target)?;
    let raw = std::fs::read_to_string(&summary.path).ok()?;
    let (_, _, body) = parse_skill_md(&raw, &summary.name);
    Some(SkillDetail {
        summary,
        instructions: body,
    })
}

/// Detects `$skill-name` invocations in user prompt text, resolves matching skills from
/// `~/.agents/skills` (and `<cwd>/.agents/skills`), and builds an enriched prompt payload
/// that preserves the user's original prompt while attaching full skill instructions cleanly.
pub fn resolve_prompt_skills(prompt: &str, cwd: Option<&str>) -> ResolvedPromptSkills {
    let re = Regex::new(r"(?:^|[\s(\[])\$([A-Za-z0-9][A-Za-z0-9._-]*)").unwrap();
    let available = discover_skills(cwd);
    if available.is_empty() {
        return ResolvedPromptSkills {
            invoked: Vec::new(),
            augmented_prompt: prompt.to_string(),
        };
    }

    let mut seen = HashSet::new();
    let mut invoked_details: Vec<SkillDetail> = Vec::new();

    for caps in re.captures_iter(prompt) {
        let token = caps[1].to_lowercase();
        if seen.contains(&token) {
            continue;
        }
        if let Some(summary) = available.iter().find(|s| s.name.to_lowercase() == token) {
            if let Ok(raw) = std::fs::read_to_string(&summary.path) {
                let (_, _, body) = parse_skill_md(&raw, &summary.name);
                seen.insert(token);
                invoked_details.push(SkillDetail {
                    summary: summary.clone(),
                    instructions: body,
                });
            }
        }
    }

    if invoked_details.is_empty() {
        return ResolvedPromptSkills {
            invoked: Vec::new(),
            augmented_prompt: prompt.to_string(),
        };
    }

    let mut out = String::new();
    out.push_str("<invoked_skills>\n");
    for detail in &invoked_details {
        out.push_str(&format!(
            "<skill name=\"{}\" path=\"{}\" dir=\"{}\">\n{}\n</skill>\n",
            detail.summary.name,
            detail.summary.path,
            detail.summary.dir,
            detail.instructions.trim()
        ));
    }
    out.push_str("</invoked_skills>\n\n");
    out.push_str(prompt);

    ResolvedPromptSkills {
        invoked: invoked_details.into_iter().map(|d| d.summary).collect(),
        augmented_prompt: out,
    }
}

fn scan_skills_root(root: &Path, scope: &str, out: &mut BTreeMap<String, SkillSummary>) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let skill_file = path.join("SKILL.md");
            if skill_file.is_file() {
                let fallback_name = entry.file_name().to_string_lossy().to_string();
                if let Ok(raw) = std::fs::read_to_string(&skill_file) {
                    let (name, description, _) = parse_skill_md(&raw, &fallback_name);
                    out.insert(
                        name.to_lowercase(),
                        SkillSummary {
                            name,
                            description,
                            scope: scope.to_string(),
                            path: skill_file.to_string_lossy().to_string(),
                            dir: path.to_string_lossy().to_string(),
                        },
                    );
                }
            }
        } else if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
            // Also support single-file `<name>.md` skills placed directly in `~/.agents/skills/`
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if stem.eq_ignore_ascii_case("README") {
                    continue;
                }
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    let (name, description, _) = parse_skill_md(&raw, stem);
                    out.insert(
                        name.to_lowercase(),
                        SkillSummary {
                            name,
                            description,
                            scope: scope.to_string(),
                            path: path.to_string_lossy().to_string(),
                            dir: root.to_string_lossy().to_string(),
                        },
                    );
                }
            }
        }
    }
}

fn parse_skill_md(raw: &str, fallback_name: &str) -> (String, String, String) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---\n").or_else(|| trimmed.strip_prefix("---\r\n")) {
        if let Some(end_idx) = rest.find("\n---") {
            let fm = &rest[..end_idx];
            let after = &rest[end_idx + 4..];
            let body = after
                .strip_prefix('\r')
                .unwrap_or(after)
                .strip_prefix('\n')
                .unwrap_or(after)
                .to_string();
            let mut name = fallback_name.to_string();
            let mut description = String::new();
            for line in fm.lines() {
                if let Some(v) = line.strip_prefix("name:") {
                    let clean = v.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() {
                        name = clean.to_string();
                    }
                } else if let Some(v) = line.strip_prefix("description:") {
                    let clean = v.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() {
                        description = clean.to_string();
                    }
                }
            }
            if description.is_empty() {
                description = first_meaningful_line(&body);
            }
            return (name, description, body);
        }
    }

    (
        fallback_name.to_string(),
        first_meaningful_line(trimmed),
        trimmed.to_string(),
    )
}

fn first_meaningful_line(text: &str) -> String {
    text.lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or("Custom agent skill")
        .chars()
        .take(90)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_and_resolves_dollar_skills() {
        let dir = std::env::temp_dir().join(format!("neoagent-skills-test-{}", uuid::Uuid::new_v4()));
        let skill_dir = dir.join("code-review");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: code-review\ndescription: Thorough PR review checklist\n---\nAlways check edge cases and tests.\n",
        )
        .unwrap();

        std::env::set_var("NEOAGENT_SKILLS_DIR", &dir);
        let list = discover_skills(None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "code-review");
        assert_eq!(list[0].description, "Thorough PR review checklist");

        let resolved = resolve_prompt_skills("Please run $code-review on src/main.rs", None);
        assert_eq!(resolved.invoked.len(), 1);
        assert!(resolved.augmented_prompt.contains("<invoked_skills>"));
        assert!(resolved.augmented_prompt.contains("Always check edge cases and tests."));
        assert!(resolved.augmented_prompt.contains("Please run $code-review on src/main.rs"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
