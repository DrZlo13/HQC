//! `hqc-mcp`, the command a script calls to reach the hub's MCP servers of its session
//! (SPEC 0.321): `hqc-worker mcp call <server> <tool> [<json args>]` and `hqc-worker mcp tools
//! <server>`, also the worker's own binary under the name `hqc-mcp`, through the link in
//! `$HQC_HOME/bin` ([`NAME`]).
//!
//! It connects to the daemon's socket with [`ToDaemon::ScriptHello`] and no token; the daemon
//! knows the session by the process's ancestry ([`super::daemon`]) and decides whether the call
//! may run, which with the owner in the loop can take as long as the owner does. Standard
//! output is the server's result as one line of JSON (`tools`: the `tools/list` result). The
//! exit code is 0, 1 when the result says `isError`, and 2 when the call is refused or cannot
//! be made, with the reason on standard error.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use super::{FromDaemon, ToDaemon};

/// The name the worker's binary acts as `hqc-mcp` under.
pub const NAME: &str = "hqc-mcp";

/// Whether the program was started as `hqc-mcp`.
pub fn invoked_as(arg0: &OsStr) -> bool {
    Path::new(arg0).file_name() == Some(OsStr::new(NAME))
}

/// The socket of the daemon whose link `arg0` names: the link sits in `<home>/bin`, the socket
/// in `<home>`. A name without a folder is looked up in `PATH`, as the shell did.
pub fn socket_of_link(arg0: &OsStr) -> Option<PathBuf> {
    let path = Path::new(arg0);
    let bin = if path.components().count() > 1 {
        path.parent()?.to_path_buf()
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?).find(|d| d.join(arg0).exists())?
    };
    Some(super::socket_path(bin.parent()?))
}

#[derive(Parser)]
#[command(name = NAME, about = "Call the hub's MCP servers of this session")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Call a tool of the hub's MCP server `server`; prints its result as JSON.
    Call {
        server: String,
        tool: String,
        /// The tool's arguments, a JSON object; `{}` by default.
        args: Option<String>,
        /// The daemon's socket; by default `$HQC_HOME/mcp.sock`, beside the folder of the link
        /// `hqc-mcp` when started through it.
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// List the tools of the hub's MCP server `server`; prints the result as JSON.
    Tools {
        server: String,
        #[arg(long)]
        socket: Option<PathBuf>,
    },
}

/// Runs the command; the process's exit code. `link`: where the daemon is when the command
/// names no socket ([`socket_of_link`]); without either, `$HQC_HOME/mcp.sock`.
pub fn run(cmd: Cmd, link: Option<PathBuf>) -> i32 {
    let (server, method, params, socket) = match cmd {
        Cmd::Call {
            server,
            tool,
            args,
            socket: own,
        } => {
            let arguments = match args.as_deref().map(serde_json::from_str::<Value>) {
                None => json!({}),
                Some(Ok(v)) if v.is_object() => v,
                Some(Ok(_)) => return fail("the arguments are not a JSON object"),
                Some(Err(e)) => return fail(&format!("the arguments are not JSON: {e}")),
            };
            (
                server,
                "tools/call",
                json!({"name": tool, "arguments": arguments}),
                own,
            )
        }
        Cmd::Tools {
            server,
            socket: own,
        } => (server, "tools/list", json!({}), own),
    };
    let socket = socket.or(link).or_else(|| {
        crate::config::hqc_home()
            .ok()
            .map(|home| super::socket_path(&home))
    });
    let Some(socket) = socket else {
        return fail("no socket: the worker's home folder is not known");
    };
    match ask(&socket, &server, method, params) {
        Ok(result) => {
            let is_error = result["isError"] == true;
            println!("{result}");
            i32::from(is_error)
        }
        Err(why) => fail(&why),
    }
}

fn fail(why: &str) -> i32 {
    eprintln!("{NAME}: {why}");
    2
}

/// One request to the daemon over a script connection; `Err` is the refusal or the failure.
fn ask(socket: &Path, server: &str, method: &str, params: Value) -> Result<Value, String> {
    let stream = UnixStream::connect(socket).map_err(|e| {
        format!(
            "the worker daemon is not reachable at {}: {e}",
            socket.display()
        )
    })?;
    let mut out = stream.try_clone().map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(stream);
    let mut send = |m: &ToDaemon| -> Result<(), String> {
        let mut line = serde_json::to_vec(m).map_err(|e| e.to_string())?;
        line.push(b'\n');
        out.write_all(&line)
            .map_err(|e| format!("the daemon is gone: {e}"))
    };
    let mut next = || -> Result<FromDaemon, String> {
        let mut line = String::new();
        match lines.read_line(&mut line) {
            Ok(0) => Err("the daemon closed the connection".into()),
            Ok(_) => serde_json::from_str(&line).map_err(|e| format!("the daemon's answer: {e}")),
            Err(e) => Err(format!("the daemon is gone: {e}")),
        }
    };
    send(&ToDaemon::ScriptHello)?;
    match next()? {
        FromDaemon::Ready => {}
        FromDaemon::Refused { error } => return Err(format!("{}: {}", error.code, error.message)),
        other => return Err(format!("unexpected answer to hello: {other:?}")),
    }
    send(&ToDaemon::Upstream {
        id: 1,
        server: server.into(),
        method: method.into(),
        params,
    })?;
    loop {
        match next()? {
            FromDaemon::Result {
                id: 1,
                result,
                error,
            } => {
                return match (result, error) {
                    (_, Some(e)) => Err(format!("{}: {}", e.code, e.message)),
                    (Some(r), None) => Ok(r),
                    (None, None) => Err("the daemon's answer is empty".into()),
                };
            }
            FromDaemon::Refused { error } => {
                return Err(format!("{}: {}", error.code, error.message))
            }
            _ => {}
        }
    }
}
