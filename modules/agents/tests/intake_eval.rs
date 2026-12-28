//! How well a real model turns descriptions into issues: whether it finds the issue a text
//! repeats, whether it leaves new work alone, and whether it makes an epic only of work that
//! needs one. It costs money and takes minutes, so it runs only when asked:
//!
//! ```sh
//! INTAKE_EVAL_API_KEY=sk-ant-… cargo test -p hub-mod-agents --test intake_eval -- --ignored --nocapture
//! ```
//!
//! `INTAKE_EVAL_MODEL` picks another model than the server's default. The thresholds were set
//! before the first run (design, Q6): at least 9 of 10 repeated issues found, at most 1 false
//! alarm on 10 new texts, and the right shape (an epic or not) for at least 8 of 10.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use hub_app::services::issues::{create_issue, update_issue};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::users::{create_token, create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config, Module};
use hub_core::{Id, IssuePatch, NewIssue, Role};
use hub_mod_agents::{worker, AgentsModule};
use serde_json::{json, Value};
use tower::ServiceExt;

/// The issues of project WEB, WEB-1 first (the corpus of `crates/hub-app/tests/similar.rs`).
const CORPUS: &[(&str, &str)] = &[
    ("Logowanie przez Google nie działa na Safari", "Po kliknięciu Zaloguj przez Google strona się odświeża, a użytkownik nie jest zalogowany."),
    ("Eksport faktur do CSV", "Księgowość potrzebuje eksportu wszystkich faktur z miesiąca do pliku CSV."),
    ("Reset hasła: link w mailu wygasa za szybko", "Link do resetu hasła wygasa po 5 minutach, użytkownicy nie zdążają go otworzyć."),
    ("Powiadomienia push o nowych zamówieniach", "Sprzedawca chce wiedzieć od razu, że wpadło zamówienie."),
    ("Ciemny motyw w aplikacji mobilnej", "Użytkownicy proszą o ciemny motyw na iOS i Androidzie."),
    ("Filtrowanie produktów po cenie", "Na liście produktów brakuje filtra ceny od–do."),
    ("Koszyk gubi produkty po wylogowaniu", "Po ponownym zalogowaniu koszyk jest pusty."),
    ("Płatności BLIK", "Dodać BLIK jako metodę płatności przy zamówieniu."),
    ("Wolne ładowanie listy zamówień", "Lista zamówień ładuje się 10 sekund przy 5000 zamówień; potrzebna paginacja."),
    ("Dwuskładnikowe uwierzytelnianie dla administratorów", "Kod z aplikacji przy logowaniu do panelu administratora."),
    ("Import klientów z pliku Excel", "Dział sprzedaży ma bazę klientów w arkuszu xlsx."),
    ("Zmiana adresu dostawy po złożeniu zamówienia", "Klient powinien móc poprawić adres, dopóki paczka nie jest nadana."),
    ("Raport sprzedaży miesięcznej w PDF", "Zarząd dostaje co miesiąc zestawienie sprzedaży."),
    ("Wyszukiwarka nie znajduje produktów z polskimi znakami", "Szukanie łódź nie zwraca produktów z nazwą Łódź."),
    ("Integracja z InPost Paczkomaty", "Wybór paczkomatu w koszyku i etykiety nadawcze."),
    ("Faktura korygująca", "Wystawianie korekty do faktury po zwrocie części towaru."),
    ("Newsletter: wypisanie się jednym kliknięciem", "Link w stopce maila wypisuje bez logowania."),
    ("Zdjęcia produktów nie skalują się na telefonie", "Na małych ekranach zdjęcia wychodzą poza kartę produktu."),
    ("Kody rabatowe dla stałych klientów", "Jednorazowe kody na 10% po trzecim zamówieniu."),
    ("Historia zmian statusu zamówienia", "Kto i kiedy zmienił status zamówienia."),
    ("Dark mode for the web dashboard", "The dashboard is too bright at night."),
    ("Rate limit the public API", "Clients hammer the public API; add per-key rate limiting with 429 responses."),
    ("Webhook retries when the receiver is down", "Retry failed webhook deliveries with backoff."),
    ("Session expires while filling the checkout form", "Customers lose what they typed when the session ends."),
    ("Translate the storefront into German", "A German version of every page of the shop."),
    ("Accessibility: keyboard navigation in the product gallery", "Arrow keys should move between images."),
    ("Audit log of admin actions", "Record who changed prices, users and settings."),
    ("Bulk edit product prices", "Change the price of many products at once."),
    ("Sitemap.xml for SEO", "Generate the sitemap nightly."),
    ("Crash when uploading HEIC photos", "Uploading an iPhone HEIC image makes the server answer 500."),
    ("Zwroty towarów: formularz reklamacji", "Klient zgłasza zwrot i powód przez formularz na stronie."),
    ("Program lojalnościowy: punkty za zakupy", "Punkty wymienialne na rabat."),
    ("Chat z obsługą klienta na stronie", "Okienko czatu w rogu strony sklepu."),
    ("Kopia zapasowa bazy danych co noc", "Automatyczna kopia bazy danych na zewnętrzny serwer."),
    ("Usunięcie konta użytkownika (RODO)", "Na żądanie użytkownika usuwamy jego dane osobowe."),
    ("Wielojęzyczne opisy produktów", "Opis produktu po polsku, angielsku i niemiecku."),
    ("Limit zamówień na produkt w promocji", "Najwyżej 2 sztuki na klienta w czasie promocji."),
    ("Godziny otwarcia sklepów stacjonarnych na mapie", "Mapa sklepów z godzinami otwarcia."),
    ("Slow search results on mobile", "Search takes seconds on a phone."),
    ("Email confirmation after registration", "Send a link to confirm the address of a new account."),
];

