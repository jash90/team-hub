//! The page about team-hub at `/`: who sees it, and who sees the application instead.

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use common::resend::Resend;
use common::Client;
use http_body_util::BodyExt;
use hub_app::config::{landing_page, LandingPage};
use hub_app::{App, Config};
use hub_server::build_router;
use serde_json::{json, Value};
use tower::ServiceExt;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An instance with a built interface and a landing page of one line each, so that a test
/// can tell which of them it was given.
fn instance(landing: bool) -> (Router, PathBuf) {
    instance_with(if landing { LandingPage::Always } else { LandingPage::Never }, false)
}

/// The same, with what the operator says of the page, and registration open or not.
fn instance_with(landing: LandingPage, registration: bool) -> (Router, PathBuf) {
    let (config, root) = config(landing, registration);

    (start(config), root)
}

fn start(config: Config) -> Router {
    build_router(App::new(config, Vec::new()).expect("the test application starts"))
}

fn config(landing: LandingPage, registration: bool) -> (Config, PathBuf) {
    let root = std::env::temp_dir().join(format!("team-hub-landing-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&root);

    let web = root.join("web");
    let page = root.join("landing");

    std::fs::create_dir_all(web.join("assets")).unwrap();
    std::fs::create_dir_all(page.join("pl")).unwrap();
    std::fs::create_dir_all(page.join("landing-assets").join("img")).unwrap();
    std::fs::write(web.join("index.html"), "the application").unwrap();
    std::fs::write(page.join("index.html"), "the page in English").unwrap();
    std::fs::write(page.join("pl").join("index.html"), "the page in Polish").unwrap();
    std::fs::write(page.join("robots.txt"), "User-agent: *").unwrap();
    std::fs::write(page.join("landing-assets").join("site.css"), "body {}").unwrap();
    std::fs::write(page.join("landing-assets").join("img").join("board.webp"), "a picture").unwrap();

    let mut config = Config::for_tests(root.join("data"));
    config.web_dir = web;
    config.landing = landing;
    config.landing_dir = page;
    config.registration = registration;

    (config, root)
}

struct Page {
    status: StatusCode,
    body: String,
    cache: String,
    vary: String,
    policy: bool,
    location: String,
}

async fn open(client: &Client, path: &str) -> Page {
    let mut request = Request::builder().method(Method::GET).uri(path);

    if let Some(cookie) = &client.cookie {
        request = request.header(header::COOKIE, cookie);
    }

    let response = client.router.clone().oneshot(request.body(Body::empty()).unwrap()).await.expect("the router answers");
    let text = |name: header::HeaderName| response.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();

    Page {
        status: response.status(),
        cache: text(header::CACHE_CONTROL),
        vary: text(header::VARY),
        policy: response.headers().contains_key(header::CONTENT_SECURITY_POLICY),
        location: text(header::LOCATION),
        body: String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap(),
    }
}

async fn set_up(client: &mut Client) {
    let (status, _) = client
        .send(Method::POST, "/api/setup", Some(json!({ "name": "Ada", "email": "ada@example.com", "password": "correct horse battery" })))
        .await;

    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn an_account_in_no_organization_yet_sees_the_application() {
    let (router, _) = instance_with(LandingPage::Always, true);
    set_up(&mut Client::new(router.clone())).await;
    let mut newcomer = Client::new(router.clone());
    let (status, body) =
        newcomer.send(Method::POST, "/api/register", Some(json!({ "name": "Nina", "email": "nina@newco.dev", "password": "long enough" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Signed in, though to no organization: the application shows the way into one.
    assert_eq!(open(&newcomer, "/").await.body, "the application");
}

#[tokio::test]
async fn a_visitor_sees_the_page_and_somebody_signed_in_sees_the_application() {
    let (router, _) = instance(true);
    let mut owner = Client::new(router.clone());

    // Nobody has set the instance up: whoever opens it is its owner, and gets the setup form.
    let fresh = open(&owner, "/").await;
    assert_eq!((fresh.status, fresh.body.as_str()), (StatusCode::OK, "the application"));

    set_up(&mut owner).await;

    let signed_in = open(&owner, "/").await;
    assert_eq!(signed_in.body, "the application");
    assert_eq!(signed_in.cache, "no-store");
    assert!(!signed_in.policy, "the page's policy would stop the application's own scripts");

    let visitor = open(&Client::new(router.clone()), "/").await;
    assert_eq!((visitor.status, visitor.body.as_str()), (StatusCode::OK, "the page in English"));
    // A browser that kept it would show it to the same person after they sign in.
    assert_eq!(visitor.cache, "no-store");
    assert!(visitor.policy);

    // A cookie that is no session is a visitor's.
    let mut stale = Client::new(router.clone());
    stale.cookie = Some("th_session=nothing".to_string());
    assert_eq!(open(&stale, "/").await.body, "the page in English");

    // Signing out makes a visitor of the owner again.
    let (status, _) = owner.send(Method::POST, "/api/logout", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open(&owner, "/").await.body, "the page in English");

    // The sign-in the page links to, and every other address, is the application's.
    assert_eq!(open(&Client::new(router.clone()), "/login").await.body, "the application");
    assert_eq!(open(&Client::new(router), "/forgot").await.body, "the application", "linked from mail");
}

#[tokio::test]
async fn the_polish_page_its_files_and_robots_are_for_anyone() {
    let (router, _) = instance(true);
    let mut owner = Client::new(router.clone());
    set_up(&mut owner).await;

    for client in [&owner, &Client::new(router.clone())] {
        let polish = open(client, "/pl/").await;
        assert_eq!((polish.status, polish.body.as_str()), (StatusCode::OK, "the page in Polish"));
        assert!(polish.policy);

        let bare = open(client, "/pl").await;
        assert_eq!((bare.status, bare.location.as_str()), (StatusCode::PERMANENT_REDIRECT, "/pl/"));

        assert_eq!(open(client, "/robots.txt").await.body, "User-agent: *");

        let picture = open(client, "/landing-assets/img/board.webp").await;
        assert_eq!((picture.status, picture.body.as_str()), (StatusCode::OK, "a picture"));
        assert_eq!(picture.cache, "public, max-age=31536000, immutable");

        assert_eq!(open(client, "/landing-assets/site.css?v=3").await.cache, "public, max-age=31536000, immutable");
        assert_eq!(open(client, "/landing-assets/site.css").await.cache, "public, max-age=3600");

        // A file the page does not have is missing, not the application.
        assert_eq!(open(client, "/landing-assets/img/none.webp").await.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn an_instance_without_the_page_shows_the_sign_in_right_away() {
    // Switched on, or following registration, but the folder is not there: the same as switched off.
    let without_folder = |landing| {
        let (config, root) = config(landing, true);
        std::fs::remove_dir_all(root.join("landing")).unwrap();

        (start(config), root)
    };

    for (router, root) in [instance(false), without_folder(LandingPage::Always), without_folder(LandingPage::WhileRegistrationOpen)] {
        let mut owner = Client::new(router.clone());
        assert_eq!(owner.get("/api/bootstrap").await["landingShown"], false, "the setup form promises no page");
        set_up(&mut owner).await;

        let visitor = Client::new(router);

        assert_eq!(open(&visitor, "/").await.body, "the application", "{}", root.display());
        // No page in Polish either: the address is the application's, like any other.
        assert_eq!(open(&visitor, "/pl/").await.body, "the application");
    }
}

/// What `/` and `/pl/` answer `client`: the two bodies, once what goes with each is checked.
async fn fronts(client: &Client) -> [String; 2] {
    let (front, polish) = (open(client, "/").await, open(client, "/pl/").await);

    for page in [&front, &polish] {
        assert_eq!(page.status, StatusCode::OK);
        assert_eq!(page.policy, page.body != "the application", "only the page has a policy of its own: {}", page.body);
    }

    // `/` depends on who asks and is never kept. The page in Polish is kept for a while by anybody,
    // and the application in its place never without asking, or it would hide the page once it shows.
    assert_eq!(front.cache, "no-store");
    assert!(front.vary.contains("cookie"), "{}", front.vary);
    assert_eq!(polish.cache, if polish.body == "the application" { "no-cache" } else { "public, max-age=300, must-revalidate" });
    assert!(!polish.vary.contains("cookie"), "what everybody is given depends on nobody");

    [front.body, polish.body]
}

const PAGE: [&str; 2] = ["the page in English", "the page in Polish"];
const APPLICATION: [&str; 2] = ["the application", "the application"];

/// The three things the operator can say in `TEAM_HUB_LANDING`, on an instance that takes new accounts
/// and on one that does not.
#[tokio::test]
async fn the_page_shows_while_anybody_may_register_unless_the_operator_says_always_or_never() {
    for (word, registration, expected) in [
        (None, true, PAGE),
        (None, false, APPLICATION),
        (Some("on"), true, PAGE),
        (Some("on"), false, PAGE),
        (Some("off"), true, APPLICATION),
        (Some("off"), false, APPLICATION),
    ] {
        let (router, _) = instance_with(landing_page(word).unwrap(), registration);
        let mut visitor = Client::new(router.clone());

        // Nobody has set the instance up: its setup form is at both addresses, whatever the operator says.
        // The form says what a visitor will see, so it is told where registration has no say in that.
        assert_eq!([open(&visitor, "/").await.body, open(&visitor, "/pl/").await.body], APPLICATION, "{word:?}, registration: {registration}");
        assert_eq!(visitor.get("/api/bootstrap").await["landingShown"], json!(word.map(|word| word == "on")), "{word:?}");

        set_up(&mut Client::new(router)).await;
        assert!(visitor.get("/api/bootstrap").await["landingShown"].is_null(), "only the setup form asks");

        assert_eq!([open(&visitor, "/").await.body, open(&visitor, "/pl/").await.body], expected, "{word:?}, registration: {registration}");
    }
}

#[test]
fn the_server_does_not_start_with_another_word_for_when_the_page_shows() {
    let (config, _) = config(LandingPage::Never, false);
    let output = Command::new(env!("CARGO_BIN_EXE_team-hub"))
        .env_clear()
        .env("TEAM_HUB_DATA_DIR", config.data_dir)
        .env("TEAM_HUB_LANDING", "enabled")
        // Nobody's address on this machine: the server never stays up, whatever it makes of the word.
        .env("TEAM_HUB_BIND", "203.0.113.1")
        .output()
        .expect("the server runs");
    let said = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(said.contains("TEAM_HUB_LANDING has to be on or off, not \"enabled\""), "{said}");
}

#[tokio::test]
async fn opening_and_closing_registration_shows_and_hides_the_page_without_a_restart() {
    let (router, _) = instance_with(LandingPage::WhileRegistrationOpen, false);
    let mut owner = Client::new(router.clone());
    let visitor = Client::new(router);
    set_up(&mut owner).await;
    assert_eq!(fronts(&visitor).await, APPLICATION);

    // `null` gives registration back what the environment says, which is closed here.
    for (registration, expected) in [(json!(true), PAGE), (json!(false), APPLICATION), (json!(true), PAGE), (json!(null), APPLICATION)] {
        owner.put("/api/admin/limits", json!({ "registration": registration })).await;

        assert_eq!(fronts(&visitor).await, expected, "registration: {registration}");
        // Whoever is signed in has the application at `/`, and in Polish what everybody has.
        assert_eq!(fronts(&owner).await, ["the application", expected[1]], "registration: {registration}");

        // The page's files stay: somebody may have opened it just before it went.
        assert_eq!(open(&visitor, "/landing-assets/img/board.webp").await.body, "a picture");
        assert_eq!(open(&visitor, "/robots.txt").await.body, "User-agent: *");
    }
}

/// The page as somebody signed out gets it, in English and in Polish, on an instance that shows it
/// always, with registration open and then closed in Settings, without a restart (TEAM-174).
async fn pages_open_and_closed(config: Config) -> [[String; 2]; 2] {
    let router = start(config);
    let mut owner = Client::new(router.clone());
    let visitor = Client::new(router);
    set_up(&mut owner).await;
    owner.put("/api/admin/limits", json!({ "registration": true })).await;
    let open = fronts(&visitor).await;
    owner.put("/api/admin/limits", json!({ "registration": false })).await;

    [open, fronts(&visitor).await]
}

#[tokio::test]
async fn the_page_offers_an_account_only_while_one_can_be_made() {
    for (html, open, closed) in [
        // Every part between the marks, and nothing around it.
        (
            "a <!-- if registration --><a href=\"/register\">Załóż konto</a><!-- end registration --> b\n<!-- if registration -->c<!-- end registration --> d",
            "a <a href=\"/register\">Załóż konto</a> b\nc d",
            "a  b\n d",
        ),
        // A mark without its pair changes nothing, whichever comes first and whatever follows it.
        ("a <!-- if registration --> b", "a <!-- if registration --> b", "a <!-- if registration --> b"),
        ("a <!-- end registration --> b", "a <!-- end registration --> b", "a <!-- end registration --> b"),
        ("<!-- if registration -->a<!-- end registration --> <!-- if registration --> b", "a <!-- if registration --> b", " <!-- if registration --> b"),
        ("<!-- if registration -->a <!-- if registration -->b<!-- end registration --> c", "<!-- if registration -->a b c", "<!-- if registration -->a  c"),
        ("a <!-- end registration --> <!-- if registration -->b<!-- end registration --> c", "a <!-- end registration --> b c", "a <!-- end registration -->  c"),
    ] {
        let (config, root) = config(LandingPage::Always, false);
        std::fs::write(root.join("landing").join("index.html"), html).unwrap();
        std::fs::write(root.join("landing").join("pl").join("index.html"), html).unwrap();

        // `fronts` checks that the Polish page is kept for a while by anybody in either state, and `/` by nobody.
        assert_eq!(pages_open_and_closed(config).await, [[open, open], [closed, closed]], "{html}");
    }
}

/// The pages of the repository themselves: in the header and among the first actions, an account of
/// the instance that shows them, in both languages.
#[tokio::test]
async fn the_repositorys_own_pages_offer_an_account_in_two_places() {
    let (mut config, _) = config(LandingPage::Always, false);
    config.landing_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../landing");

    for (pages, offers) in pages_open_and_closed(config).await.into_iter().zip([2, 0]) {
        for page in pages {
            assert!(page.trim_end().ends_with("</html>"));
            assert_eq!(page.matches("href=\"/register\"").count(), offers);
            assert_eq!(page.matches("registration -->").count(), 0, "a mark is left in the page");
            assert_eq!(page.matches("href=\"/login\"").count(), 2, "signing in is always there");
        }
    }
}

/// One program for both ways of running it (TEAM-170), told apart by one answer at the first setup
/// (TEAM-187): an instance open to strangers, and a company's own. Nothing is said of the page, and
/// each environment says the opposite of the answer.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_instance_welcomes_strangers_and_a_companys_own_opens_on_its_sign_in() {
    let answers = |organization: &str, open: bool| {
        json!({ "name": "Ada", "email": "ada@example.com", "password": "correct horse battery", "organization": organization, "openToOthers": open })
    };
    let (open_config, _) = config(LandingPage::WhileRegistrationOpen, false);
    let open_to_all = start(open_config);
    Client::new(open_to_all.clone()).post("/api/setup", answers("Ada and friends", true)).await;

    let mut stranger = Client::new(open_to_all);
    assert_eq!(fronts(&stranger).await, PAGE);
    assert_eq!(stranger.get("/api/bootstrap").await["registrationOpen"], true);
    stranger.post("/api/register", json!({ "name": "Nina", "email": "nina@newco.dev", "password": "long enough" })).await;
    stranger.post("/api/orgs", json!({ "name": "NewCo" })).await;
    let bootstrap = stranger.get("/api/bootstrap").await;
    assert_eq!((&bootstrap["org"]["name"], &bootstrap["user"]["name"]), (&json!("NewCo"), &json!("Nina")), "{bootstrap}");
    assert_eq!(open(&stranger, "/").await.body, "the application");

    let (resend, url) = Resend::start();
    let (mut company_config, _) = config(LandingPage::WhileRegistrationOpen, true);
    company_config.resend_url = url;
    company_config.base_url = "https://hub.example/".to_string();
    let company = start(company_config);
    let mut owner = Client::new(company.clone());
    owner.post("/api/setup", answers("The company", false)).await;

    let mut guest = Client::new(company);
    assert_eq!(fronts(&guest).await, APPLICATION);
    assert_eq!(guest.get("/api/bootstrap").await["registrationOpen"], false);
    let account = json!({ "name": "Nina", "email": "nina@newco.dev", "password": "long enough" });
    assert_eq!(guest.refused(Method::POST, "/api/register", Some(account)).await, StatusCode::FORBIDDEN);

    // Its people come in through an invitation, whose link is the application's.
    owner.put("/api/admin/mail", json!({ "apiKey": "re_secret_1234", "from": "TeamHub <hello@company.dev>" })).await;
    owner.post("/api/invitations", json!({ "name": "Anna", "email": "anna@company.dev" })).await;
    let mail = resend.last()["text"].as_str().unwrap().to_string();
    let token = mail.split("https://hub.example/invite#").nth(1).unwrap().lines().next().unwrap();
    assert_eq!(open(&guest, "/invite").await.body, "the application");
    guest.post("/api/invitations/accept", json!({ "token": token, "password": "long enough" })).await;
    let bootstrap = guest.get("/api/bootstrap").await;
    assert_eq!((&bootstrap["org"]["name"], &bootstrap["user"]["name"]), (&json!("The company"), &json!("Anna")), "{bootstrap}");
    assert_eq!(open(&guest, "/").await.body, "the application");

    // Another organization is founded by the administrator alone.
    let another = json!({ "name": "Marketing" });
    assert_eq!(guest.refused(Method::POST, "/api/orgs", Some(another.clone())).await, StatusCode::FORBIDDEN);
    owner.post("/api/orgs", another).await;
    assert_eq!(owner.get("/api/bootstrap").await["orgs"].as_array().unwrap().len(), 2);
}

/// The application's page is checked with the server on every load, so that a browser never shows
/// the version before a deploy (TEAM-112); its built files are named by their content and kept.
#[tokio::test]
async fn the_applications_page_is_revalidated_every_time_and_its_built_files_are_kept_for_good() {
    for landing in [false, true] {
        let (router, root) = instance(landing);
        std::fs::write(root.join("web").join("assets").join("index-AbC123.js"), "console.log(1)").unwrap();
        std::fs::write(root.join("web").join("favicon.svg"), "<svg/>").unwrap();
        let mut owner = Client::new(router.clone());
        set_up(&mut owner).await;

        // An address of the application, which the server answers with its page.
        let issue = open(&owner, "/issue/WEB-1").await;
        assert_eq!((issue.status, issue.body.as_str(), issue.cache.as_str()), (StatusCode::OK, "the application", "no-cache"), "landing: {landing}");
        assert_eq!(open(&owner, "/index.html").await.cache, "no-cache", "landing: {landing}");

        let built = open(&owner, "/assets/index-AbC123.js").await;
        assert_eq!((built.status, built.cache.as_str()), (StatusCode::OK, "public, max-age=31536000, immutable"), "landing: {landing}");

        // A file not named by its content is checked again too.
        assert_eq!(open(&owner, "/favicon.svg").await.cache, "no-cache", "landing: {landing}");
        // A built file that is not there is a 404, not the page under its name.
        let missing = open(&owner, "/assets/index-gone.js").await;
        assert_eq!((missing.status, missing.cache.as_str()), (StatusCode::NOT_FOUND, ""), "landing: {landing}");

        // Asked again with the date the browser kept: a 304 with the same rule, and still a 404
        // for a built file that is not there.
        for (path, status, cache) in [
            ("/issue/WEB-1", StatusCode::NOT_MODIFIED, "no-cache"),
            ("/assets/index-AbC123.js", StatusCode::NOT_MODIFIED, "public, max-age=31536000, immutable"),
            ("/assets/index-gone.js", StatusCode::NOT_FOUND, ""),
        ] {
            let again = revalidate(&owner, path).await;
            assert_eq!((again.0, again.1.as_str()), (status, cache), "{path}, landing: {landing}");
        }

        if !landing {
            assert_eq!(open(&owner, "/").await.cache, "no-cache", "the application at the root");
        }
    }

    // `/` for somebody signed in stays `no-store`: what it answers depends on the session.
    let (router, _) = instance(true);
    let mut owner = Client::new(router);
    set_up(&mut owner).await;
    assert_eq!(open(&owner, "/").await.cache, "no-store");
}

/// A browser that kept the page with its date would be told `304` by a server gone back to an older
/// version, whose file is older, and would keep the newer page however often it is loaded (TEAM-195).
#[tokio::test(flavor = "multi_thread")]
async fn the_applications_page_is_sent_without_a_date_and_its_built_files_with_one() {
    let (router, root) = instance(false);
    std::fs::write(root.join("web").join("assets").join("index-AbC123.js"), "console.log(1)").unwrap();

    for (path, dated) in [("/issue/WEB-1", false), ("/index.html", false), ("/", false), ("/assets/index-AbC123.js", true)] {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let response = router.clone().oneshot(request).await.expect("the router answers");
        assert_eq!((response.status(), response.headers().contains_key(header::LAST_MODIFIED)), (StatusCode::OK, dated), "{path}");
    }
}

/// The bootstrap names the build its page names, read anew each time, so that a tab loaded from
/// another one can say so (TEAM-195).
#[tokio::test(flavor = "multi_thread")]
async fn the_bootstrap_says_which_build_of_the_interface_is_served() {
    let (router, root) = instance(false);
    let page = root.join("web").join("index.html");
    let mut client = Client::new(router);
    let build = |answer: Value| answer.get("webBuild").cloned();

    assert_eq!(build(client.get("/api/bootstrap").await), None, "a page that names none");

    for id in ["0a1b2c", "3d4e5f"] {
        std::fs::write(&page, format!(r#"<!doctype html><head><title>TeamHub</title><meta name="team-hub-build" content="{id}"></head>"#)).unwrap();
        assert_eq!(build(client.get("/api/bootstrap").await), Some(json!(id)));
    }

    std::fs::remove_file(page).unwrap();
    assert_eq!(build(client.get("/api/bootstrap").await), None, "a server without the built interface");
}

/// The status and `Cache-Control` of `path` asked for with `If-Modified-Since` a day from now, as
/// a browser does with what it kept.
async fn revalidate(client: &Client, path: &str) -> (StatusCode, String) {
    let since = httpdate(std::time::SystemTime::now() + std::time::Duration::from_secs(86_400));
    let mut request = Request::builder().method(Method::GET).uri(path).header(header::IF_MODIFIED_SINCE, since);

    if let Some(cookie) = &client.cookie {
        request = request.header(header::COOKIE, cookie);
    }

    let response = client.router.clone().oneshot(request.body(Body::empty()).unwrap()).await.expect("the router answers");
    let cache = response.headers().get(header::CACHE_CONTROL).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();

    (response.status(), cache)
}

/// An HTTP date (RFC 9110, IMF-fixdate).
fn httpdate(time: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(time).format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}
