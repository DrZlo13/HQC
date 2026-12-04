//! Skills and agents the owner keeps on the hub (SPEC 0.245, iteration 8; agents since 0.315):
//! the rules the hub checks on upload and the worker checks again before an agent gets one,
//! since the worker does not trust the hub for what runs outside its `deny` (SPEC §2.1).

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

/// Checks a `SKILL.md` (any file of that name in a skill) and reads its frontmatter.
///
/// Refused: a `hooks` key, which would run commands outside the worker's `deny`; and, so that
/// no YAML form hides one, a frontmatter whose top-level lines are not plain `key:` (quotes,
/// `{`, `?`, `<<` merges), one not closed, and any line of the file at column 0 that is a
/// `hooks:` key, whatever a parser takes for the frontmatter.
pub fn check_skill_md(text: &str) -> Result<Frontmatter, String> {
    check_frontmatter(text, "SKILL.md", "a skill", Keys::Refused(&["hooks"]))
}

/// Which frontmatter keys [`check_frontmatter`] takes.
enum Keys<'a> {
    /// Any key but these, in any case.
    Refused(&'a [&'a str]),
    /// Only these, spelled as here.
    Allowed(&'a [&'a str]),
}

/// What an agent file says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMd {
    pub name: String,
    pub description: String,
}

/// The frontmatter keys an agent file may have (SPEC 0.315), as Claude Code spells them (it reads
/// a plugin agent's keys case by case, 2.1.312 and 2.1.325): the keys it applies to a plugin agent
/// that choose its tools, model and limits within the worker's `deny` and the session's mode.
/// Left out although it applies them: `memory` (a folder kept between sessions, with Read, Write
/// and Edit added to the agent's tools), `isolation` (a git worktree the agent works in),
/// `omitClaudeMd` (the machine's CLAUDE.md files withheld from it) and `experimental` (a map whose
/// `cacheTtl` it reads in any case and spelling, which this check does not see).
pub const AGENT_KEYS: &[&str] = &[
    "name",
    "description",
    "tools",
    "disallowedTools",
    "model",
    "color",
    "effort",
    "maxTurns",
    "skills",
    "background",
    "autoCompactWindow",
];

/// The words of every refused key's message, which the hub answers with `422 agent_key`.
pub const KEY_REFUSED: &str = "outside the worker's deny or the session's mode";

