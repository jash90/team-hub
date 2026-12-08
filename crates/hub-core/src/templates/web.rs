//! A web application built in sprints.

use super::{ProjectTemplate, SampleIssue, TemplateStatus, TemplateVersion, REVIEW_STATUS, SAMPLE, SOFTWARE_TYPES};
use crate::demo::DemoText as Text;
use crate::types::{BoardMode, StatusCategory};

const STATUSES: &[TemplateStatus] = &[
    TemplateStatus { name: Text::new("To Do", "Do zrobienia"), category: StatusCategory::Todo, on_board: true },
    TemplateStatus { name: Text::new("In Progress", "W toku"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: REVIEW_STATUS, category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("Done", "Gotowe"), category: StatusCategory::Done, on_board: true },
];

const FRONTEND: Text = Text::same("frontend");
const BACKEND: Text = Text::same("backend");
const UX: Text = Text::same("ux");
const DEVOPS: Text = Text::same("devops");
const ACCESSIBILITY: Text = Text::new("accessibility", "dostępność");

const SAMPLES: &[SampleIssue] = &[
    SampleIssue {
        kind: "Epic",
        summary: Text::new("User accounts", "Konta użytkowników"),
        description: Text::new(
            "Sign-up, sign-in, password reset and the profile page. An epic groups the stories of one larger goal.",
            "Rejestracja, logowanie, reset hasła i strona profilu. Epik grupuje historyjki jednego większego celu.",
        ),
        ..SAMPLE
    },
    SampleIssue {
        kind: "Story",
        status: "In Progress",
        summary: Text::new("Sign-up with an e-mail address and a password", "Rejestracja adresem e-mail i hasłem"),
        description: Text::new(
            "As a visitor I want to create an account so that my data is kept between visits.\n\n## Acceptance criteria\n\n- The form checks the address and the password's length\n- A confirmation link is sent to the address\n- An address that already has an account is refused with a clear message",
            "Jako odwiedzający chcę założyć konto, aby moje dane zostały zapamiętane między wizytami.\n\n## Kryteria akceptacji\n\n- Formularz sprawdza adres i długość hasła\n- Na adres wysyłany jest link potwierdzający\n- Adres, który ma już konto, jest odrzucany z jasnym komunikatem",
        ),
        parent: Some(0),
        sprint: Some(0),
        version: Some(0),
        points: Some(5.0),
        labels: &[FRONTEND, BACKEND],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Story",
        summary: Text::new("Password reset with a link sent by e-mail", "Reset hasła linkiem wysłanym e-mailem"),
        description: Text::new(
            "As a user who forgot the password I want to set a new one from a link, without writing to support.",
            "Jako użytkownik, który zapomniał hasła, chcę ustawić nowe z linku, bez pisania do wsparcia.",
        ),
        parent: Some(0),
        sprint: Some(0),
        version: Some(0),
        points: Some(3.0),
        labels: &[BACKEND],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Subtask",
        status: "In Progress",
        summary: Text::new("Validation messages on the sign-up form", "Komunikaty walidacji w formularzu rejestracji"),
        description: Text::new(
            "A subtask is one step of a larger issue. Show what is wrong next to the field, as the person types.",
            "Podzadanie to jeden krok większego zadania. Pokaż, co jest nie tak, przy polu, w trakcie pisania.",
        ),
        parent: Some(1),
        labels: &[FRONTEND],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Bug",
        summary: Text::new("The sign-in form accepts an empty password", "Formularz logowania przyjmuje puste hasło"),
        description: Text::new(
            "## Steps\n\n1. Open the sign-in page\n2. Type an address and leave the password empty\n3. Press Sign in\n\n## Actual\n\nThe request is sent and the server answers with an error page.\n\n## Expected\n\nThe form says the password is missing and sends nothing.",
            "## Kroki\n\n1. Otwórz stronę logowania\n2. Wpisz adres i zostaw puste hasło\n3. Naciśnij Zaloguj\n\n## Aktualnie\n\nŻądanie zostaje wysłane, a serwer odpowiada stroną błędu.\n\n## Oczekiwane\n\nFormularz informuje, że brakuje hasła, i niczego nie wysyła.",
        ),
        sprint: Some(0),
        version: Some(0),
        priority: 2,
        points: Some(1.0),
        labels: &[FRONTEND],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        status: "Done",
        summary: Text::new("Continuous integration: build, tests and lint on every pull request", "Ciągła integracja: build, testy i lint przy każdym pull requeście"),
        description: Text::new(
            "Nothing is merged until the checks pass.",
            "Nic nie trafia do głównej gałęzi, dopóki sprawdzenia nie przejdą.",
        ),
        sprint: Some(0),
        points: Some(2.0),
        labels: &[DEVOPS],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Story",
        summary: Text::new("Home page with the product's main features", "Strona główna z najważniejszymi funkcjami produktu"),
        description: Text::new(
            "Waits in the backlog for a later sprint: a short headline, three features and a sign-up button.",
            "Czeka w backlogu na kolejny sprint: krótki nagłówek, trzy funkcje i przycisk rejestracji.",
        ),
        version: Some(0),
        points: Some(3.0),
        labels: &[FRONTEND, UX],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        summary: Text::new("Accessibility check of the main pages", "Przegląd dostępności głównych stron"),
        description: Text::new(
            "Keyboard navigation, contrast and labels of form fields on the home, sign-up and sign-in pages.",
            "Nawigacja klawiaturą, kontrast i etykiety pól formularzy na stronie głównej, rejestracji i logowania.",
        ),
        priority: 4,
        labels: &[ACCESSIBILITY, UX],
        ..SAMPLE
    },
];

pub(super) const WEB: ProjectTemplate = ProjectTemplate {
    id: "web",
    name: Text::new("Web application (Scrum)", "Aplikacja webowa (Scrum)"),
    description: Text::new(
        "Stories, tasks and bugs planned in sprints, with a review step before done. Comes with a first sprint and a first release.",
        "Historyjki, zadania i błędy planowane w sprintach, z etapem sprawdzenia przed ukończeniem. Zawiera pierwszy sprint i pierwsze wydanie.",
    ),
    board_mode: BoardMode::Scrum,
    types: SOFTWARE_TYPES,
    statuses: STATUSES,
    sprints: &[Text::new("Visitors can create an account and sign in", "Odwiedzający mogą założyć konto i się zalogować")],
    versions: &[TemplateVersion { name: "1.0", description: Text::new("The first public release", "Pierwsze publiczne wydanie") }],
    samples: SAMPLES,
    pages: super::pages::WEB_PAGES,
};
