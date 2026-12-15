//! `overlord lavish <html-file>` and `overlord lavish end <html-file>`: publish an HTML artifact to Overlord, and end it.
//! A plain command (`client::main` runs it before the verb registry looks at argv), not a verb of the tree: it is no MCP
//! tool, and the guard, which refuses in the shell the verbs a session has as tools, does not know it. It speaks to
//! overlordd's `/api/artifacts` as the client's own token proves it, and opens no state of its own.

use std::io::Write;
use std::time::Duration;

use overlord_core::exec::{Call, Exec, RealExec};
use overlord_core::{Env, Error};
use serde_json::{Value, json};

use crate::client::api_request;
use crate::lavish::tools::Tools;
use crate::lavish::wrapper::{COMMANDS, HELP_PREAMBLE, Refusal, with_block};

/// What publishing prints after the id and the link, in place of lavish's polling instructions. `{id}` is the artifact's.
pub const FEEDBACK_NOTE: &str = "The user's feedback arrives as messages in your chat, each part headed `[cite · artifact {id} · …]`. Do not run `lavish-axi poll` or `reply`: answer in your chat, and edit the file to change the artifact; the viewer reloads by itself.";

/// What publishing prints when an Overlord page of the workspace was open and now shows the artifact.
pub const SHOWN_NOTE: &str = "It is open in the user's Overlord window now. Do not open its link or paste it in your reply: name the artifact by its title.";

/// What publishing prints under the link when no Overlord page of the workspace is open.
pub const UNSHOWN_NOTE: &str = "No Overlord window of this workspace is open: give the user this link, and do not open it yourself.";

const USAGE: &str = "usage: overlord lavish <html-file> [--no-open] [--no-gate] [--reopen]\n       overlord lavish end <html-file>\n       overlord lavish design | playbook [id] | export <html-file> [--out <path>] | libraries [--search <text>]\n       overlord lavish --help";

/// A publish may start lavish up: a generous bound.
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    Publish {
        file: String,
    },
    End {
        file: String,
    },
    /// `design`, `playbook [id]`: Overlord's design block, then lavish's guidance.
    Guidance {
        args: Vec<String>,
    },
    /// `export …`, `libraries …`: lavish's own output, unchanged.
    Pass {
        args: Vec<String>,
    },
    /// `--help`, `<command> --help`.
    Help {
        command: Option<String>,
    },
    /// What Overlord replaces.
    Refused(Refusal),
}

/// The words after `lavish`. `--no-open`, `--no-gate` and `--reopen` are lavish's own flags: accepted, and nothing here
/// opens a browser, gates or refuses a reopen.
pub fn parse(args: &[String]) -> Result<Invocation, String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        let command = args
            .iter()
            .find(|a| COMMANDS.contains(&a.as_str()))
            .cloned();
        return Ok(Invocation::Help { command });
    }
    match args.first().map(String::as_str) {
        Some("end") => {
            return match args {
                [_, file] if !file.starts_with('-') => Ok(Invocation::End { file: file.clone() }),
                _ => Err("end takes one HTML file".to_owned()),
            };
        }
        Some("design" | "playbook") => {
            return Ok(Invocation::Guidance {
                args: args.to_vec(),
            });
        }
        Some("export" | "libraries") => {
            return Ok(Invocation::Pass {
                args: args.to_vec(),
            });
        }
        Some("poll" | "reply") => return Ok(Invocation::Refused(Refusal::Feedback)),
        Some("share") => return Ok(Invocation::Refused(Refusal::Share)),
        Some("stop" | "setup" | "server") => return Ok(Invocation::Refused(Refusal::Server)),
        _ => {}
    }
    let rest = if args.first().map(String::as_str) == Some("open") {
        args.get(1..).unwrap_or_default()
    } else {
        args
    };
    let mut file: Option<&String> = None;
    for arg in rest {
        match arg.as_str() {
            "--no-open" | "--no-gate" | "--reopen" => {}
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            _ => {
                if file.replace(arg).is_some() {
                    return Err("one HTML file at a time".to_owned());
                }
            }
        }
    }
    file.map(|file| Invocation::Publish { file: file.clone() })
        .ok_or_else(|| "no HTML file".to_owned())
}

fn absolute(file: &str) -> Result<String, Error> {
    std::fs::canonicalize(file)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|e| Error::refused(format!("{file}: {e}")))
}

/// The path an artifact was published under, for `end`: the file's own canonical path, or, when the file was deleted,
/// its folder's with its name (the way publishing resolved links in the folder).
fn absolute_of_ended(file: &str) -> Result<String, Error> {
    if let Ok(found) = absolute(file) {
        return Ok(found);
    }
    let path = std::path::Path::new(file);
    let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else {
        return absolute(file);
    };
    let parent = if parent.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        parent
    };
    let folder = std::fs::canonicalize(parent)
        .map_err(|e| Error::refused(format!("{}: {e}", parent.display())))?;
    Ok(folder.join(name).to_string_lossy().into_owned())
}

