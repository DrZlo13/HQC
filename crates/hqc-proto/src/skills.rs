//! Skills and agents the owner keeps on the hub (SPEC 0.245, iteration 8; agents since 0.315):
//! names, paths and limits, which the hub checks on upload and the worker again before it writes
//! the files, and the frontmatter the hub reads on upload.

use serde::{Deserialize, Serialize};

/// A skill unpacked: at most this many bytes.
pub const MAX_SKILL_BYTES: u64 = 4 * 1024 * 1024;
/// A skill: at most this many files.
pub const MAX_SKILL_FILES: usize = 500;
/// A path inside a skill: at most this many bytes.
pub const MAX_SKILL_PATH: usize = 200;
/// A skill's name: at most this many bytes.
pub const MAX_SKILL_NAME: usize = 64;
/// The file every skill has at its top.
pub const SKILL_MD: &str = "SKILL.md";
/// An agent's file, the only entry of its archive.
pub const AGENT_MD: &str = "AGENT.md";
/// An agent file: at most this many bytes (Claude Code skips a plugin agent file over 1 MiB).
pub const MAX_AGENT_BYTES: u64 = 1_048_576;

/// What the hub keeps under a name (SPEC 0.315): a skill, or an agent definition, which is one
/// Markdown file with a frontmatter.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum SkillKind {
    #[default]
    Skill,
    Agent,
}

impl SkillKind {
    /// The value of the `kind` column and of the upload's `kind` part.
    pub fn as_str(self) -> &'static str {
        match self {
            SkillKind::Skill => "skill",
            SkillKind::Agent => "agent",
        }
    }
}

/// An entry of `session.start.skills` or `session.start.agents` (SPEC §5.3): its name and the
/// sha256 of its archive, which the worker fetches once per hash (`GET /worker/skills/{sha256}`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SkillRef {
    pub name: String,
    pub sha256: String,
}

/// A skill's name is `[a-z0-9][a-z0-9_-]{0,63}`: the folder the CLI names it by (`hqc:<name>`),
/// so no `:`, `.` nor `/`.
pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_SKILL_NAME
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// A sha256 as hex, lower case.
pub fn valid_sha256(h: &str) -> bool {
    h.len() == 64
        && h.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A path inside a skill: relative, `/`-separated, each part a plain name (not empty, `.` nor
/// `..`), no `\`, no control character, at most [`MAX_SKILL_PATH`] bytes.
pub fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > MAX_SKILL_PATH {
        return Err(format!("{path:?}: a path is 1 to {MAX_SKILL_PATH} bytes"));
    }
    if path.contains('\\') || path.chars().any(char::is_control) {
        return Err(format!(
            "{path:?}: no '\\' nor control characters in a path"
        ));
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("{path:?}: a path stays inside the skill"));
        }
    }
    Ok(())
}

/// What a `SKILL.md` says of itself, for the list in Settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    /// `allowed-tools`: what the agent runs without a card while the skill is active (the
    /// worker's `deny` still applies).
    pub allowed_tools: Vec<String>,
}

/// The frontmatter keys the hub refuses in a skill, in any case: hooks run commands, which an
/// owner who uploads a skill does not expect of it.
pub const SKILL_REFUSED_KEYS: &[&str] = &["hooks"];

/// The frontmatter keys the hub refuses in an agent file, in any case (SPEC 0.315): hooks,
/// MCP servers and a permission mode of its own would act outside the session's settings.
pub const AGENT_REFUSED_KEYS: &[&str] = &["hooks", "mcpServers", "permissionMode"];

/// The words of every refused key's message, which the hub answers with `422 agent_key`.
pub const KEY_REFUSED: &str = "outside the worker's deny or the session's mode";

/// Reads a `SKILL.md` (any file of that name in a skill) at upload; refused: a frontmatter
/// that is not closed, and a key of [`SKILL_REFUSED_KEYS`]. A sanity check of the hub against
/// an accident, not a boundary (SPEC §2.1): the worker does not check it again.
pub fn check_skill_md(text: &str) -> Result<Frontmatter, String> {
    check_frontmatter(text, "SKILL.md", "a skill", SKILL_REFUSED_KEYS)
}

