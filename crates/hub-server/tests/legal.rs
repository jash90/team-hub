//! The terms, the privacy policy and the contact of whoever runs the instance (TEAM-169): where they
//! are served, what the application is told of them, and that nobody new makes an account without
//! accepting the terms. An instance whose operator set none of them is as it was.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use common::resend::Resend;
use common::Client;
use http_body_util::BodyExt;
use hub_app::auth::digest;
use hub_app::config::{LandingPage, LegalTexts};
use hub_app::db::now_iso;
use hub_app::{App, Config};
use hub_server::build_router;
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

const ALL: [(&str, &str); 5] = [
    ("terms.html", "the terms in English"),
    ("privacy.html", "the privacy policy in English"),
    ("pl/terms.html", "the terms in Polish"),
    ("pl/privacy.html", "the privacy policy in Polish"),
    ("style.css", "body { color: black }"),
];
const ADDRESSES: [&str; 5] = ["/terms", "/privacy", "/pl/terms", "/pl/privacy", "/legal-assets/style.css"];

fn directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("team-hub-legal-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();

    directory
}

/// A folder of the operator with these files.
fn folder(files: &[(&str, &str)]) -> PathBuf {
    let folder = directory();
    std::fs::create_dir_all(folder.join("pl")).unwrap();

    for (name, content) in files {
        std::fs::write(folder.join(name), content).unwrap();
    }

    folder
}

/// The configuration of an instance with a built interface of one line and these texts, behind a
/// proxy that names the caller's address, taking new accounts.
fn config(legal: LegalTexts) -> Config {
    let root = directory();
    std::fs::write(root.join("index.html"), "the application").unwrap();

    Config {
        web_dir: root.clone(),
        legal,
        registration: true,
        client_ip_header: Some("x-real-ip".to_string()),
        base_url: "https://hub.example/".to_string(),
        ..Config::for_tests(root.join("data"))
    }
}

fn start(config: Config) -> (App, Router) {
    let app = App::new(config, Vec::new()).expect("the test application starts");

    (app.clone(), build_router(app))
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }

    fn header(&self, name: header::HeaderName) -> &str {
        self.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
    }
}

/// The whole answer, as it leaves the server.
async fn send(router: &Router, request: Request<Body>) -> Answer {
    let response = router.clone().oneshot(request).await.expect("the router answers");

    Answer { status: response.status(), headers: response.headers().clone(), body: response.into_body().collect().await.unwrap().to_bytes() }
}

async fn open(router: &Router, path: &str) -> Answer {
    send(router, Request::builder().uri(path).body(Body::empty()).unwrap()).await
}

/// Somebody at `address` registers with `email`, accepting the terms, not accepting them, or
/// saying nothing of them.
async fn register(router: &Router, address: &str, email: &str, accept: Option<bool>) -> Answer {
    let mut body = json!({ "name": "Nina Newcomer", "email": email, "password": "long enough", "language": "en" });

    if let Some(accept) = accept {
        body["acceptTerms"] = json!(accept);
    }

    let request = Request::builder().method(Method::POST).uri("/api/register").header("x-real-ip", address);

    send(router, request.header(header::CONTENT_TYPE, "application/json").body(Body::from(body.to_string())).unwrap()).await
}

/// The terms the account at `email` accepted, the last ones first, as the administrator sees them.
async fn terms_of(admin: &mut Client, email: &str) -> Vec<Value> {
    let account = admin.post("/api/admin/accounts/find", json!({ "email": email })).await;

    account["terms"].as_array().unwrap_or_else(|| panic!("nothing about the terms: {account}")).clone()
}

/// Their versions alone.
async fn accepted(admin: &mut Client, email: &str) -> Vec<String> {
    terms_of(admin, email).await.iter().map(|terms| terms["version"].as_str().unwrap().to_string()).collect()
}

/// The version of the terms with these texts, which anybody can count from the two files.
fn version(english: &str, polish: &str) -> String {
    digest(&format!("{english}\0{polish}"))
}

fn accounts(app: &App) -> i64 {
    app.read(|connection| Ok(connection.query_row("SELECT count(*) FROM user", [], |row| row.get(0))?)).unwrap()
}