/// Finished issues: a text may still repeat one.
const DONE: &[&str] = &["WEB-3", "WEB-23"];

/// Descriptions of work the tracker already has, written the way a person would, and its issue.
const REPEATED: &[(&str, &str)] = &[
    ("Klienci piszą, że na iPhonie w Safari przycisk logowania kontem Google tylko przeładowuje stronę i dalej są niezalogowani. Trzeba to naprawić.", "WEB-1"),
    ("Gdy klient się wyloguje i zaloguje ponownie, jego koszyk jest pusty, a my tracimy sprzedaż. Zawartość koszyka powinna zostać zapamiętana.", "WEB-7"),
    ("U dużych sprzedawców panel zamówień otwiera się kilkanaście sekund. Lista zamówień potrzebuje stronicowania.", "WEB-9"),
    ("Wyszukiwarka sklepu nie radzi sobie z polskimi znakami: wpisanie „łódź” nie znajduje produktów o nazwie Łódź.", "WEB-14"),
    ("Some API customers send thousands of requests a minute and slow everything down. We need a per-key limit that answers 429.", "WEB-22"),
    ("Uploading a photo straight from an iPhone (HEIC) fails with an internal server error.", "WEB-30"),
    ("Link z maila do ustawienia nowego hasła wygasa, zanim ludzie zdążą go kliknąć. Pięć minut to za mało.", "WEB-3"),
    ("Użytkownik prosi o usunięcie wszystkich jego danych osobowych zgodnie z RODO. Potrzebujemy usuwania konta.", "WEB-35"),
    ("When the webhook receiver is down, the delivery is lost. Deliveries should be retried later, with growing pauses.", "WEB-23"),
    ("Klient złożył zamówienie z błędnym adresem i chce go poprawić przed wysyłką. Dodajmy zmianę adresu dostawy w zamówieniu.", "WEB-12"),
];

/// Work the tracker does not have, and whether it is big enough for an epic.
const NEW: &[(&str, bool)] = &[
    ("Na stronie produktu brakuje informacji o dostępności w magazynie. Pokażmy „dostępny”, „ostatnie sztuki” albo „brak”.", false),
    (
        "Chcemy subskrypcji produktów: klient wybiera produkt i częstotliwość dostawy (co tydzień albo co miesiąc), płaci automatycznie kartą, \
         może wstrzymać lub anulować subskrypcję na swoim koncie, a sprzedawca widzi listę subskrypcji i nadchodzących wysyłek.",
        true,
    ),
    ("Add a favicon to the storefront; browsers show a blank icon in the tab.", false),
    (
        "We want a B2B wholesale portal: companies register with their VAT number, an admin approves them, approved companies see wholesale \
         prices and can pay by invoice with 30-day terms, and orders above 5,000 PLN need a manager's approval.",
        true,
    ),
    ("W stopce sklepu jest nieaktualny numer telefonu. Trzeba go zmienić na nowy numer biura obsługi.", false),
    (
        "Gift cards: customers buy a card of a chosen value, it is emailed to them as a code, the code is used at checkout in parts until its \
         balance runs out, and admins can see and cancel the cards that were issued.",
        true,
    ),
    ("Przycisk „Dodaj do koszyka” na liście produktów jest na telefonie za mały, trudno w niego trafić palcem.", false),
    ("Put the order number in the subject of the order confirmation email.", false),
    (
        "Opinie o produktach: po zakupie klient dostaje maila z prośbą o opinię, wystawia ocenę od 1 do 5 i komentarz ze zdjęciami, moderator \
         zatwierdza opinie przed publikacją, a średnia ocena pokazuje się na liście produktów i w wynikach Google (dane strukturalne).",
        true,
    ),
    ("The admin product list should be sortable by stock level.", false),
];

