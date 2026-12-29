//! `hello.capabilities` (SPEC §3 Worker, §5.4): `{claude_code?: {version, moves?, providers},
//! acp_agents: [], vault?}`; `moves`: the worker moves a session's transcript into its new folder
//! (SPEC §8.1); `providers` (since 0.370): it runs any model provider the hub describes, with no
//! allowlist in `worker.toml`; `vault: true` (added by `Worker::hello`, with `session_secrets` and `vault` on): an
//! `hqc_secret` may take its value from Vaultwarden through the worker's `rbw`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::adapter::claude_code::TELEMETRY_OFF_ENV;

/// Runs `claude --version` (no model call) on `claude_bin` or `claude` from `PATH`.
/// Without a working binary `claude_code` is left out.
pub async fn detect(claude_bin: Option<&Path>) -> Value {
    let bin = claude_bin
        .map(Path::to_path_buf)
        .or_else(|| find_in_path("claude"));
    let version = match bin {
        Some(bin) => claude_version(&bin).await,
        None => None,
    };
    build(version.as_deref())
}

pub fn build(claude_version: Option<&str>) -> Value {
    let mut caps = json!({ "acp_agents": [] });
    if let Some(v) = claude_version {
        // `login`: the worker signs its Claude Code in from hqc (SPEC 0.185). `providers`: it
        // runs any model provider (SPEC 0.370); the hub gives a provider session only to such a
        // worker, as an older one would run the session on the subscription instead.
        caps["claude_code"] = json!({ "version": v, "login": true, "providers": true });
    }
    caps
}

/// `acp_agents` (SPEC §3 Worker, §5.4, §8.2): each agent of `worker.toml` that answered
/// `initialize`, with what it said; one that did not is
/// left out and logged, and its `warning` is logged once here.
pub async fn acp_agents(agents: &[std::sync::Arc<crate::config::AcpAgent>], cwd: &Path) -> Value {
    let mut list = Vec::new();
    for a in agents {
        if let Some(w) = &a.warning {
            tracing::warn!(agent = %a.name, "acp_agents.{}: {w}", a.name);
        }
        match crate::adapter::acp::probe(a, cwd.to_path_buf(), Duration::from_secs(20)).await {
            Ok(p) => {
                tracing::info!(agent = %a.name, version = ?p.version, "ACP agent available");
                list.push(json!({
                    "name": a.name,
                    "version": p.version,
                    "load_session": p.load_session,
                    "resume": p.resume,
                    "image": p.image,
                }));
            }
            Err(e) => {
                tracing::warn!(agent = %a.name, command = %a.command.display(), "ACP agent not available: {e:#}")
            }
        }
    }
    Value::Array(list)
}

/// `codex` (SPEC §3 Worker, §5.4, §8.6): the version, whether it is signed in and its models;
/// absent when `[codex]` is not set or Codex does not answer (the log says why).
pub async fn codex(codex: Option<&crate::config::CodexConfig>, cwd: &Path) -> Option<Value> {
    let c = codex?;
    match crate::adapter::codex::probe(c, cwd.to_path_buf(), Duration::from_secs(30)).await {
        Ok(p) => {
            if !p.signed_in {
                tracing::warn!(
                    "Codex {} is not signed in on this machine: run `codex login --device-auth`",
                    p.version
                );
            }
            tracing::info!(version = %p.version, models = p.models.len(), "Codex available");
            Some(json!({
                "version": p.version,
                "signed_in": p.signed_in,
                "models": p.models,
            }))
        }
        Err(e) => {
            tracing::warn!(command = %c.command.display(), "Codex not available: {e:#}");
            None
        }
    }
}

/// `claude_code.moves: true` when Claude Code's config folder (`config`) exists: the worker
/// finds a moved session's transcript under `<config>/projects` (SPEC §8.1). Without it the hub
/// does not move the worker's sessions, which would start a new conversation instead.
pub fn with_moves(caps: &mut Value, config: &Path) {
    claude_code_flag(caps, config, "moves");
}

/// `claude_code.transfers: true` when Claude Code's config folder (`config`) exists: the worker
/// hands a session's conversation file to the hub and takes one from it, for a move to another
/// worker. Without it the hub does not offer the worker as a side of such a move.
pub fn with_transfers(caps: &mut Value, config: &Path) {
    claude_code_flag(caps, config, "transfers");
}

/// `claude_code.<key>: true` when Claude Code is there and its config folder exists.
fn claude_code_flag(caps: &mut Value, config: &Path, key: &str) {
    if caps.get("claude_code").is_some() && config.is_dir() {
        caps["claude_code"][key] = json!(true);
    }
}

/// `claude_code.sessions_registry: true` when Claude Code's registry of live sessions
/// (`<config>/sessions`) exists: the worker reports holders and the hub lets a takeover
/// through without waiting 30 s once nobody holds the session (SPEC §9.3).
pub fn with_sessions_registry(caps: &mut Value, sessions: &Path) {
    if caps.get("claude_code").is_some() && sessions.is_dir() {
        caps["claude_code"]["sessions_registry"] = json!(true);
    }
}