/// What an agent file says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMd {
    pub name: String,
    pub description: String,
}

/// Reads an agent file (SPEC 0.315) at upload: its `name` and `description`, both required;
/// refused as [`check_skill_md`] refuses, with the keys of [`AGENT_REFUSED_KEYS`].
pub fn check_agent_md(text: &str) -> Result<AgentMd, String> {
    let fm = check_frontmatter(text, "the agent file", "an agent", AGENT_REFUSED_KEYS)?;
    let name = fm
        .name
        .ok_or("the agent file has no name: give its frontmatter a name")?;
    if !valid_skill_name(&name) {
        return Err(format!(
            "{name:?}: an agent's name is 1 to {MAX_SKILL_NAME} of a-z, 0-9, '-' and '_', \
             starting with a letter or a digit"
        ));
    }
    let description = fm
        .description
        .ok_or("the agent file has no description: give its frontmatter a description")?;
    Ok(AgentMd { name, description })
}

/// The reading both files share: a frontmatter between a first line `---` and the next line
/// `---`, of `key: value` lines, a value going on in indented lines and `- item` lines.
fn check_frontmatter(
    text: &str,
    file: &str,
    what: &str,
    refused: &[&str],
) -> Result<Frontmatter, String> {
    let mut fm = Frontmatter::default();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split('\n').map(|l| l.trim_end_matches('\r'));
    if lines.next().map(str::trim_end) != Some("---") {
        return Ok(fm);
    }
    // (key, value on its line, continuation lines)
    let mut entries: Vec<(String, String, Vec<String>)> = vec![];
    let mut closed = false;
    for l in lines {
        if l.trim_end() == "---" {
            closed = true;
            break;
        }
        if l.trim().is_empty() || l.starts_with('#') {
            continue;
        }
        let item = l
            .strip_prefix('-')
            .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']));
        if l.starts_with([' ', '\t']) || item {
            if let Some(e) = entries.last_mut() {
                e.2.push(l.trim().to_string());
            }
            continue;
        }
        let Some((key, value)) = l.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(['"', '\'']);
        if let Some(r) = refused.iter().find(|r| r.eq_ignore_ascii_case(key)) {
            return Err(format!(
                "{what} with {r} is not taken: it would act {KEY_REFUSED}"
            ));
        }
        entries.push((key.to_string(), value.trim().to_string(), vec![]));
    }
    if !closed {
        return Err(format!("the frontmatter of {file} is not closed with ---"));
    }
    let unquote = |v: &str| -> String {
        let v = v.trim();
        for q in ['"', '\''] {
            if v.len() >= 2 && v.starts_with(q) && v.ends_with(q) {
                return v[1..v.len() - 1].to_string();
            }
        }
        v.to_string()
    };
    for (key, value, more) in entries {
        match key.as_str() {
            "name" => fm.name = Some(unquote(&value)).filter(|v| !v.is_empty()),
            "description" => {
                let v = if value.is_empty() || value.starts_with(['>', '|']) {
                    more.join(" ")
                } else {
                    std::iter::once(unquote(&value))
                        .chain(more)
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                fm.description = Some(v.trim().to_string()).filter(|v| !v.is_empty());
            }
            "allowed-tools" | "allowed_tools" => {
                let mut items: Vec<String> = vec![];
                let flat = value.trim_start_matches('[').trim_end_matches(']');
                items.extend(split_tools(flat));
                for m in more {
                    items.extend(split_tools(m.trim_start_matches('-')));
                }
                fm.allowed_tools = items;
            }
            _ => {}
        }
    }
    Ok(fm)
}

/// `Read, Bash(git add:*)` → its entries, commas inside parentheses kept.
fn split_tools(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth <= 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|t| t.trim().trim_matches(['"', '\'']).trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_hashes() {
        for ok in ["probe-bench", "a", "x_1", "0day"] {
            assert!(valid_skill_name(ok), "{ok}");
        }
        for bad in ["", "-a", "_a", "A", "a.b", "a:b", "a/b", &"a".repeat(65)] {
            assert!(!valid_skill_name(bad), "{bad}");
        }
        assert!(valid_sha256(&"ab".repeat(32)));
        assert!(!valid_sha256(&"AB".repeat(32)));
        assert!(!valid_sha256("ab"));
    }

    #[test]
    fn paths_stay_inside() {
        for ok in [
            "SKILL.md",
            "scripts/run.sh",
            "references/a b.md",
            ".env.example",
        ] {
            assert!(check_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "a/./b",
            "a\\b",
            "a\nb",
        ] {
            assert!(check_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_frontmatter_is_read() {
        let fm = check_skill_md(
            "\u{feff}---\r\nname: probe-bench\r\ndescription: >\r\n  Runs the bench.\r\n  Twice.\r\n\
             allowed-tools: Read, Bash(git add:*, x), \"Grep\"\r\nmodel: haiku\r\n---\r\n# Body\r\n",
        )
        .unwrap();
        assert_eq!(fm.name.as_deref(), Some("probe-bench"));
        assert_eq!(fm.description.as_deref(), Some("Runs the bench. Twice."));
        assert_eq!(fm.allowed_tools, ["Read", "Bash(git add:*, x)", "Grep"]);
        let fm =
            check_skill_md("---\nname: 'x'\nallowed-tools:\n  - Read\n- Write\n---\n").unwrap();
        assert_eq!(fm.name.as_deref(), Some("x"));
        assert_eq!(fm.allowed_tools, ["Read", "Write"]);
        assert_eq!(
            check_skill_md("no frontmatter").unwrap(),
            Frontmatter::default()
        );
    }

    #[test]
    fn hooks_are_refused() {
        for bad in [
            "---\nname: x\nhooks:\n  PreToolUse: []\n---\n",
            "---\nname: x\n\"hooks\": {}\n---\n",
            "---\nname: x\nHOOKS:\n---\n",
            "---\nname: x\n",
        ] {
            assert!(check_skill_md(bad).is_err(), "{bad:?}");
        }
        // The word in a description or the body is fine, and so is any other key.
        assert!(
            check_skill_md("---\ndescription: git hooks: set them up\n---\nUse hooks.\n").is_ok()
        );
        assert!(check_skill_md("---\nname: x\nmcpServers: {}\nmemory: user\n---\n").is_ok());
    }

    #[test]
    fn an_agent_file_is_read() {
        let a = check_agent_md(
            "---\nname: architect\ndescription: >\n  Designs it.\n  Twice.\ntools: Read, Grep\n\
             model: opus\n---\nYou are an architect.\n",
        )
        .unwrap();
        assert_eq!(a.name, "architect");
        assert_eq!(a.description, "Designs it. Twice.");
        // Every key taken, as the owner's agents write them.
        assert!(check_agent_md(
            "---\nname: x\ndescription: d\ntools: Read\ndisallowedTools: [Bash]\nmodel: opus\n\
             color: blue\neffort: high\nmaxTurns: 40\nskills:\n  - probe-bench\n\
             background: true\nautoCompactWindow: 200000\n---\n"
        )
        .is_ok());
        for (bad, why) in [
            ("no frontmatter", "no name"),
            ("---\ndescription: d\n---\n", "no name"),
            ("---\nname: x\n---\n", "no description"),
            ("---\nname: Bad Name\ndescription: d\n---\n", "bad name"),
            ("---\nname: x\ndescription: d\n", "unclosed"),
        ] {
            assert!(check_agent_md(bad).is_err(), "{why}");
        }
        assert!(check_agent_md("---\nname: x\n")
            .unwrap_err()
            .contains("the agent file"));
    }

    #[test]
    fn an_agent_with_a_refused_key_is_refused() {
        for key in ["hooks", "mcpServers", "PermissionMode"] {
            let e = check_agent_md(&format!(
                "---\nname: x\ndescription: d\n{key}:\n  a: b\n---\n"
            ))
            .unwrap_err();
            assert!(e.contains(KEY_REFUSED), "{key}: {e}");
        }
        // The keys in a description or in the prompt are fine, and so are other keys.
        assert!(check_agent_md(
            "---\nname: x\ndescription: set permissionMode: plan\nmemory: user\n---\n\
             mcpServers are here.\npermissionMode: plan\nhooks:\n  a: {}\n"
        )
        .is_ok());
    }
}