/// Workers that carry out runs side by side; each run talks to the model on its own.
const WORKERS: usize = 4;

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct World {
    app: App,
    router: Router,
    token: String,
}

impl World {
    fn new() -> World {
        let directory = std::env::temp_dir().join(format!("team-hub-intake-eval-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&directory);
        let app = App::new(Config::for_tests(directory), vec![std::sync::Arc::new(AgentsModule)]).expect("the application starts");
        let new =
            NewUser { name: "Bartek Admin".into(), email: "admin@example.com".into(), password: None, role: Some(Role::Admin) };
        let (admin, token) = app
            .write(Actor::default(), |tx| {
                let user = create_user(tx, hub_app::services::orgs::FIRST_ORG, hub_app::services::orgs::OrgRole::Owner, &new)?;
                let token = create_token(tx, user.id, hub_app::services::orgs::FIRST_ORG, "eval")?;

                Ok((user, token))
            })
            .expect("an administrator");
        let admin = AuthUser { id: admin.id, name: admin.name, email: admin.email, role: Role::Admin, org: hub_app::services::orgs::FIRST_ORG, org_role: hub_app::services::orgs::OrgRole::Owner, via_token: true, confined: false, runner: None, through: Vec::new() };
        let router = Router::new().nest("/api/m/agents", AgentsModule.routes().unwrap()).with_state(app.clone());
        let project = NewProject {
            key: "WEB".into(),
            name: "Sklep internetowy".into(),
            description: String::new(),
            board_mode: None,
            is_private: false,
            lead_id: None,
            template: None,
            language: None,
        };

        app.write(admin.actor(), |tx| create_project(tx, &admin, &project).map(|_| ())).expect("a project");

        for (summary, description) in CORPUS {
            let fields = IssuePatch { summary: Some(summary.to_string()), description: Some(description.to_string()), ..Default::default() };
            app.write(admin.actor(), |tx| {
                create_issue(tx, hub_app::services::orgs::FIRST_ORG, &NewIssue { project_key: "WEB".into(), fields }).map(|_| ())
            })
            .expect("an issue");
        }

        for key in DONE {
            app.write(admin.actor(), |tx| {
                let (id, done): (Id, Id) = tx.query_row(
                    "SELECT i.id, s.id FROM issue i JOIN status s ON s.project_id = i.project_id AND s.category = 'done' WHERE i.key = ?1",
                    [key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;

                update_issue(tx, id, &IssuePatch { status_id: Some(done), ..Default::default() }).map(|_| ())
            })
            .expect("a finished issue");
        }

        World { app, router, token }
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/m/agents{path}"))
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .expect("a request");
        let response = self.router.clone().oneshot(request).await.expect("an answer");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("a body").to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(status, StatusCode::OK, "{path}: {value}");

        value
    }
}

/// What a run came to.
struct Outcome {
    reported: Vec<String>,
    epic: Option<bool>,
    issues: usize,
    flagged: Vec<String>,
    failed: Option<String>,
    cost: f64,
    seconds: f64,
}

fn outcome(detail: &Value) -> Outcome {
    let events = detail["events"].as_array().cloned().unwrap_or_default();
    let reported = events
        .iter()
        .filter(|event| event["text"] == "Found existing issues")
        .flat_map(|event| event["data"]["duplicates"].as_array().cloned().unwrap_or_default())
        .filter_map(|duplicate| duplicate["key"].as_str().map(String::from))
        .collect();
    let proposal = detail["proposals"].as_array().and_then(|proposals| proposals.iter().find(|proposal| proposal["kind"] == "create_issues"));
    let payload = proposal.map(|proposal| &proposal["payload"]);
    let flagged = payload
        .and_then(|payload| payload["possibleDuplicates"].as_array())
        .map(|items| items.iter().filter_map(|item| item["key"].as_str().map(String::from)).collect())
        .unwrap_or_default();
    let run = &detail["run"];
    let failed = (run["state"] == "failed")
        .then(|| events.iter().rev().find(|event| event["kind"] == "error").and_then(|event| event["text"].as_str()).unwrap_or("failed").to_string());
    let time = |field: &str| run[field].as_str().and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
    // A run that proposed waits for a person: it took until its last event.
    let last = events.last().and_then(|event| event["at"].as_str()).and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
    let seconds = match (time("startedAt"), time("finishedAt").or(last)) {
        (Some(start), Some(end)) => (end - start).num_milliseconds() as f64 / 1000.0,
        _ => 0.0,
    };

    Outcome {
        reported,
        epic: payload.map(|payload| payload["epic"].is_object()),
        issues: payload.and_then(|payload| payload["issues"].as_array()).map_or(0, Vec::len),
        flagged,
        failed,
        cost: run["costUsd"].as_f64().unwrap_or(0.0),
        seconds,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "talks to the real model: it costs money and takes minutes"]
async fn a_real_model_finds_repeated_work_leaves_new_work_alone_and_shapes_it() {
    let Ok(key) = std::env::var("INTAKE_EVAL_API_KEY") else {
        eprintln!("INTAKE_EVAL_API_KEY is not set: nothing to evaluate");
        return;
    };
    let model = std::env::var("INTAKE_EVAL_MODEL").ok();
    let world = World::new();
    world.send(Method::PUT, "/settings", Some(json!({ "apiKey": key, "serverKinds": ["intake"], "monthlyCapUsd": 20.0 }))).await;

    let texts: Vec<&str> = REPEATED.iter().map(|(text, _)| *text).chain(NEW.iter().map(|(text, _)| *text)).collect();
    let mut ids = Vec::new();

    for text in &texts {
        let run = world.send(Method::POST, "/projects/WEB/runs", Some(json!({ "kind": "intake", "instructions": text, "model": model }))).await;
        ids.push(run["id"].as_i64().expect("a run"));
    }

    let started = Instant::now();
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let app = world.app.clone();

            tokio::task::spawn_blocking(move || while worker::run_next(&app).expect("the worker") {})
        })
        .collect();

    for handle in workers {
        handle.await.expect("a worker finishes");
    }

    let mut outcomes = Vec::new();

    for id in &ids {
        outcomes.push(outcome(&world.send(Method::GET, &format!("/runs/{id}"), None).await));
    }

    let (repeated, new) = outcomes.split_at(REPEATED.len());
    let found = REPEATED.iter().zip(repeated).filter(|((_, key), outcome)| outcome.reported.iter().any(|reported| reported == key)).count();
    let alarms = new.iter().filter(|outcome| !outcome.reported.is_empty()).count();
    let shaped = NEW.iter().zip(new).filter(|((_, epic), outcome)| outcome.epic == Some(*epic)).count();
    let cost: f64 = outcomes.iter().map(|outcome| outcome.cost).sum();

    println!("\nmodel: {}", model.as_deref().unwrap_or("the server's default"));

    for ((text, expected), outcome) in REPEATED.iter().zip(repeated) {
        println!(
            "repeats {expected}: reported {:?}, proposed {} issue(s){}, flagged {:?}, {:.1} s, ${:.3}{} | {}",
            outcome.reported,
            outcome.issues,
            if outcome.epic == Some(true) { " under an epic" } else { "" },
            outcome.flagged,
            outcome.seconds,
            outcome.cost,
            outcome.failed.as_ref().map(|error| format!(", FAILED: {error}")).unwrap_or_default(),
            text.chars().take(60).collect::<String>(),
        );
    }

    for ((text, epic), outcome) in NEW.iter().zip(new) {
        println!(
            "new ({}): reported {:?}, epic {:?}, {} issue(s), flagged {:?}, {:.1} s, ${:.3}{} | {}",
            if *epic { "epic" } else { "single" },
            outcome.reported,
            outcome.epic,
            outcome.issues,
            outcome.flagged,
            outcome.seconds,
            outcome.cost,
            outcome.failed.as_ref().map(|error| format!(", FAILED: {error}")).unwrap_or_default(),
            text.chars().take(60).collect::<String>(),
        );
    }

    println!(
        "\nrepeated work found: {found}/{}; false alarms on new work: {alarms}/{}; right shape: {shaped}/{}; cost ${cost:.2}; {:.0} s with {WORKERS} workers",
        REPEATED.len(),
        NEW.len(),
        NEW.len(),
        started.elapsed().as_secs_f64(),
    );

    assert!(found * 10 >= REPEATED.len() * 9, "found {found} of {} repeated issues", REPEATED.len());
    assert!(alarms * 10 <= NEW.len(), "{alarms} false alarms on {} new texts", NEW.len());
    assert!(shaped * 10 >= NEW.len() * 8, "{shaped} of {} new texts got the right shape", NEW.len());
}