/// A string field of a reply, empty when it is absent.
fn field<'a>(body: &'a Value, name: &str) -> &'a str {
    body.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn checked(status: u16, body: &Value) -> Result<(), Error> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let said = field(body, "error");
    Err(Error::refused(if said.is_empty() {
        format!("overlordd answered {status}")
    } else {
        said.to_owned()
    }))
}

fn publish(env: &Env, file: &str) -> Result<String, Error> {
    let file = absolute(file)?;
    let (status, body) = api_request(
        env,
        "POST",
        "/api/artifacts",
        Some(&json!({ "file": file })),
        TIMEOUT,
    )?;
    checked(status, &body)?;
    Ok(published_text(&body))
}

/// What publishing prints from overlordd's answer: the id and title, then, when an Overlord page showed the artifact,
/// that it is on screen and its link is not to be opened, else the link to give the user; then the feedback note.
fn published_text(body: &Value) -> String {
    let (id, title, url) = (field(body, "id"), field(body, "title"), field(body, "url"));
    let where_ = if body.get("shown").and_then(Value::as_bool) == Some(true) {
        SHOWN_NOTE.to_owned()
    } else {
        format!("link: {url}\n{UNSHOWN_NOTE}")
    };
    format!(
        "artifact {id}: {title}\n{where_}\n\n{}\n",
        FEEDBACK_NOTE.replace("{id}", id)
    )
}

fn end(env: &Env, file: &str) -> Result<String, Error> {
    let file = absolute_of_ended(file)?;
    let (status, body) = api_request(env, "GET", "/api/artifacts", None, TIMEOUT)?;
    checked(status, &body)?;
    let found = body
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| field(a, "file") == file && field(a, "state") == "open")
        .ok_or_else(|| Error::refused(format!("no open artifact for {file}")))?;
    let id = field(found, "id");
    let (status, ended) = api_request(
        env,
        "POST",
        &format!("/api/artifacts/{id}/end"),
        None,
        TIMEOUT,
    )?;
    checked(status, &ended)?;
    Ok(format!("ended {id}: {}\n", field(&ended, "title")))
}

/// What a command printed and the code it exits with.
struct Done {
    out: String,
    err: String,
    code: i32,
}

impl Done {
    fn text(out: String) -> Done {
        Done {
            out,
            err: String::new(),
            code: 0,
        }
    }
}

/// lavish's own command (`node cli.mjs <args>`), its stdout, stderr and code as they came. `keep_state` says whether
/// lavish's state dir is Overlord's (`<state>/lavish`, where `libraries` keeps its folder) or a throwaway one: nothing
/// else of these commands is state, and the client never opens the server's. The call adds `Tools::env()` and nothing
/// else; `run`'s `RealExec` has an empty base, so that is the child's whole environment.
fn lavish(
    env: &Env,
    exec: &dyn Exec,
    args: &[String],
    keep_state: bool,
) -> Result<overlord_core::exec::Ran, Error> {
    let scratch = if keep_state {
        None
    } else {
        Some(
            tempfile::tempdir()
                .map_err(|e| Error::internal(format!("a scratch state dir: {e}")))?,
        )
    };
    let tools = match &scratch {
        Some(dir) => Tools::of_in(env, exec, dir.path().to_path_buf())?,
        None => Tools::of(env, exec)?,
    };
    let mut call = Call::new(tools.argv(args)).timeout(Duration::from_secs(120));
    for (name, value) in tools.env() {
        call = call.env_add(&name, value);
    }
    Ok(exec.run(&call))
}

fn guidance(env: &Env, exec: &dyn Exec, args: &[String]) -> Result<Done, Error> {
    let ran = lavish(env, exec, args, false)?;
    if ran.code != 0 {
        return Ok(Done {
            out: ran.out,
            err: ran.err,
            code: ran.code,
        });
    }
    Ok(Done {
        out: with_block(&ran.out),
        err: ran.err,
        code: 0,
    })
}

fn pass(env: &Env, exec: &dyn Exec, args: &[String]) -> Result<Done, Error> {
    let keep = args.first().map(String::as_str) == Some("libraries");
    let ran = lavish(env, exec, args, keep)?;
    Ok(Done {
        out: ran.out,
        err: ran.err,
        code: ran.code,
    })
}

fn help(env: &Env, exec: &dyn Exec, command: Option<&str>) -> Result<Done, Error> {
    let args: Vec<String> = command
        .into_iter()
        .map(str::to_owned)
        .chain(["--help".to_owned()])
        .collect();
    let ran = lavish(env, exec, &args, false)?;
    Ok(Done {
        out: format!("{HELP_PREAMBLE}{}", ran.out),
        err: ran.err,
        code: ran.code,
    })
}

/// `overlord lavish <args>`: its exit code (0 done, 1 refused or failed, 2 usage or a word Overlord replaces).
pub fn run(env: &Env, args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    // An empty base: lavish's processes get `Tools::env()` alone, never the client's token or anything else it holds.
    run_with(env, &RealExec::new(Env::empty()), args, out, err)
}