#[tokio::test]
async fn an_instance_whose_operator_set_nothing_is_as_it_was() {
    let (_, router) = start(config(LegalTexts::default()));
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;

    for path in ADDRESSES {
        let answer = open(&router, path).await;
        assert_eq!((answer.status, answer.text()), (StatusCode::OK, "the application"), "{path}");
        assert_eq!(answer.header(header::CONTENT_SECURITY_POLICY), "", "{path}");
    }

    assert_eq!(Client::new(router.clone()).get("/api/bootstrap").await["legal"], json!({ "terms": false, "privacy": false, "contact": null }));
    assert_eq!(register(&router, "203.0.113.10", "nina@newco.dev", None).await.status, StatusCode::OK);
    // Accepting what is not there changes nothing either.
    assert_eq!(register(&router, "203.0.113.10", "nora@newco.dev", Some(true)).await.status, StatusCode::OK);
    assert_eq!(accepted(&mut admin, "nora@newco.dev").await, Vec::<String>::new());
}

#[tokio::test]
async fn the_texts_are_for_anyone_in_both_languages_under_the_landing_pages_policy() {
    let landing = directory();
    std::fs::create_dir_all(landing.join("pl")).unwrap();
    std::fs::write(landing.join("index.html"), "the page in English").unwrap();
    std::fs::write(landing.join("pl").join("index.html"), "the page in Polish").unwrap();

    for shown in [false, true] {
        let config = Config {
            landing: if shown { LandingPage::Always } else { LandingPage::Never },
            landing_dir: landing.clone(),
            contact: Some("kontakt@hub.example".to_string()),
            ..config(LegalTexts::read(&folder(&ALL)).unwrap())
        };
        let (_, router) = start(config);

        // Before the instance is set up too.
        assert_eq!(open(&router, "/terms").await.text(), "the terms in English");
        Client::new(router.clone()).setup(false).await;

        for (path, text, kind) in [
            ("/terms", "the terms in English", "text/html; charset=utf-8"),
            ("/privacy", "the privacy policy in English", "text/html; charset=utf-8"),
            ("/pl/terms", "the terms in Polish", "text/html; charset=utf-8"),
            ("/pl/privacy", "the privacy policy in Polish", "text/html; charset=utf-8"),
            ("/legal-assets/style.css", "body { color: black }", "text/css; charset=utf-8"),
        ] {
            let answer = open(&router, path).await;
            assert_eq!((answer.status, answer.text(), answer.header(header::CONTENT_TYPE)), (StatusCode::OK, text, kind), "{path}, landing: {shown}");
            assert_eq!(answer.header(header::CACHE_CONTROL), "no-cache", "{path}");
            assert!(answer.header(header::CONTENT_SECURITY_POLICY).starts_with("default-src 'none'; "), "{path}");

            if shown {
                let page = open(&router, "/pl/").await;
                assert_eq!(page.text(), "the page in Polish");
                assert_eq!(answer.header(header::CONTENT_SECURITY_POLICY), page.header(header::CONTENT_SECURITY_POLICY), "{path}");
            }
        }

        let told = json!({ "terms": true, "privacy": true, "contact": "kontakt@hub.example" });
        assert_eq!(Client::new(router.clone()).get("/api/bootstrap").await["legal"], told);
        // The rest of what is under `/legal-assets/` is nobody's.
        assert_eq!(open(&router, "/legal-assets/terms.html").await.text(), "the application");
    }
}

#[tokio::test]
async fn a_text_in_one_language_is_shown_in_both_and_a_missing_one_has_no_address() {
    let (_, router) = start(config(LegalTexts::read(&folder(&[("pl/privacy.html", "the privacy policy in Polish")])).unwrap()));
    Client::new(router.clone()).setup(false).await;

    for path in ["/privacy", "/pl/privacy"] {
        assert_eq!(open(&router, path).await.text(), "the privacy policy in Polish", "{path}");
    }

    for path in ["/terms", "/pl/terms", "/legal-assets/style.css"] {
        assert_eq!(open(&router, path).await.text(), "the application", "{path}");
    }

    assert_eq!(Client::new(router.clone()).get("/api/bootstrap").await["legal"], json!({ "terms": false, "privacy": true, "contact": null }));
    // A privacy policy informs: only terms are accepted.
    assert_eq!(register(&router, "203.0.113.10", "nina@newco.dev", None).await.status, StatusCode::OK);

    let (_, router) = start(config(LegalTexts::read(&folder(&[("terms.html", "the terms in English")])).unwrap()));
    assert_eq!(open(&router, "/pl/terms").await.text(), "the terms in English");
}

