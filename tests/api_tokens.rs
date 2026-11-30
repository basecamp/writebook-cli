#![cfg(test)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use support::{Server, reply, stderr, stdout, tempdir, writebook, writebook_in, writebook_with_input};

const TOKEN: &str = "wb_api_0123456789abcdef";

fn fake_writebook(revoked: Arc<AtomicBool>) -> Server {
    Server::start(move |request| {
        let accepted =
            request.header("Authorization") == Some(&format!("Bearer {TOKEN}")) && !revoked.load(Ordering::SeqCst);

        match request.path.as_str() {
            "/oauth/revocations" => {
                if request.body.contains(&format!("token={TOKEN}")) {
                    revoked.store(true, Ordering::SeqCst);
                }
                reply(200, "")
            }
            _ if !accepted => reply(401, ""),
            "/books.json" => reply(200, "[]"),
            "/books/4/manifest.json" => reply(
                200,
                r#"{"book":{"id":4,"title":"Handbook","subtitle":null,"author":null,"theme":"blue","slug":"handbook","fingerprint":"f","cover":null},"leaves":[]}"#,
            ),
            _ => reply(404, ""),
        }
    })
}

#[test]
fn signs_in_with_an_api_token_from_standard_input() {
    let server = fake_writebook(Arc::default());
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];

    let added = writebook_with_input(
        &["instance", "add", &server.url, "--api-token"],
        &env,
        &format!("{TOKEN}\n"),
    );
    assert!(added.status.success(), "{}", stderr(&added));
    assert!(stdout(&added).contains("signed in as default"), "{}", stdout(&added));

    let listed = writebook(&["instance", "list"], &env);
    assert!(
        stdout(&listed).contains("Signed in as default with an API token"),
        "{}",
        stdout(&listed)
    );

    let json: serde_json::Value =
        serde_json::from_str(&stdout(&writebook(&["instance", "list", "--json"], &env))).unwrap();
    assert_eq!(
        (&json["data"][0]["sign_in"], &json["data"][0]["read_only"]),
        (&"api-token".into(), &true.into())
    );

    let before = server.requests().len();
    let books = writebook(&["book", "list", "--instance", &server.url], &env);
    assert!(books.status.success(), "{}", stderr(&books));
    assert!(
        server.requests()[before..]
            .iter()
            .any(|it| it.path == "/books.json" && it.header("Authorization") == Some(&format!("Bearer {TOKEN}"))),
        "book list sends the stored API token"
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|it| it.path != "/oauth/device_authorizations"),
        "no browser sign-in starts"
    );
}

#[test]
fn keeps_nothing_when_writebook_turns_the_token_down() {
    let server = fake_writebook(Arc::new(AtomicBool::new(true)));
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];

    let added = writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, TOKEN);

    assert!(!added.status.success());
    assert!(
        stderr(&added).contains("didn't accept that API token"),
        "{}",
        stderr(&added)
    );
    assert!(stdout(&writebook(&["instance", "list"], &env)).contains("No instances"));
    assert_token_not_kept(&config);
}

#[test]
fn refuses_what_isnt_an_api_token_without_sending_it() {
    let server = fake_writebook(Arc::default());
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];

    let access_token = writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, "wb_at_secret\n");
    assert!(!access_token.status.success());
    assert!(
        stderr(&access_token).contains("that isn't a Writebook API token, which starts with wb_api_"),
        "{}",
        stderr(&access_token)
    );

    let nothing = writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, "\n");
    assert!(!nothing.status.success());
    assert!(stderr(&nothing).contains("no API token given"), "{}", stderr(&nothing));

    assert!(server.requests().is_empty());
}

#[test]
fn a_profile_signs_in_with_an_api_token_and_cant_change_books() {
    let server = fake_writebook(Arc::default());
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];
    std::fs::create_dir_all(config.join("writebook")).unwrap();
    std::fs::write(
        config.join("writebook/instances.toml"),
        format!("default = \"books\"\n[instances.books]\nurl = \"{}\"\ndefault_profile = \"reader\"\nprofiles = [\"reader\"]\n", server.url),
    )
    .unwrap();

    let added = writebook_with_input(&["profile", "add", "reader", "--api-token"], &env, TOKEN);
    assert!(added.status.success(), "{}", stderr(&added));

    let checkout = tempdir();
    std::fs::create_dir_all(checkout.join(".writebook")).unwrap();
    std::fs::write(
        checkout.join(".writebook/config.json"),
        format!(r#"{{"remotes":{{"origin":{{"url":"{}","book_id":4}}}}}}"#, server.url),
    )
    .unwrap();
    let before = server.requests().len();

    let pushed = writebook_in(&checkout, &["push"], &env);

    assert!(!pushed.status.success());
    assert!(
        stderr(&pushed).contains("as reader with an API token, which can't change books"),
        "{}",
        stderr(&pushed)
    );
    assert_eq!(server.requests().len(), before, "nothing is sent");
}

