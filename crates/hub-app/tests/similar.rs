//! Finding the issues a text is about, as an agent is shown them before it proposes new ones:
//! a small tracker in Polish and English, and texts written the way people describe work.

use std::sync::atomic::{AtomicUsize, Ordering};

use hub_app::services::issues::{create_issue, update_issue};
use hub_app::services::projects::{create_project, NewProject};
use hub_app::services::search::{similar, SimilarIssue};
use hub_app::services::users::{create_user, NewUser};
use hub_app::{Actor, App, AuthUser, Config};
use hub_core::{Id, IssuePatch, NewIssue, Role};

/// The issues of project WEB, WEB-1 first.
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

/// Issues that are finished; they are still what a text may be about.
const DONE: &[&str] = &["WEB-3", "WEB-15", "WEB-23"];

/// A text someone might write, and the issue it is about.
const PAIRS: &[(&str, &str)] = &[
    ("Nie mogę się zalogować kontem Google w przeglądarce Safari", "WEB-1"),
    ("Chcemy eksportować faktury do pliku CSV dla księgowości", "WEB-2"),
    ("Link do zresetowania hasła przestaje działać po kilku minutach", "WEB-3"),
    ("Powiadomienie push, gdy przyjdzie nowe zamówienie", "WEB-4"),
    ("Ciemny tryb w aplikacji mobilnej na iPhone", "WEB-5"),
    ("Filtr cen na liście produktów", "WEB-6"),
    ("Po wylogowaniu znikają rzeczy z koszyka", "WEB-7"),
    ("Lista zamówień ładuje się bardzo długo", "WEB-9"),
    ("Logowanie dwuetapowe dla adminów", "WEB-10"),
    ("Import listy klientów z Excela", "WEB-11"),
    ("Klient chce zmienić adres wysyłki zamówienia", "WEB-12"),
    ("Miesięczny raport sprzedaży jako PDF", "WEB-13"),
    ("Wyszukiwanie słów z ogonkami nie zwraca wyników", "WEB-14"),
    // Each word is longer here than in the issue: only its stem can match.
    ("Integracji z paczkomatami InPostu", "WEB-15"),
    ("Fakturami korygującymi", "WEB-16"),
    ("Wypisywanie się z newslettera", "WEB-17"),
    ("Zdjęciami produktowymi na telefonach", "WEB-18"),
    ("API should return 429 when a client sends too many requests", "WEB-22"),
    ("Retry webhooks if the endpoint is unavailable", "WEB-23"),
    ("Checkout session times out before the form is submitted", "WEB-24"),
    ("Server returns 500 for HEIC uploads from an iPhone", "WEB-30"),
    ("Formularz zwrotu i reklamacji towaru", "WEB-31"),
    ("Nocny backup bazy danych", "WEB-34"),
    ("Usuwanie konta zgodnie z RODO", "WEB-35"),
    ("Keyboard navigation for the image gallery", "WEB-26"),
    ("Audit trail for what administrators do", "WEB-27"),
];

/// Texts about work the tracker has nothing on.
const UNRELATED: &[&str] = &[
    "Kalendarz urlopów zespołu",
    "Weather widget on the homepage",
    "Migracja skrzynek pocztowych",
    "Telemetry for the fridge sensors",
    "Prosze, to nie dziala i trzeba cos z tym zrobic",
];

struct Tracker {
    app: App,
    admin: AuthUser,
    member: AuthUser,
    web: Id,
}

fn person(app: &App, name: &str, email: &str, role: Role) -> AuthUser {
    let new = NewUser { name: name.to_string(), email: email.to_string(), password: None, role: Some(role) };
    let user = app.write(Actor::default(), |tx| create_user(tx, hub_app::services::orgs::FIRST_ORG, if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member }, &new)).expect("a user");

    AuthUser { id: user.id, name: user.name, email: user.email, role, org: hub_app::services::orgs::FIRST_ORG, org_role: if role == Role::Admin { hub_app::services::orgs::OrgRole::Owner } else { hub_app::services::orgs::OrgRole::Member }, via_token: false, confined: false, runner: None, through: Vec::new() }
}

fn new(project: &str, summary: &str, description: &str) -> NewIssue {
    let fields = IssuePatch { summary: Some(summary.to_string()), description: Some(description.to_string()), ..Default::default() };

    NewIssue { project_key: project.to_string(), fields }
}

