//! `overlord lavish`: its words, its output, and that it is nothing the verb tree, the MCP tools or the guard know.

use crate::tests::api_support;
use crate::tests::lavish_support;
use crate::tests::verb_support::run_client;

use crate::cli::access::access_of;
use crate::cli::lavish::{Invocation, parse, run};
use crate::cli::tools::{Role, tool_for};
use crate::store::tokens::{mint_session_token, mint_user_token};
use crate::tests::in_process::InProcessServer;
use api_support::{Fixture, KEY, T0, app};
use lavish_support::{FakeSpawner, Mode, lavish_deps, ticket_tree};
use overlord_core::Env;
use overlord_testkit::fake_origin;

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

#[test]
fn the_words_are_a_file_with_ignored_flags_or_end_and_a_file() {
    assert_eq!(
        parse(&words(&["a.html"])),
        Ok(Invocation::Publish {
            file: "a.html".into()
        })
    );
    assert_eq!(
        parse(&words(&["--no-open", "a.html", "--no-gate", "--reopen"])),
        Ok(Invocation::Publish {
            file: "a.html".into()
        })
    );
    assert_eq!(
        parse(&words(&["end", "a.html"])),
        Ok(Invocation::End {
            file: "a.html".into()
        })
    );
    for bad in [
        &[][..],
        &["--bogus", "a.html"],
        &["end"],
        &["end", "a.html", "b.html"],
        &["a.html", "b.html"],
        &["--no-open"],
    ] {
        assert!(parse(&words(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn it_is_no_verb_no_tool_and_nothing_the_guard_refuses() {
    assert_eq!(access_of("lavish"), None);
    assert_eq!(access_of("lavish end"), None);
    for role in Role::ALL {
        assert_eq!(tool_for(role, &words(&["lavish"])), None);
        assert_eq!(tool_for(role, &words(&["lavish", "end"])), None);
    }
}

struct Rig {
    env: Env,
    tree: tempfile::TempDir,
    _fixture: Fixture,
    _server: InProcessServer,
}

fn rig(token_of: &str) -> Rig {
    let fixture = Fixture::new();
    let tree = ticket_tree(&fixture);
    let deps = lavish_deps(&fixture, FakeSpawner::new(&fixture.env, Mode::Healthy));
    let url = fake_origin();
    let server = InProcessServer::serve(&fixture.env, &url, app(deps));
    let db = fixture.open_db();
    let token = if token_of == "user" {
        mint_user_token(&db, "laptop", T0).unwrap()
    } else {
        mint_session_token(&db, KEY, token_of, T0).unwrap()
    };
    let env = fixture
        .env
        .clone()
        .with("OVERLORD_URL", url)
        .with("OVERLORD_TOKEN", token.clone());
    Rig {
        env,
        tree,
        _fixture: fixture,
        _server: server,
    }
}

async fn lavish(env: &Env, args: &[&str]) -> (i32, String, String) {
    let (env, args) = (env.clone(), words(args));
    tokio::task::spawn_blocking(move || {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&env, &args, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    })
    .await
    .unwrap()
}

fn page(rig: &Rig) -> String {
    let path = rig.tree.path().join(".lavish/billing/index.html");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "<html><head><title>Billing options</title></head><body>x</body></html>",
    )
    .unwrap();
    path.to_string_lossy().into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn publishing_prints_the_id_the_link_and_where_the_feedback_arrives_then_end_ends_it() {
    let rig = rig("Ann");
    let file = page(&rig);
    let (code, out, err) = lavish(&rig.env, &[&file, "--no-open"]).await;
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let id = out
        .lines()
        .next()
        .unwrap()
        .strip_prefix("artifact ")
        .unwrap()
        .split(':')
        .next()
        .unwrap()
        .to_owned();
    assert!(id.starts_with("art-"), "{out}");
    // The link is the web app's (`lavish_deps` puts it at `ORIGIN`), never the API's loopback address.
    assert!(
        out.starts_with(&format!(
            "artifact {id}: Billing options\nlink: http://workspace.test/sessions/Ann?artifact={id}\n{}\n\n",
            crate::cli::lavish::UNSHOWN_NOTE
        )),
        "{out}"
    );
    assert!(
        out.contains(&format!("each part headed `[cite · artifact {id} · …]`")),
        "{out}"
    );
    assert!(
        out.contains("Do not run `lavish-axi poll` or `reply`"),
        "{out}"
    );
    let (code, out, _) = lavish(&rig.env, &["end", &file]).await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(out, format!("ended {id}: Billing options\n"));
    // Nothing open for the file now.
    let (code, _, err) = lavish(&rig.env, &["end", &file]).await;
    assert_eq!(code, 1);
    assert!(err.contains("no open artifact"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_file_can_still_be_ended() {
    let rig = rig("Ann");
    let file = page(&rig);
    let (code, out, _) = lavish(&rig.env, &[&file]).await;
    assert_eq!(code, 0, "{out}");
    std::fs::remove_file(&file).unwrap();
    let (code, out, err) = lavish(&rig.env, &["end", &file]).await;
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(out.starts_with("ended art-"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_one_line_on_stderr_exit_1_and_a_usage_error_exit_2() {
    let rig = rig("user");
    let file = page(&rig);
    let (code, out, err) = lavish(&rig.env, &[&file]).await;
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(
        err.starts_with("overlord lavish: only a session publishes"),
        "{err}"
    );
    let (code, _, err) = lavish(&rig.env, &["missing.html"]).await;
    assert_eq!(code, 1);
    assert!(err.contains("missing.html"), "{err}");
    for args in [&[][..], &["--bogus"], &["end"]] {
        let (code, out, err) = lavish(&rig.env, args).await;
        assert_eq!((code, out.as_str()), (2, ""), "{args:?}");
        assert!(err.contains("usage: overlord lavish <html-file>"), "{err}");
    }
}

#[test]
fn the_client_runs_it_before_the_verb_registry_and_a_usage_error_needs_no_overlordd() {
    let ran = run_client(&Env::empty(), &["lavish"]);
    assert_eq!(ran.code, 2);
    assert!(
        ran.stderr.contains("usage: overlord lavish"),
        "{}",
        ran.stderr
    );
}