#[tokio::test]
async fn a_text_changed_on_the_disk_is_shown_only_after_the_next_start() {
    let folder = folder(&ALL);
    let (_, router) = start(config(LegalTexts::read(&folder).unwrap()));

    std::fs::write(folder.join("terms.html"), "other terms").unwrap();
    std::fs::remove_file(folder.join("privacy.html")).unwrap();
    std::fs::write(folder.join("style.css"), "body { color: red }").unwrap();

    assert_eq!(open(&router, "/terms").await.text(), "the terms in English");
    assert_eq!(open(&router, "/privacy").await.text(), "the privacy policy in English");
    assert_eq!(open(&router, "/legal-assets/style.css").await.text(), "body { color: black }");

    let (_, router) = start(config(LegalTexts::read(&folder).unwrap()));
    assert_eq!(open(&router, "/terms").await.text(), "other terms");
    assert_eq!(open(&router, "/privacy").await.text(), "the privacy policy in Polish");
}

#[test]
fn a_folder_that_does_not_show_what_its_operator_expects_is_an_error() {
    let missing = directory().join("nothing-here");
    // As a mount leaves it when the path on the host is wrong.
    let empty = folder(&[]);
    let style_alone = folder(&[("style.css", "body {}")]);
    // There, and no file to read (a container's root reads whatever the permissions say).
    let unreadable = folder(&[("privacy.html", "the privacy policy in English")]);
    std::fs::create_dir(unreadable.join("terms.html")).unwrap();
    // Saved in another encoding than the one the page is served in.
    let encoded = folder(&[]);
    std::fs::write(encoded.join("terms.html"), b"Regulamin us\xb3ugi").unwrap();
    // Links out of the folder, which lead nowhere once it is mounted in a container: to one text, and
    // to all the Polish ones.
    let linked = folder(&[("privacy.html", "the privacy policy in English")]);
    std::os::unix::fs::symlink("../elsewhere/terms.html", linked.join("terms.html")).unwrap();
    let polish_linked = folder(&[("terms.html", "the terms in English")]);
    std::fs::remove_dir(polish_linked.join("pl")).unwrap();
    std::os::unix::fs::symlink("../elsewhere", polish_linked.join("pl")).unwrap();

    for (folder, named) in [
        (&missing, "nothing-here"),
        (&empty, "none of terms.html"),
        (&style_alone, "none of terms.html"),
        (&unreadable, "terms.html cannot be read"),
        (&encoded, "terms.html cannot be read"),
        (&linked, "terms.html cannot be read"),
        (&polish_linked, "pl/terms.html cannot be read"),
    ] {
        let message = LegalTexts::read(folder).expect_err(named).message;
        assert!(message.contains("TEAM_HUB_LEGAL_DIR") && message.contains(named), "{message}");
    }
}

#[test]
fn a_link_to_a_text_that_is_there_is_read_like_the_text() {
    let elsewhere = folder(&[("terms.html", "the terms in Polish"), ("policy.html", "the privacy policy in English")]);
    let linked = folder(&[("terms.html", "the terms in English")]);
    std::fs::remove_dir(linked.join("pl")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, linked.join("pl")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("policy.html"), linked.join("privacy.html")).unwrap();

    let texts = LegalTexts::read(&linked).unwrap();
    assert_eq!(texts.terms.unwrap().polish, "the terms in Polish");
    // The folder `pl` leads to has no privacy policy: a missing text, as in a folder without links.
    assert_eq!(texts.privacy.unwrap().polish, "the privacy policy in English");
}

/// The texts of teamhub.pl, which the image carries (TEAM-173).
const TEAMHUB_PL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../legal/teamhub.pl");

/// What is still to be filled in in `text`: `<mark>[[UZUPEŁNIĆ: …]]</mark>` in Polish,
/// `<mark>[[TO FILL IN: …]]</mark>` in English. Whatever is highlighted or starts with `[[` counts, so
/// that a mistyped one is not taken for finished text, nor a finished one left highlighted.
fn gaps(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;

    while let Some((at, end)) = [("<mark", "</mark>"), ("[[", "]]")].into_iter().filter_map(|(start, end)| Some((rest.find(start)?, end))).min() {
        let line = rest[at..].lines().next().unwrap_or_default();
        let gap = line.split_inclusive(end).next().unwrap_or_default();

        found.push(gap);
        rest = &rest[at + gap.len()..];
    }

    found
}

