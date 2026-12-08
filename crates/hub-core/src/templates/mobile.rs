//! A mobile app for iOS and Android, built in sprints and tested before each store release.

use super::{ProjectTemplate, SampleIssue, TemplateStatus, TemplateVersion, REVIEW_STATUS, SAMPLE, SOFTWARE_TYPES};
use crate::demo::DemoText as Text;
use crate::types::{BoardMode, StatusCategory};

const STATUSES: &[TemplateStatus] = &[
    TemplateStatus { name: Text::new("To Do", "Do zrobienia"), category: StatusCategory::Todo, on_board: true },
    TemplateStatus { name: Text::new("In Progress", "W toku"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: REVIEW_STATUS, category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("In Testing", "W testach"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("Done", "Gotowe"), category: StatusCategory::Done, on_board: true },
];

const IOS: Text = Text::same("ios");
const ANDROID: Text = Text::same("android");
const PUSH: Text = Text::same("push");
const OFFLINE: Text = Text::same("offline");
const RELEASE: Text = Text::new("release", "wydanie");

const SAMPLES: &[SampleIssue] = &[
    SampleIssue {
        kind: "Epic",
        summary: Text::new("First launch", "Pierwsze uruchomienie"),
        description: Text::new(
            "Everything a person sees before they use the app for the first time: welcome screens, sign-in and permissions.",
            "Wszystko, co osoba widzi przed pierwszym użyciem aplikacji: ekrany powitalne, logowanie i zgody.",
        ),
        ..SAMPLE
    },
    SampleIssue {
        kind: "Story",
        status: "In Progress",
        summary: Text::new("Welcome screens on the first launch", "Ekrany powitalne przy pierwszym uruchomieniu"),
        description: Text::new(
            "As a new user I want to see what the app does in three short screens, and be able to skip them.",
            "Jako nowy użytkownik chcę w trzech krótkich ekranach zobaczyć, co robi aplikacja, i móc je pominąć.",
        ),
        parent: Some(0),
        sprint: Some(0),
        version: Some(0),
        points: Some(3.0),
        labels: &[IOS, ANDROID],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Subtask",
        summary: Text::new("Illustrations for the welcome screens", "Ilustracje do ekranów powitalnych"),
        description: Text::new(
            "In light and dark mode, for phones and tablets.",
            "W trybie jasnym i ciemnym, na telefony i tablety.",
        ),
        parent: Some(1),
        ..SAMPLE
    },
    SampleIssue {
        kind: "Story",
        summary: Text::new("Sign-in with Apple and Google", "Logowanie przez Apple i Google"),
        description: Text::new(
            "As a user I want to sign in with an account I already have, without making up another password.",
            "Jako użytkownik chcę logować się kontem, które już mam, bez wymyślania kolejnego hasła.",
        ),
        parent: Some(0),
        sprint: Some(0),
        version: Some(0),
        points: Some(5.0),
        labels: &[IOS, ANDROID],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Bug",
        status: "In Testing",
        summary: Text::new("The app closes when the camera permission is refused", "Aplikacja się zamyka po odmowie dostępu do aparatu"),
        description: Text::new(
            "## Steps\n\n1. Open the profile and tap the photo\n2. Refuse the camera permission\n\n## Actual\n\nThe app closes.\n\n## Expected\n\nThe app explains why it needs the camera and offers to choose a photo from the gallery.",
            "## Kroki\n\n1. Otwórz profil i dotknij zdjęcia\n2. Odmów dostępu do aparatu\n\n## Aktualnie\n\nAplikacja się zamyka.\n\n## Oczekiwane\n\nAplikacja wyjaśnia, po co jej aparat, i proponuje wybór zdjęcia z galerii.",
        ),
        sprint: Some(0),
        version: Some(0),
        priority: 2,
        points: Some(2.0),
        labels: &[ANDROID],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        status: "Done",
        summary: Text::new("Builds for testers on TestFlight and Google Play", "Wersje dla testerów w TestFlight i Google Play"),
        description: Text::new(
            "Every merge to the main branch sends a build to the internal testers of both stores.",
            "Każde scalenie z główną gałęzią wysyła wersję do wewnętrznych testerów obu sklepów.",
        ),
        sprint: Some(0),
        points: Some(2.0),
        labels: &[IOS, ANDROID, RELEASE],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        summary: Text::new("Push notifications: register the device", "Powiadomienia push: rejestracja urządzenia"),
        description: Text::new(
            "Ask for the permission at a moment that makes sense, and send the device token to the server.",
            "Poproś o zgodę w momencie, który ma sens, i wyślij token urządzenia na serwer.",
        ),
        sprint: Some(0),
        points: Some(3.0),
        labels: &[PUSH],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Story",
        summary: Text::new("Offline mode: show the last loaded data without a connection", "Tryb offline: ostatnio wczytane dane bez połączenia"),
        description: Text::new(
            "Waits in the backlog for a later sprint. Changes made offline are sent once the connection is back.",
            "Czeka w backlogu na kolejny sprint. Zmiany zrobione offline są wysyłane po powrocie połączenia.",
        ),
        priority: 4,
        points: Some(8.0),
        labels: &[OFFLINE],
        ..SAMPLE
    },
];

pub(super) const MOBILE: ProjectTemplate = ProjectTemplate {
    id: "mobile",
    name: Text::new("Mobile app (Scrum)", "Aplikacja mobilna (Scrum)"),
    description: Text::new(
        "An iOS and Android app planned in sprints, with review and testing before done. Comes with a first sprint and a first store release.",
        "Aplikacja na iOS i Androida planowana w sprintach, ze sprawdzeniem i testami przed ukończeniem. Zawiera pierwszy sprint i pierwsze wydanie w sklepach.",
    ),
    board_mode: BoardMode::Scrum,
    types: SOFTWARE_TYPES,
    statuses: STATUSES,
    sprints: &[Text::new("A first build for testers on both platforms", "Pierwsza wersja dla testerów na obu platformach")],
    versions: &[TemplateVersion { name: "1.0.0", description: Text::new("The first release in the stores", "Pierwsze wydanie w sklepach") }],
    samples: SAMPLES,
    pages: super::pages::MOBILE_PAGES,
};