/// Project WEB holding the corpus, and a private project PRV that only the administrator sees.
fn tracker() -> Tracker {
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    let directory = std::env::temp_dir().join(format!("team-hub-similar-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&directory);
    let app = App::new(Config::for_tests(directory), Vec::new()).expect("the test application starts");
    let admin = person(&app, "Anna Admin", "anna@example.com", Role::Admin);
    let member = person(&app, "Marek Member", "marek@example.com", Role::Member);

    app.write(admin.actor(), |tx| {
        for (key, is_private) in [("WEB", false), ("PRV", true)] {
            let project =
                NewProject { key: key.to_string(), name: key.to_string(), description: String::new(), board_mode: None, is_private, lead_id: None, template: None, language: None };

            create_project(tx, &admin, &project)?;
        }

        for (summary, description) in CORPUS {
            create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("WEB", summary, description))?;
        }

        create_issue(tx, hub_app::services::orgs::FIRST_ORG, &new("PRV", "Logowanie przez Google: klucze produkcyjne", "Sekrety OAuth dla Google."))?;

        for key in DONE {
            let (id, done): (Id, Id) = tx.query_row(
                "SELECT i.id, s.id FROM issue i JOIN status s ON s.project_id = i.project_id AND s.category = 'done' WHERE i.key = ?1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;

            update_issue(tx, id, &IssuePatch { status_id: Some(done), ..Default::default() })?;
        }

        Ok(())
    })
    .expect("the tracker");

    let web = app.read(|connection| Ok(connection.query_row("SELECT id FROM project WHERE key = 'WEB'", [], |row| row.get(0))?)).expect("WEB");

    Tracker { app, admin, member, web }
}

impl Tracker {
    fn found(&self, user: &AuthUser, project: Option<Id>, text: &str) -> Vec<SimilarIssue> {
        self.app.read(|connection| similar(connection, user, project, text, 5)).expect("similar issues")
    }

    fn keys(&self, user: &AuthUser, project: Option<Id>, text: &str) -> Vec<String> {
        self.found(user, project, text).into_iter().map(|issue| issue.key).collect()
    }
}

#[test]
fn the_issue_a_text_describes_is_among_the_first_five() {
    let tracker = tracker();
    let missed: Vec<String> = PAIRS
        .iter()
        .filter_map(|(text, expected)| {
            let keys = tracker.keys(&tracker.admin, Some(tracker.web), text);

            (!keys.iter().any(|key| key == expected)).then(|| format!("{expected} for \"{text}\": {keys:?}"))
        })
        .collect();
    let recall = (PAIRS.len() - missed.len()) as f64 / PAIRS.len() as f64;

    assert!(recall >= 0.9, "recall@5 {recall:.2}, missed:\n{}", missed.join("\n"));
}

#[test]
fn a_text_about_something_else_finds_nothing() {
    let tracker = tracker();

    for text in UNRELATED {
        assert_eq!(tracker.keys(&tracker.admin, Some(tracker.web), text), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn a_project_key_in_the_text_is_not_a_word_of_its_issues() {
    let tracker = tracker();

    assert_eq!(tracker.keys(&tracker.admin, None, "PRV holiday calendar"), Vec::<String>::new());
}

#[test]
fn the_closest_issue_comes_first_and_done_ones_say_so() {
    let tracker = tracker();
    let found = tracker.found(&tracker.admin, Some(tracker.web), "Link do resetu hasła wygasa");

    assert_eq!(
        found.first(),
        Some(&SimilarIssue {
            key: "WEB-3".to_string(),
            summary: "Reset hasła: link w mailu wygasa za szybko".to_string(),
            issue_type: "Task".to_string(),
            status: "Done".to_string(),
            category: "done".to_string(),
        })
    );
}

#[test]
fn only_issues_the_user_may_see_are_found() {
    let tracker = tracker();
    let text = "Logowanie przez Google";

    assert!(tracker.keys(&tracker.admin, None, text).contains(&"PRV-1".to_string()), "the administrator sees the private project");
    assert!(!tracker.keys(&tracker.admin, Some(tracker.web), text).contains(&"PRV-1".to_string()), "nor outside the project asked for");
    assert_eq!(tracker.keys(&tracker.member, None, text).first().map(String::as_str), Some("WEB-1"));
    assert!(!tracker.keys(&tracker.member, None, text).contains(&"PRV-1".to_string()), "a member of neither project does not");
}

#[test]
fn a_text_without_words_worth_looking_for_finds_nothing() {
    let tracker = tracker();

    for text in ["", "   ", "a i w", "nie działa", "it does not work", "?!"] {
        assert_eq!(tracker.keys(&tracker.admin, None, text), Vec::<String>::new(), "{text:?}");
    }
}