#[test]
fn a_gap_is_found_however_it_is_written() {
    assert_eq!(gaps("<p>Finished, with [one] bracket and a list[0].</p>"), Vec::<&str>::new());
    assert_eq!(
        gaps("<mark>[[UZUPEŁNIĆ: adres]]</mark> and [[TO FILL IN: date]].\n[[to fil in never closed\nnext line"),
        ["<mark>[[UZUPEŁNIĆ: adres]]</mark>", "[[TO FILL IN: date]]", "[[to fil in never closed"]
    );
    assert_eq!(
        gaps("<mark>[UZUPEŁNIĆ: adres]]</mark>, <mark class=\"new\">ul. Prosta 1</mark>\n<mark>never closed\nnext line"),
        ["<mark>[UZUPEŁNIĆ: adres]]</mark>", "<mark class=\"new\">ul. Prosta 1</mark>", "<mark>never closed"]
    );
}

/// The texts of teamhub.pl are published as they are, so a change to them may leave no gap and no
/// highlight behind: a failure here is a mistake to correct, not something to wait out.
#[test]
fn the_texts_of_teamhub_pl_have_nothing_left_to_fill_in() {
    let mut missing = Vec::new();

    for (name, _) in ALL {
        let text = std::fs::read_to_string(Path::new(TEAMHUB_PL).join(name)).unwrap();
        missing.extend(gaps(&text).into_iter().map(|gap| format!("{name}: {gap}")));
    }

    assert!(missing.is_empty(), "legal/teamhub.pl is not to be published like this: {} gaps to fill in\n{}", missing.len(), missing.join("\n"));
}

/// The texts of teamhub.pl are ready to be served: whole pages that need nothing the policy forbids,
/// link only to what is there, and say in each language which one is binding.
#[tokio::test]
async fn the_texts_of_teamhub_pl_show_as_they_are_under_the_policy() {
    let (_, router) = start(config(LegalTexts::read(Path::new(TEAMHUB_PL)).unwrap()));
    let binding = [("lang=\"en\"", "The Polish version is binding."), ("lang=\"pl\"", "Wiążąca jest wersja polska.")];

    for (name, address) in [("terms", "/terms"), ("privacy", "/privacy")] {
        let english = open(&router, address).await;
        let polish = open(&router, &format!("/pl{address}")).await;

        for (page, (language, says)) in [&english, &polish].into_iter().zip(binding) {
            let text = page.text();
            assert!(text.starts_with(&format!("<!doctype html>\n<html {language}>")) && text.contains(says), "{name}, {language}");
            assert!(text.contains("<link rel=\"stylesheet\" href=\"/legal-assets/style.css\" />"), "{name}, {language}");

            for forbidden in ["<style", " style=", "<script", " src=", "javascript:"] {
                assert!(!text.contains(forbidden), "{name}, {language}: {forbidden}");
            }

            let handler = text.split(" on").skip(1).any(|rest| rest.trim_start_matches(|letter: char| letter.is_ascii_lowercase()).starts_with('='));
            assert!(!handler, "{name}, {language}: an inline handler");

            for link in text.split("href=\"/").skip(1).filter_map(|rest| rest.split('"').next()) {
                let (path, part) = link.split_once('#').unwrap_or((link, ""));
                let there = ["", "pl/"].contains(&path) || ADDRESSES.contains(&format!("/{path}").as_str());
                assert!(there, "{name}, {language}: /{link}");
                assert!(part.is_empty() || open(&router, &format!("/{path}")).await.text().contains(&format!("id=\"{part}\"")), "{name}, {language}: /{link}");
            }
        }

        assert_eq!(gaps(english.text()).len(), gaps(polish.text()).len(), "{name}: a gap filled in in one language only");
    }

    assert!(!open(&router, "/legal-assets/style.css").await.text().contains("url("), "the folder serves nothing a stylesheet could load");
}