async fn claude_version(bin: &Path) -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new(bin)
            .arg("--version")
            .env(TELEMETRY_OFF_ENV, "1")
            .kill_on_drop(true)
            .output(),
    )
    .await;
    match out {
        Ok(Ok(o)) if o.status.success() => {
            let v = parse_version(&String::from_utf8_lossy(&o.stdout));
            if v.is_none() {
                tracing::warn!(bin = %bin.display(), "unrecognised `claude --version` output");
            }
            v
        }
        Ok(Ok(o)) => {
            tracing::warn!(bin = %bin.display(), status = %o.status, "`claude --version` failed");
            None
        }
        Ok(Err(e)) => {
            tracing::info!(bin = %bin.display(), "Claude Code not available: {e}");
            None
        }
        Err(_) => {
            tracing::warn!(bin = %bin.display(), "`claude --version` timed out");
            None
        }
    }
}

/// The `--permission-mode` value that means "ask for everything not allowed by a rule":
/// `default` up to CLI 2.1.307, listed as `manual` by the `--help` of 2.1.308 (where
/// `default` is not among the choices). Read from `claude --help` (no model call); `default`
/// if the help cannot be read.
pub async fn claude_permission_mode(claude_bin: Option<&Path>) -> String {
    let bin = claude_bin
        .map(Path::to_path_buf)
        .or_else(|| find_in_path("claude"));
    let help = match bin {
        Some(bin) => tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(&bin)
                .arg("--help")
                .env(TELEMETRY_OFF_ENV, "1")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned()),
        None => None,
    };
    help.as_deref()
        .map(permission_mode_from_help)
        .unwrap_or("default")
        .to_string()
}

/// `manual` if the choices of `--permission-mode` in `claude --help` name it and not
/// `default`, else `default`.
pub fn permission_mode_from_help(help: &str) -> &'static str {
    let Some(start) = help.find("--permission-mode") else {
        return "default";
    };
    let rest = &help[start..];
    // The option's text runs up to the next option line.
    let end = rest[2..].find("\n  --").map_or(rest.len(), |i| i + 2);
    let text = &rest[..end];
    if text.contains("\"manual\"") && !text.contains("\"default\"") {
        "manual"
    } else {
        "default"
    }
}

/// `2.1.307 (Claude Code)` -> `2.1.307`: the first token made of digits and dots.
pub fn parse_version(s: &str) -> Option<String> {
    s.split_whitespace()
        .find(|t| t.contains('.') && t.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .map(String::from)
}

#[cfg(not(windows))]
fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// On Windows with the extensions of `PATHEXT`: `claude` is `claude.exe` or `claude.cmd`.
#[cfg(windows)]
fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var("PATH").ok()?;
    crate::mcp::local::find_program(name, Some(&path)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(
            parse_version("2.1.307 (Claude Code)\n").as_deref(),
            Some("2.1.307")
        );
        assert_eq!(parse_version("nope"), None);
        assert_eq!(build(None), json!({"acp_agents": []}));
        assert_eq!(build(Some("1.2"))["claude_code"]["version"], "1.2");
        assert_eq!(build(Some("1.2"))["claude_code"]["providers"], true);
        assert!(build(Some("1.2"))["claude_code"].get("moves").is_none());
        let dir = tempfile::tempdir().unwrap();
        let mut none = build(None);
        with_moves(&mut none, dir.path());
        assert!(none.get("claude_code").is_none());
        let mut caps = build(Some("2.1.308"));
        with_moves(&mut caps, &dir.path().join("claude"));
        assert!(caps["claude_code"].get("moves").is_none());
        with_moves(&mut caps, dir.path());
        assert_eq!(caps["claude_code"]["moves"], true);
        assert!(caps["claude_code"].get("transfers").is_none());
        let mut none = build(None);
        with_transfers(&mut none, dir.path());
        assert!(none.get("claude_code").is_none());
        let mut caps = build(Some("2.1.308"));
        with_transfers(&mut caps, &dir.path().join("claude"));
        assert!(caps["claude_code"].get("transfers").is_none());
        with_transfers(&mut caps, dir.path());
        assert_eq!(caps["claude_code"]["transfers"], true);
        let mut none = build(None);
        with_sessions_registry(&mut none, dir.path());
        assert!(none.get("claude_code").is_none());
        let mut caps = build(Some("2.1.308"));
        with_sessions_registry(&mut caps, &dir.path().join("sessions"));
        assert!(caps["claude_code"].get("sessions_registry").is_none());
        with_sessions_registry(&mut caps, dir.path());
        assert_eq!(caps["claude_code"]["sessions_registry"], true);
    }

    #[test]
    fn permission_mode_by_help() {
        // `claude --help` of 2.1.308.
        let new = r#"
  --permission-mode <mode>              Permission mode to use for the session
                                        (choices: "acceptEdits", "auto",
                                        "bypassPermissions", "manual",
                                        "dontAsk", "plan")
  --permission-prompts <target>         Who answers permission prompts with
                                        --print: "host" (the SDK host or
"#;
        assert_eq!(permission_mode_from_help(new), "manual");
        let old = r#"
  --permission-mode <mode>              Permission mode to use for the session
                                        (choices: "acceptEdits",
                                        "bypassPermissions", "default", "plan")
  --plugin-dir <paths...>               Load plugins
"#;
        assert_eq!(permission_mode_from_help(old), "default");
        assert_eq!(permission_mode_from_help("nothing"), "default");
    }

    #[tokio::test]
    async fn missing_binary_is_left_out() {
        let caps = detect(Some(Path::new("/nonexistent/claude"))).await;
        assert!(caps.get("claude_code").is_none());
    }
}
