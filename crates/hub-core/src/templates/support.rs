//! Support and maintenance of a running service: a continuous flow of requests, incidents and
//! upkeep, with no sprints.

use super::{ProjectTemplate, SampleIssue, TemplateStatus, TemplateType, BUG_TYPE, EPIC_TYPE, SAMPLE, TASK_TYPE};
use crate::demo::DemoText as Text;
use crate::types::{BoardMode, StatusCategory, TypeLevel};

const TYPES: &[TemplateType] = &[
    TemplateType { name: EPIC_TYPE, level: TypeLevel::Epic, icon: "epic" },
    TemplateType { name: Text::new("Request", "Zgłoszenie"), level: TypeLevel::Standard, icon: "story" },
    TemplateType { name: Text::new("Incident", "Incydent"), level: TypeLevel::Standard, icon: "bug" },
    TemplateType { name: BUG_TYPE, level: TypeLevel::Standard, icon: "bug" },
    TemplateType { name: TASK_TYPE, level: TypeLevel::Standard, icon: "task" },
    TemplateType { name: Text::new("Subtask", "Podzadanie"), level: TypeLevel::Subtask, icon: "subtask" },
];

const STATUSES: &[TemplateStatus] = &[
    TemplateStatus { name: Text::new("Backlog", "Do rozważenia"), category: StatusCategory::Todo, on_board: false },
    TemplateStatus { name: Text::new("New", "Nowe"), category: StatusCategory::Todo, on_board: true },
    TemplateStatus { name: Text::new("In Progress", "W toku"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("Waiting for Customer", "Czeka na klienta"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("Resolved", "Rozwiązane"), category: StatusCategory::Done, on_board: true },
];

const ORDERS: Text = Text::new("orders", "zamówienia");
const SIGN_IN: Text = Text::new("sign-in", "logowanie");
const INVOICES: Text = Text::new("invoices", "faktury");
const SECURITY: Text = Text::new("security", "bezpieczeństwo");
const MAINTENANCE: Text = Text::new("maintenance", "utrzymanie");

const SAMPLES: &[SampleIssue] = &[
    SampleIssue {
        kind: "Epic",
        summary: Text::new("Regular maintenance", "Prace utrzymaniowe"),
        description: Text::new(
            "Upkeep that keeps the service safe and up to date: certificates, upgrades, backups.",
            "Prace, dzięki którym usługa jest bezpieczna i aktualna: certyfikaty, aktualizacje, kopie zapasowe.",
        ),
        status: "Backlog",
        ..SAMPLE
    },
    SampleIssue {
        kind: "Incident",
        status: "In Progress",
        summary: Text::new("Some customers see an error when they open their orders", "Część klientów widzi błąd przy otwieraniu zamówień"),
        description: Text::new(
            "## Impact\n\nAbout one in ten customers since this morning.\n\n## What we know\n\nOnly customers with more than 100 orders; the page times out.\n\n## Next step\n\nAdd paging to the order list and tell the customers once it is fixed.",
            "## Wpływ\n\nOkoło co dziesiąty klient od rana.\n\n## Co wiemy\n\nTylko klienci z ponad 100 zamówieniami; strona przekracza limit czasu.\n\n## Następny krok\n\nDodać stronicowanie listy zamówień i dać znać klientom po naprawie.",
        ),
        priority: 1,
        labels: &[ORDERS],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Request",
        status: "New",
        summary: Text::new("A customer cannot sign in after changing their e-mail address", "Klient nie może się zalogować po zmianie adresu e-mail"),
        description: Text::new(
            "The customer changed the address in the profile and the sign-in now says the account does not exist.",
            "Klient zmienił adres w profilu, a logowanie mówi teraz, że konto nie istnieje.",
        ),
        priority: 2,
        labels: &[SIGN_IN],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Request",
        status: "Waiting for Customer",
        summary: Text::new("Export of the order history to a spreadsheet", "Eksport historii zamówień do arkusza"),
        description: Text::new(
            "We asked the customer which columns they need and for which period.",
            "Zapytaliśmy klienta, jakich kolumn potrzebuje i za jaki okres.",
        ),
        priority: 4,
        labels: &[ORDERS],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Bug",
        status: "New",
        summary: Text::new("The invoice shows the wrong tax rate for reduced-rate products", "Faktura pokazuje złą stawkę VAT dla produktów z obniżoną stawką"),
        description: Text::new(
            "## Steps\n\n1. Order a product with a reduced tax rate\n2. Download the invoice\n\n## Actual\n\nThe invoice uses the standard rate.\n\n## Expected\n\nEach line uses the product's own rate.",
            "## Kroki\n\n1. Zamów produkt z obniżoną stawką VAT\n2. Pobierz fakturę\n\n## Aktualnie\n\nFaktura używa stawki podstawowej.\n\n## Oczekiwane\n\nKażda pozycja ma stawkę swojego produktu.",
        ),
        priority: 2,
        labels: &[INVOICES],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        status: "Resolved",
        summary: Text::new("Renew the TLS certificate before it expires", "Odnowić certyfikat TLS przed wygaśnięciem"),
        description: Text::new(
            "Renewed, and automatic renewal is now switched on.",
            "Odnowiony, a automatyczne odnawianie jest teraz włączone.",
        ),
        parent: Some(0),
        priority: 2,
        labels: &[SECURITY, MAINTENANCE],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        status: "Backlog",
        summary: Text::new("Upgrade the database to a supported version", "Aktualizacja bazy danych do wspieranej wersji"),
        description: Text::new(
            "Plan a maintenance window and test the upgrade on a copy first.",
            "Zaplanować okno serwisowe i najpierw przetestować aktualizację na kopii.",
        ),
        parent: Some(0),
        priority: 3,
        labels: &[MAINTENANCE],
        ..SAMPLE
    },
];

pub(super) const KANBAN: ProjectTemplate = ProjectTemplate {
    id: "kanban",
    name: Text::new("Support and maintenance (Kanban)", "Wsparcie i utrzymanie (Kanban)"),
    description: Text::new(
        "Requests, incidents and upkeep in a continuous flow on a board, with a column for what waits on the customer. No sprints.",
        "Zgłoszenia, incydenty i prace utrzymaniowe w ciągłym przepływie na tablicy, z kolumną na to, co czeka na klienta. Bez sprintów.",
    ),
    board_mode: BoardMode::Kanban,
    types: TYPES,
    statuses: STATUSES,
    sprints: &[],
    versions: &[],
    samples: SAMPLES,
    pages: super::pages::SUPPORT_PAGES,
};