#[test]
fn a_revoked_api_token_says_to_add_a_new_one_instead_of_signing_in_in_a_browser() {
    let revoked = Arc::new(AtomicBool::new(false));
    let server = fake_writebook(revoked.clone());
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];
    writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, TOKEN);

    revoked.store(true, Ordering::SeqCst);
    let cloned = writebook(
        &[
            "clone",
            &format!("{}/4/handbook", server.url),
            tempdir().join("handbook").to_str().unwrap(),
        ],
        &env,
    );

    let alias = server.url.trim_start_matches("http://");
    assert!(!cloned.status.success());
    assert!(
        stderr(&cloned).contains(&format!(
            "Add a new one with `writebook instance add {alias} --api-token`"
        )),
        "{}",
        stderr(&cloned)
    );
    assert!(server.requests().iter().all(|it| !it.path.starts_with("/oauth/")));
}

#[test]
fn removing_the_instance_revokes_the_api_token() {
    let revoked = Arc::new(AtomicBool::new(false));
    let server = fake_writebook(revoked.clone());
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];
    writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, TOKEN);

    let removed = writebook(&["instance", "remove", &server.url], &env);

    assert!(removed.status.success(), "{}", stderr(&removed));
    assert!(
        revoked.load(Ordering::SeqCst),
        "the token was sent to /oauth/revocations"
    );
    assert_token_not_kept(&config);
}

#[test]
fn an_api_token_doesnt_go_with_an_approval_code_or_read_only() {
    let server = fake_writebook(Arc::default());

    for (command, flag, conflict) in [
        (
            ["instance", "add", server.url.as_str()].as_slice(),
            ["--code", "WXYZ-2345"].as_slice(),
            "'--api-token' cannot be used with '--code'",
        ),
        (
            ["instance", "add", server.url.as_str()].as_slice(),
            ["--read-only"].as_slice(),
            "'--read-only' cannot be used with '--api-token'",
        ),
        (
            ["profile", "add", "reader"].as_slice(),
            ["--code", "WXYZ-2345"].as_slice(),
            "'--api-token' cannot be used with '--code'",
        ),
        (
            ["profile", "add", "reader"].as_slice(),
            ["--read-only"].as_slice(),
            "'--read-only' cannot be used with '--api-token'",
        ),
    ] {
        let output = writebook_with_input(&[command, &["--api-token"], flag].concat(), &[], TOKEN);

        assert!(!output.status.success(), "{command:?} {flag:?}");
        assert!(stderr(&output).contains(conflict), "{}", stderr(&output));
    }

    assert!(server.requests().is_empty());
}

#[test]
fn a_revoked_api_token_says_to_add_a_new_one_when_reading_too() {
    let revoked = Arc::new(AtomicBool::new(false));
    let server = fake_writebook(revoked.clone());
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];
    writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, TOKEN);

    revoked.store(true, Ordering::SeqCst);
    let listed = writebook(&["book", "list", "--instance", &server.url], &env);

    let alias = server.url.trim_start_matches("http://");
    assert!(!listed.status.success());
    assert!(
        stderr(&listed).contains(&format!(
            "Add a new one with `writebook instance add {alias} --api-token`"
        )),
        "{}",
        stderr(&listed)
    );
}

#[test]
fn a_refusal_other_than_401_shows_the_status_and_not_what_the_server_said() {
    let server = Server::start(|_| reply(403, &format!(r#"{{"error":"no access for {TOKEN}"}}"#)));
    let config = tempdir();
    let env = [("XDG_CONFIG_HOME", config.to_str().unwrap())];

    let added = writebook_with_input(&["instance", "add", &server.url, "--api-token"], &env, TOKEN);

    assert!(!added.status.success());
    assert!(
        stderr(&added).contains("answered 403 when checking the API token"),
        "{}",
        stderr(&added)
    );
    assert!(!stderr(&added).contains(TOKEN));
}

fn assert_token_not_kept(config: &std::path::Path) {
    match std::fs::read_to_string(config.join("writebook/credentials.json")) {
        Ok(credentials) => assert!(!credentials.contains(TOKEN)),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
    }
}