/// What the server says when it is started with these variables. It never stays up: the address it
/// is told to listen on is nobody's on this machine.
fn started(variables: &[(&str, &Path)]) -> String {
    let mut server = Command::new(env!("CARGO_BIN_EXE_team-hub"));
    server.env_clear().env("TEAM_HUB_DATA_DIR", directory()).env("TEAM_HUB_BIND", "203.0.113.1").envs(variables.iter().copied());

    let output = server.output().expect("the server runs");
    assert!(!output.status.success());

    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_server_does_not_start_with_a_contact_or_a_folder_it_cannot_show() {
    let contact = started(&[("TEAM_HUB_CONTACT", Path::new("http://hub.example/contact"))]);
    assert!(contact.contains("TEAM_HUB_CONTACT has to be an e-mail address or an address that starts with https://"), "{contact}");

    let missing = directory().join("nothing-here");
    let folder_missing = started(&[("TEAM_HUB_LEGAL_DIR", &missing)]);
    assert!(folder_missing.contains("TEAM_HUB_LEGAL_DIR names") && folder_missing.contains("nothing-here"), "{folder_missing}");

    // With both right it gets as far as the address to listen on.
    let right = started(&[("TEAM_HUB_CONTACT", Path::new("kontakt@hub.example")), ("TEAM_HUB_LEGAL_DIR", &folder(&ALL))]);
    assert!(!right.contains("TEAM_HUB_"), "{right}");
}

/// The configuration of an instance that has terms, and a stand-in for Resend it sends mail to.
fn with_terms() -> (Config, Arc<Resend>) {
    let (resend, url) = Resend::start();

    (Config { resend_url: url, ..config(LegalTexts::read(&folder(&ALL)).unwrap()) }, resend)
}

async fn set_up_mail(admin: &mut Client) {
    let saved = admin.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@hub.dev>" })).await;
    assert_eq!(saved["ready"], true, "{saved}");
}

#[tokio::test]
async fn nobody_registers_without_accepting_the_terms_and_the_refusal_says_nothing_of_the_address() {
    for mail in [false, true] {
        let (config, resend) = with_terms();
        let (app, router) = start(config);
        let mut admin = Client::new(router.clone());
        admin.setup(false).await;

        if mail {
            set_up_mail(&mut admin).await;
        }

        let known = register(&router, "203.0.113.20", "admin@example.com", None).await;
        assert_eq!(known.status, StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&known.body).unwrap();
        assert_eq!(body["error"]["code"], "terms_not_accepted", "{body}");

        // More than one address may try to register within an hour: a refusal is not counted.
        for (email, accept) in [
            ("nina@newco.dev", None),
            ("nina@newco.dev", Some(false)),
            ("admin@example.com", Some(false)),
            ("no address at all", None),
            ("nina@newco.dev", None),
            ("admin@example.com", None),
        ] {
            let answer = register(&router, "203.0.113.20", email, accept).await;
            assert_eq!((answer.status, &answer.headers, &answer.body), (known.status, &known.headers, &known.body), "{email}, mail: {mail}");
        }

        assert_eq!((accounts(&app), resend.count()), (1, 0), "no account and no mail came of it");

        for number in 0..5 {
            let answer = register(&router, "203.0.113.20", &format!("person{number}@newco.dev"), Some(true)).await;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.text());
        }

        assert_eq!(accounts(&app), 6);
        assert_eq!(register(&router, "203.0.113.20", "person5@newco.dev", Some(true)).await.status, StatusCode::TOO_MANY_REQUESTS);
    }
}

#[tokio::test]
async fn an_instance_that_takes_no_accounts_says_that_and_not_that_the_terms_are_missing() {
    let (config, _resend) = with_terms();
    let (_, router) = start(Config { registration: false, ..config });
    Client::new(router.clone()).setup(false).await;

    assert_eq!(register(&router, "203.0.113.20", "nina@newco.dev", None).await.status, StatusCode::FORBIDDEN);
}

async fn answer_invitation(client: &mut Client, body: Value) -> (StatusCode, Value) {
    client.send(Method::POST, "/api/invitations/accept", Some(body)).await
}

/// The token of the last link that was mailed.
fn mailed_token(resend: &Resend) -> String {
    let text = resend.last()["text"].as_str().unwrap().to_string();

    text.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap().to_string()
}

/// Whoever is invited did not type their address here themselves, so the letter links the policy that
/// says what becomes of it, in the letter's language (TEAM-199); without a policy it links none.
#[tokio::test]
async fn an_invitation_links_the_privacy_policy_when_there_is_one() {
    let (with_terms, resend) = with_terms();
    let without = Config { legal: LegalTexts::read(&folder(&[ALL[0], ALL[2]])).unwrap(), ..with_terms.clone() };

    for (config, policy) in [(with_terms, true), (without, false)] {
        let (app, router) = start(Config { data_dir: directory(), ..config });
        let mut admin = Client::new(router);
        admin.setup(false).await;
        // Switched off in the organization, so that its owner may invite them back.
        let (_, kim_id) = admin.member("Kim Member", "kim@newco.dev").await;
        app.db.write(|tx| Ok(tx.execute("UPDATE org_member SET active = 0 WHERE user_id = ?1", [kim_id])?)).unwrap();
        set_up_mail(&mut admin).await;

        for (language, link) in [("pl", "Polityka prywatności: https://hub.example/pl/privacy\n"), ("en", "Privacy policy: https://hub.example/privacy\n")] {
            for (path, body) in [
                ("/api/invitations".to_string(), json!({ "name": "Nina Newcomer", "email": "nina@newco.dev", "language": language })),
                (format!("/api/users/{kim_id}/invitation"), json!({ "email": "kim@newco.dev", "language": language })),
            ] {
                admin.post(&path, body).await;
                let letter = resend.last();
                let address = link.split(": ").nth(1).unwrap().trim();
                assert_eq!(letter["text"].as_str().unwrap().contains(link), policy, "{path}: {letter}");
                assert_eq!(letter["html"].as_str().unwrap().contains(&format!("href=\"{address}\"")), policy, "{path}: {letter}");
                assert_eq!(letter.to_string().contains("/privacy"), policy, "{path}: {letter}");
            }
        }
    }
}