/// [`run`] over `exec` (a test's fake node).
pub fn run_with(
    env: &Env,
    exec: &dyn Exec,
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let invocation = match parse(args) {
        Ok(invocation) => invocation,
        Err(why) => {
            let _ = writeln!(err, "overlord lavish: {why}\n{USAGE}");
            return 2;
        }
    };
    let ran = match invocation {
        Invocation::Publish { file } => publish(env, &file).map(Done::text),
        Invocation::End { file } => end(env, &file).map(Done::text),
        Invocation::Guidance { args } => guidance(env, exec, &args),
        Invocation::Pass { args } => pass(env, exec, &args),
        Invocation::Help { command } => help(env, exec, command.as_deref()),
        Invocation::Refused(refusal) => {
            let _ = writeln!(err, "overlord lavish: {}", refusal.text());
            return 2;
        }
    };
    match ran {
        Ok(done) => {
            let _ = out.write_all(done.out.as_bytes());
            let _ = out.flush();
            let _ = err.write_all(done.err.as_bytes());
            let _ = err.flush();
            done.code
        }
        Err(e) => {
            let _ = writeln!(err, "overlord lavish: {}", e.message());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::lavish::wrapper::Refusal;

    use super::{Invocation, parse, published_text};

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    fn answer(shown: bool) -> serde_json::Value {
        serde_json::json!({
            "id": "art-k3j9x2qd",
            "title": "Billing options",
            "url": "http://localhost:7380/sessions/Ann?artifact=art-k3j9x2qd",
            "shown": shown,
        })
    }

    #[test]
    fn a_publish_an_open_page_shows_prints_no_link_to_open() {
        let text = published_text(&answer(true));
        assert!(
            text.starts_with("artifact art-k3j9x2qd: Billing options\n"),
            "{text}"
        );
        assert!(!text.contains("http://"), "{text}");
        assert!(
            text.contains("open in the user's Overlord window"),
            "{text}"
        );
    }

    #[test]
    fn a_publish_no_page_showed_prints_the_link_for_the_user() {
        let text = published_text(&answer(false));
        assert!(
            text.contains("link: http://localhost:7380/sessions/Ann?artifact=art-k3j9x2qd\n"),
            "{text}"
        );
        assert!(text.contains("give the user this link"), "{text}");
    }

    #[test]
    fn the_subcommands_are_read_before_a_file() {
        assert_eq!(
            parse(&words(&["design"])),
            Ok(Invocation::Guidance {
                args: words(&["design"])
            })
        );
        assert_eq!(
            parse(&words(&["playbook", "input"])),
            Ok(Invocation::Guidance {
                args: words(&["playbook", "input"])
            })
        );
        assert_eq!(
            parse(&words(&["playbook"])),
            Ok(Invocation::Guidance {
                args: words(&["playbook"])
            })
        );
        assert_eq!(
            parse(&words(&["export", "a.html", "--out", "b.html"])),
            Ok(Invocation::Pass {
                args: words(&["export", "a.html", "--out", "b.html"])
            })
        );
        assert_eq!(
            parse(&words(&["libraries", "--search", "aws"])),
            Ok(Invocation::Pass {
                args: words(&["libraries", "--search", "aws"])
            })
        );
        assert_eq!(
            parse(&words(&["open", "a.html"])),
            Ok(Invocation::Publish {
                file: "a.html".into()
            })
        );
    }

    #[test]
    fn what_overlord_replaces_is_refused() {
        for word in ["poll", "reply"] {
            assert_eq!(
                parse(&words(&[word, "a.html"])),
                Ok(Invocation::Refused(Refusal::Feedback))
            );
        }
        assert_eq!(
            parse(&words(&["share", "a.html", "--private"])),
            Ok(Invocation::Refused(Refusal::Share))
        );
        for args in [
            &["stop"][..],
            &["setup", "hooks"],
            &["server", "--port", "4387"],
        ] {
            assert_eq!(
                parse(&words(args)),
                Ok(Invocation::Refused(Refusal::Server)),
                "{args:?}"
            );
        }
    }

    #[test]
    fn help_is_asked_of_the_command_before_it_or_of_lavish() {
        assert_eq!(
            parse(&words(&["--help"])),
            Ok(Invocation::Help { command: None })
        );
        assert_eq!(
            parse(&words(&["-h"])),
            Ok(Invocation::Help { command: None })
        );
        assert_eq!(
            parse(&words(&["poll", "--help"])),
            Ok(Invocation::Help {
                command: Some("poll".into())
            })
        );
        assert_eq!(
            parse(&words(&["reply", "--help"])),
            Ok(Invocation::Help {
                command: Some("reply".into())
            })
        );
        assert_eq!(
            parse(&words(&["a.html", "--help"])),
            Ok(Invocation::Help { command: None })
        );
        assert_eq!(
            parse(&words(&["end", "--help"])),
            Ok(Invocation::Help {
                command: Some("end".into())
            })
        );
    }
}