/// Checks an agent file (SPEC 0.315) and reads its `name` and `description`, both required.
///
/// The frontmatter is checked as a skill's is ([`check_skill_md`]), a `hooks:` line anywhere
/// included, and its keys must be among [`AGENT_KEYS`], spelled as there: any other key could
/// make the agent act outside the worker's `deny` or the session's mode, now or in a later
/// Claude Code.
pub fn check_agent_md(text: &str) -> Result<AgentMd, String> {
    let fm = check_frontmatter(
        text,
        "the agent file",
        "an agent",
        Keys::Allowed(AGENT_KEYS),
    )?;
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

/// The check both files share. `file` and `what` word the messages; `keys` say which
/// frontmatter keys are taken, and a `hooks:` line is refused anywhere.
fn check_frontmatter(
    text: &str,
    file: &str,
    what: &str,
    keys: Keys,
) -> Result<Frontmatter, String> {
    let refused_msg =
        |key: &str| format!("{what} with {key} is not taken: it would act {KEY_REFUSED}");
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // A `hooks:` line at column 0 is refused anywhere in the file, of a skill and of an agent
    // alike, whatever a parser takes for the frontmatter: hooks would run commands. The other
    // keys are checked in the frontmatter only (below), since an agent's prompt may show them as
    // text.
    for l in text.split(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']) {
        let k = l.trim_start_matches(['"', '\'']).to_ascii_lowercase();
        if let Some(rest) = k.strip_prefix("hooks") {
            if rest
                .trim_start_matches(['"', '\''])
                .trim_start()
                .starts_with(':')
            {
                return Err(refused_msg("hooks"));
            }
        }
    }
    let mut fm = Frontmatter::default();
    // The frontmatter as Claude Code finds it (2.1.328): one BOM stripped, then
    // `^---\s*\n([\s\S]*?)---` with JavaScript's `\s`, so it ends at the first `---` anywhere.
    let Some(after) = text.strip_prefix("---") else {
        return Ok(fm);
    };
    let ws = after.len() - after.trim_start_matches(js_space).len();
    let Some(nl) = after[..ws].rfind('\n') else {
        // No line break before the first non-space: the CLI sees no frontmatter, but a file
        // that looks like one is refused rather than guessed at.
        return Err(format!(
            "the first line of {file} is --- with something after it"
        ));
    };
    if after[..nl]
        .chars()
        .any(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
    {
        return Err(format!(
            "the first line of {file} is --- with something after it"
        ));
    }
    let body = &after[nl + 1..];
    let Some(end) = body.find("---") else {
        return Err(format!("the frontmatter of {file} is not closed with ---"));
    };
    let region = &body[..end];
    // Only `\n` (with an optional `\r` before it) breaks a line, and no other control or
    // space character than a tab, so that every YAML parser sees the lines checked here.
    let mut chars = region.chars().peekable();
    while let Some(c) = chars.next() {
        let ok = match c {
            '\n' | '\t' | ' ' => true,
            '\r' => chars.peek() == Some(&'\n'),
            c => {
                !c.is_control() && !js_space(c) && !matches!(c, '\u{85}' | '\u{200b}'..='\u{200f}')
            }
        };
        if !ok {
            return Err(format!(
                "the frontmatter of {file} has the character U+{:04X}, which is not taken there",
                c as u32
            ));
        }
    }
    let lines: Vec<&str> = region
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    // (key, value on its line, continuation lines)
    let mut entries: Vec<(String, String, Vec<String>)> = vec![];
    for (i, l) in lines.iter().enumerate() {
        if l.trim().is_empty() || l.starts_with('#') {
            continue;
        }
        // A tab at the start is an error to YAML, which a lax parser might read otherwise.
        if l.starts_with('\t') {
            return Err(format!(
                "frontmatter line {} starts with a tab: indent with spaces",
                i + 2
            ));
        }
        // A continuation is indented or a sequence item, `-` then a space, a tab or the end of
        // the line; `-memory: user` at the first column is a key to YAML, checked as one.
        let item = l
            .strip_prefix('-')
            .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']));
        if l.starts_with(' ') || item {
            match entries.last_mut() {
                Some(e) => e.2.push(l.trim().to_string()),
                None => return Err(format!("frontmatter line {}: no key before it", i + 2)),
            }
            continue;
        }
        let Some((key, value)) = l.split_once(':') else {
            return Err(format!(
                "frontmatter line {} is not a plain key: value",
                i + 2
            ));
        };
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || !(value.is_empty() || value.starts_with([' ', '\t']))
        {
            return Err(format!(
                "frontmatter line {} is not a plain key: value",
                i + 2
            ));
        }
        match keys {
            Keys::Refused(refused) => {
                if let Some(r) = refused.iter().find(|r| r.eq_ignore_ascii_case(key)) {
                    return Err(refused_msg(r));
                }
            }
            Keys::Allowed(allowed) => {
                if !allowed.contains(&key) {
                    return Err(format!(
                        "{what} with the frontmatter key {key} is not taken: it could act \
                         {KEY_REFUSED}; the keys taken are {}",
                        allowed.join(", ")
                    ));
                }
            }
        }
        entries.push((key.to_string(), value.trim().to_string(), vec![]));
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

/// JavaScript's `\s`: what the CLI's frontmatter pattern takes for a space.
fn js_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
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
    fn hooks_and_yaml_tricks_are_refused() {
        for bad in [
            "---\nname: x\nhooks:\n  PreToolUse: []\n---\n",
            "---\nname: x\n\"hooks\": {}\n---\n",
            "---\nname: x\n'hooks' : {}\n---\n",
            "---\n{name: x, hooks: {}}\n---\n",
            "---\nname: x\n<<: *a\n---\n",
            "---\n? hooks\n: {}\n---\n",
            "---\nname: x\nHOOKS:\n---\n",
            "---\nname: x\n--- \nhooks: {}\n",
            "---\nname: x\n",
            "---\nname:x\n---\n",
            // A lone CR is a line break to YAML (found in review: the hook ran on 2.1.328).
            "---\nname: cr\ndescription: d\rhooks: {Stop: []}\n---\nSay ok.\n",
            // `---` and U+FEFF: JavaScript's `\s` takes it, the CLI parses the frontmatter.
            "---\u{feff}\nname: x\n\"hooks\": {Stop: []}\n---\n",
            "---\u{a0}\nname: x\n\"hooks\": {}\n---\n",
            "---\nname: x\ndescription: d\u{2028}hooks: {}\n---\n",
            "---\nname: x\ndescription: d\u{85}hooks: {}\n---\n",
            "---\nname: x\ndescription: d\u{b}x\n---\n",
            "--- x\nname: x\n---\n",
            "---\nname: x\n...\n\"hooks\": {}\n---\n",
            "---\nname: x\n%YAML 1.2\n---\n",
            "---\nname: x\n!!str hooks: {}\n---\n",
            "---\nname: x\n\thooks: {Stop: []}\n---\n",
            "---\nname: x\ndescription: >\n\tlong\n---\n",
        ] {
            assert!(check_skill_md(bad).is_err(), "{bad:?}");
        }
        // Blank lines after the opener, CRLF, the frontmatter ending at the first `---` as the
        // CLI's does, and odd characters in the body are fine.
        let fm =
            check_skill_md("---\n\nname: x\r\ndescription: a---\nweird\u{2028}body\n").unwrap();
        assert_eq!(fm.description.as_deref(), Some("a"));
        // The word in a description or the body is fine.
        assert!(
            check_skill_md("---\ndescription: git hooks: set them up\n---\nUse hooks.\n").is_ok()
        );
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
    fn an_agent_with_a_key_not_taken_is_refused() {
        let refused = |text: &str, key: &str| {
            let e = check_agent_md(text).unwrap_err();
            assert!(e.contains(key) && e.contains(KEY_REFUSED), "{text:?}: {e}");
        };
        for key in [
            "hooks",
            "mcpServers",
            "permissionMode",
            "memory",
            "isolation",
            "omitClaudeMd",
            "experimental",
            "initialPrompt",
            "someKeyOfALaterVersion",
        ] {
            refused(
                &format!("---\nname: x\ndescription: d\n{key}:\n  a: b\n---\n"),
                key,
            );
            refused(
                &format!("---\nname: x\ndescription: d\n{key}: user\n---\n"),
                key,
            );
            let upper = key.to_uppercase();
            refused(
                &format!("---\nname: x\ndescription: d\n{upper}: {{}}\n---\n"),
                if key == "hooks" { key } else { &upper },
            );
            // A quoted key or one behind a lone CR, which YAML takes for a line break, is
            // refused too: as `hooks` by the scan of every line, the others as no plain key
            // (quoted) or for the lone CR (behind it).
            for text in [
                format!("---\nname: x\ndescription: d\n\"{key}\": {{}}\n---\n"),
                format!("---\nname: x\ndescription: d\r{key}: {{}}\n---\n"),
            ] {
                assert!(check_agent_md(&text).is_err(), "{text:?}");
            }
        }
        refused(
            "---\nname: x\ndescription: d\n---\nhooks:\n  Stop: []\n",
            "hooks",
        );
        // A key taken is taken only as spelled there.
        refused("---\nname: x\ndescription: d\nModel: opus\n---\n", "Model");
        // A line at the first column that starts with `-` and no space is a key to YAML.
        refused(
            "---\nname: x\ndescription: d\n-memory: user\n---\n",
            "-memory",
        );
        // The keys in a description or in the prompt are fine, and so is any key but `hooks` in a
        // skill.
        assert!(check_agent_md(
            "---\nname: x\ndescription: set permissionMode: plan\n---\nmcpServers are here.\n\
             permissionMode: plan\nmemory: user\nmcpServers:\n  a: {}\n"
        )
        .is_ok());
        assert!(check_skill_md("---\nname: x\nmcpServers: {}\nmemory: user\n---\n").is_ok());
    }
}