/// An invitation that sets a password is how somebody without an account gets one, so it takes the
/// terms too; answering one with an account that signs in already, and setting a new password, do
/// not.
#[tokio::test]
async fn an_invitation_takes_the_terms_only_when_it_gives_somebody_an_account() {
    let (config, resend) = with_terms();
    let (app, router) = start(config);
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    set_up_mail(&mut admin).await;

    admin.post("/api/invitations", json!({ "name": "Nina Newcomer", "email": "nina@newco.dev" })).await;
    let token = mailed_token(&resend);
    let mut nina = Client::new(router.clone());

    for accept in [json!({}), json!({ "acceptTerms": false })] {
        let mut body = json!({ "token": token, "password": "long enough" });
        body.as_object_mut().unwrap().extend(accept.as_object().unwrap().clone());
        let (status, body) = answer_invitation(&mut nina, body).await;
        assert_eq!((status, &body["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("terms_not_accepted")), "{body}");
    }

    // The refusal left everything as it was: no password is set and the link still works.
    let sign_in = json!({ "email": "nina@newco.dev", "password": "long enough" });
    assert_eq!(nina.refused(Method::POST, "/api/login", Some(sign_in)).await, StatusCode::UNAUTHORIZED);
    // A link that is nobody's says so first.
    let (status, body) = answer_invitation(&mut nina, json!({ "token": "nothing", "password": "long enough" })).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::NOT_FOUND, &json!("no_invitation")), "{body}");

    let (status, body) = answer_invitation(&mut nina, json!({ "token": token, "password": "long enough", "acceptTerms": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(nina.get("/api/bootstrap").await["user"]["email"], "nina@newco.dev");
    let nina_id = body["user"]["id"].as_i64().unwrap();
    let recorded = terms_of(&mut admin, "nina@newco.dev").await;
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0]["version"], version("the terms in English", "the terms in Polish"));

    // A new password for an account that signs in already.
    admin.post(&format!("/api/users/{nina_id}/password-link"), json!({ "language": "en" })).await;
    let (status, body) = answer_invitation(&mut nina, json!({ "token": mailed_token(&resend), "password": "even longer" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(terms_of(&mut admin, "nina@newco.dev").await, recorded, "nobody asked for the terms, so nothing is recorded");

    // An invitation for somebody who has an account: here a newcomer who registered, in no
    // organization yet, and accepted the terms then.
    assert_eq!(register(&router, "203.0.113.30", "rita@newco.dev", Some(true)).await.status, StatusCode::OK);
    let mut rita = Client::new(router.clone());
    rita.post("/api/login", json!({ "email": "rita@newco.dev", "password": "long enough" })).await;
    let registered = terms_of(&mut admin, "rita@newco.dev").await;
    admin.post("/api/invitations", json!({ "name": "Rita", "email": "rita@newco.dev" })).await;
    let (status, body) = answer_invitation(&mut rita, json!({ "token": mailed_token(&resend) })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(accounts(&app), 3);
    assert_eq!(terms_of(&mut admin, "rita@newco.dev").await, registered);
}

/// A link to set a new password, asked for on the sign-in page: the letter goes out after the answer.
async fn reset_token(router: &Router, resend: &Resend, email: &str) -> String {
    let before = resend.count();
    Client::new(router.clone()).post("/api/password-reset", json!({ "email": email, "language": "en" })).await;

    for _ in 0..600 {
        if resend.count() > before {
            return mailed_token(resend);
        }

        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    panic!("no letter within 15 seconds");
}

/// Whoever registers with somebody else's address accepts nothing for its holder, who takes the account
/// through a link mailed there: they are asked for the terms, and the record is of their own answer.
#[tokio::test(flavor = "multi_thread")]
async fn the_holder_of_an_address_accepts_the_terms_a_stranger_accepted_on_it() {
    const STRANGERS: &str = "2026-01-01T00:00:00.000Z";
    let (config, resend) = with_terms();
    let (app, router) = start(config);
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    set_up_mail(&mut admin).await;
    let by_a_stranger = |email: &str| {
        let at = "UPDATE terms_acceptance SET accepted_at = ?2 WHERE user_id = (SELECT id FROM user WHERE email = ?1)";
        app.db.write(|tx| Ok(tx.execute("UPDATE user SET email_proven = 0 WHERE email = ?1", [email])? + tx.execute(at, [email, STRANGERS])?)).unwrap();
    };

    assert_eq!(register(&router, "203.0.113.60", "rita@newco.dev", Some(true)).await.status, StatusCode::OK);
    by_a_stranger("rita@newco.dev");
    let token = reset_token(&router, &resend, "rita@newco.dev").await;
    let mut rita = Client::new(router.clone());
    assert_eq!(rita.post("/api/invitations/offer", json!({ "token": token })).await["asksTerms"], true);

    let (status, body) = answer_invitation(&mut rita, json!({ "token": token, "password": "even longer" })).await;
    assert_eq!((status, &body["error"]["code"]), (StatusCode::BAD_REQUEST, &json!("terms_not_accepted")), "{body}");
    assert_eq!(terms_of(&mut admin, "rita@newco.dev").await[0]["acceptedAt"], STRANGERS, "nothing changed yet");

    let (status, body) = answer_invitation(&mut rita, json!({ "token": token, "password": "even longer", "acceptTerms": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let own = terms_of(&mut admin, "rita@newco.dev").await;
    assert_eq!(own.len(), 1, "{own:?}");
    assert_ne!(own[0]["acceptedAt"], STRANGERS);

    // The address is proven now, so the next new password asks for nothing and leaves the record alone.
    let token = reset_token(&router, &resend, "rita@newco.dev").await;
    assert_eq!(rita.post("/api/invitations/offer", json!({ "token": token })).await["asksTerms"], false);
    let (status, body) = answer_invitation(&mut rita, json!({ "token": token, "password": "longer still" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(terms_of(&mut admin, "rita@newco.dev").await, own);

    // The same through an invitation that sets the password.
    let invited = json!({ "name": "Nina Newcomer", "email": "nina@newco.dev" });
    admin.post("/api/invitations", invited.clone()).await;
    let answer = |token: String| json!({ "token": token, "password": "long enough", "acceptTerms": true });
    let (_, body) = answer_invitation(&mut Client::new(router.clone()), answer(mailed_token(&resend))).await;
    admin.delete(&format!("/api/users/{}/membership", body["user"]["id"])).await;
    by_a_stranger("nina@newco.dev");
    admin.post("/api/invitations", invited).await;
    let (status, body) = answer_invitation(&mut Client::new(router.clone()), answer(mailed_token(&resend))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let own = terms_of(&mut admin, "nina@newco.dev").await;
    assert_eq!(own.len(), 1, "{own:?}");
    assert_ne!(own[0]["acceptedAt"], STRANGERS);
}

#[tokio::test]
async fn registering_records_the_terms_and_the_time_and_an_address_that_is_taken_records_nothing() {
    for mail in [false, true] {
        let (config, _resend) = with_terms();
        let (_, router) = start(config);
        let mut admin = Client::new(router.clone());
        admin.setup(false).await;

        if mail {
            set_up_mail(&mut admin).await;
        }

        let before = now_iso();
        assert_eq!(register(&router, "203.0.113.40", "nina@newco.dev", Some(true)).await.status, StatusCode::OK);
        let after = now_iso();
        let recorded = terms_of(&mut admin, "nina@newco.dev").await;
        assert_eq!(recorded.len(), 1, "{recorded:?}, mail: {mail}");
        assert_eq!(recorded[0]["version"], version("the terms in English", "the terms in Polish"));
        let at = recorded[0]["acceptedAt"].as_str().unwrap();
        assert!(before.as_str() <= at && at <= after.as_str(), "{before} <= {at} <= {after}");

        // The administrator, who set the instance up, was asked for no terms; whoever types their
        // address into the form accepts nothing for them.
        let answer = register(&router, "203.0.113.40", "admin@example.com", Some(true)).await;
        assert_eq!(answer.status, if mail { StatusCode::OK } else { StatusCode::CONFLICT }, "{}", answer.text());
        assert_eq!(accepted(&mut admin, "admin@example.com").await, Vec::<String>::new(), "mail: {mail}");
    }
}

/// One instance, started with no terms, then with some, then with others in Polish alone: what
/// somebody accepted stays with the text they accepted, which is on the disk no more.
#[tokio::test]
async fn new_terms_add_a_record_and_the_old_one_stays_with_its_text() {
    let (config, resend) = with_terms();
    let started_with = |legal: LegalTexts| start(Config { legal, ..config.clone() }).1;
    let mut admin = Client::new(started_with(LegalTexts::default()));
    admin.setup(false).await;
    set_up_mail(&mut admin).await;
    assert_eq!(register(&admin.router, "203.0.113.50", "olga@newco.dev", None).await.status, StatusCode::OK);

    let invited = json!({ "name": "Nina Newcomer", "email": "nina@newco.dev" });
    let (first, second) = (version("the terms in English", "the terms in Polish"), version("the terms in English", "other terms in Polish"));

    admin.router = started_with(config.legal.clone());
    assert_eq!(accepted(&mut admin, "olga@newco.dev").await, Vec::<String>::new(), "an account from before the terms");
    admin.post("/api/invitations", invited.clone()).await;
    let answer = json!({ "token": mailed_token(&resend), "password": "long enough", "acceptTerms": true });
    let (status, body) = answer_invitation(&mut Client::new(admin.router.clone()), answer).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recorded = terms_of(&mut admin, "nina@newco.dev").await;
    assert_eq!(accepted(&mut admin, "nina@newco.dev").await, [first.clone()]);

    // Somebody who left their only organization and is invited again sets a password anew, and
    // accepts the terms there are by then.
    admin.delete(&format!("/api/users/{}/membership", body["user"]["id"])).await;
    let mut texts = ALL;
    texts[2].1 = "other terms in Polish";
    admin.router = started_with(LegalTexts::read(&folder(&texts)).unwrap());
    admin.post("/api/invitations", invited).await;
    let answer = json!({ "token": mailed_token(&resend), "password": "long enough", "acceptTerms": true });
    let (status, body) = answer_invitation(&mut Client::new(admin.router.clone()), answer).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(accepted(&mut admin, "nina@newco.dev").await, [second.clone(), first.clone()]);
    assert_eq!(terms_of(&mut admin, "nina@newco.dev").await[1], recorded[0]);
    assert_eq!(accepted(&mut admin, "olga@newco.dev").await, Vec::<String>::new());

    for (version, english, polish) in [(&first, "the terms in English", "the terms in Polish"), (&second, "the terms in English", "other terms in Polish")] {
        assert_eq!(admin.get(&format!("/api/admin/terms/{version}/en")).await, english);
        assert_eq!(admin.get(&format!("/api/admin/terms/{version}/pl")).await, polish);
    }
}

#[tokio::test]
async fn the_text_of_a_version_is_a_page_for_the_administrator_alone() {
    let (config, _resend) = with_terms();
    let (_, router) = start(config);
    let mut admin = Client::new(router.clone());
    admin.setup(false).await;
    assert_eq!(register(&router, "203.0.113.60", "nina@newco.dev", Some(true)).await.status, StatusCode::OK);
    let versions = format!("/api/admin/terms/{}", version("the terms in English", "the terms in Polish"));
    let page = format!("{versions}/pl");

    let request = Request::builder().uri(&page).header(header::COOKIE, admin.cookie.clone().unwrap());
    let answer = send(&router, request.body(Body::empty()).unwrap()).await;
    assert_eq!((answer.status, answer.text(), answer.header(header::CONTENT_TYPE)), (StatusCode::OK, "the terms in Polish", "text/html; charset=utf-8"));
    assert!(answer.header(header::CONTENT_SECURITY_POLICY).starts_with("default-src 'none'; "));

    // Neither a version nobody accepted nor a language there is no text in.
    for missing in ["/api/admin/terms/nothing/pl", &format!("{versions}/de")] {
        assert_eq!(admin.refused(Method::GET, missing, None).await, StatusCode::NOT_FOUND, "{missing}");
    }

    let (mut mia, _) = admin.member("Mia Member", "mia@newco.dev").await;
    let token = admin.post("/api/me/tokens", json!({ "name": "script" })).await["token"].as_str().unwrap().to_string();
    let mut script = Client { bearer: Some(token), ..Client::new(router.clone()) };
    assert_eq!(mia.refused(Method::GET, &page, None).await, StatusCode::FORBIDDEN);
    assert_eq!(script.refused(Method::GET, &page, None).await, StatusCode::FORBIDDEN);
    assert_eq!(Client::new(router).refused(Method::GET, &page, None).await, StatusCode::UNAUTHORIZED);
}
