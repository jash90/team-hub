//! Marketing campaigns: each campaign holds the content and the work that goes into it, from an
//! idea through approval to publication, on a board with no sprints.

use super::{ProjectTemplate, SampleIssue, TemplateStatus, TemplateType, SAMPLE, TASK_TYPE};
use crate::demo::DemoText as Text;
use crate::types::{BoardMode, StatusCategory, TypeLevel};

const TYPES: &[TemplateType] = &[
    TemplateType { name: Text::new("Campaign", "Kampania"), level: TypeLevel::Epic, icon: "epic" },
    TemplateType { name: Text::new("Content", "Treść"), level: TypeLevel::Standard, icon: "story" },
    TemplateType { name: TASK_TYPE, level: TypeLevel::Standard, icon: "task" },
    TemplateType { name: Text::new("Subtask", "Podzadanie"), level: TypeLevel::Subtask, icon: "subtask" },
];

const STATUSES: &[TemplateStatus] = &[
    TemplateStatus { name: Text::new("Ideas", "Pomysły"), category: StatusCategory::Todo, on_board: false },
    TemplateStatus { name: Text::new("Planned", "Zaplanowane"), category: StatusCategory::Todo, on_board: true },
    TemplateStatus { name: Text::new("In Progress", "W przygotowaniu"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("Awaiting Approval", "Do akceptacji"), category: StatusCategory::InProgress, on_board: true },
    TemplateStatus { name: Text::new("Published", "Opublikowane"), category: StatusCategory::Done, on_board: true },
];

const BLOG: Text = Text::same("blog");
const SEO: Text = Text::same("seo");
const NEWSLETTER: Text = Text::same("newsletter");
const SOCIAL: Text = Text::same("social-media");
const DESIGN: Text = Text::new("design", "grafika");

const SAMPLES: &[SampleIssue] = &[
    SampleIssue {
        kind: "Campaign",
        status: "Planned",
        summary: Text::new("Spring product launch", "Wiosenna premiera produktu"),
        description: Text::new(
            "## Goal\n\n500 sign-ups in the launch month.\n\n## Channels\n\nBlog, newsletter, social media and a landing page.\n\nA campaign groups everything that goes into it.",
            "## Cel\n\n500 rejestracji w miesiącu premiery.\n\n## Kanały\n\nBlog, newsletter, social media i strona docelowa.\n\nKampania grupuje wszystko, co się na nią składa.",
        ),
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        status: "Published",
        summary: Text::new("Agree on the budget and the channels", "Uzgodnić budżet i kanały"),
        description: Text::new(
            "Agreed: most of the budget goes to the newsletter and paid social posts.",
            "Uzgodnione: większość budżetu idzie na newsletter i płatne posty w social media.",
        ),
        parent: Some(0),
        ..SAMPLE
    },
    SampleIssue {
        kind: "Content",
        status: "In Progress",
        summary: Text::new("Blog post announcing the launch", "Wpis na blogu zapowiadający premierę"),
        description: Text::new(
            "About 800 words: the problem, what the product changes, and a call to sign up.",
            "Około 800 słów: problem, co zmienia produkt i zachęta do rejestracji.",
        ),
        parent: Some(0),
        priority: 2,
        labels: &[BLOG, SEO],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Content",
        status: "Awaiting Approval",
        summary: Text::new("Landing page copy", "Teksty strony docelowej"),
        description: Text::new(
            "Waits for the product owner's approval before it goes to the designers.",
            "Czeka na akceptację właściciela produktu, zanim trafi do grafików.",
        ),
        parent: Some(0),
        labels: &[SEO],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Content",
        status: "Planned",
        summary: Text::new("Newsletter to existing customers", "Newsletter do obecnych klientów"),
        description: Text::new(
            "Sent on the launch day, with an offer for those who upgrade within a week.",
            "Wysyłany w dniu premiery, z ofertą dla tych, którzy przejdą na wyższy plan w ciągu tygodnia.",
        ),
        parent: Some(0),
        labels: &[NEWSLETTER],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Task",
        status: "Planned",
        summary: Text::new("Social media posts for the launch week", "Posty w social media na tydzień premiery"),
        description: Text::new(
            "One post a day on each channel, scheduled in advance.",
            "Jeden post dziennie w każdym kanale, zaplanowany z wyprzedzeniem.",
        ),
        parent: Some(0),
        labels: &[SOCIAL],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Subtask",
        status: "In Progress",
        summary: Text::new("Graphics for the posts in square and vertical formats", "Grafiki do postów w formacie kwadratowym i pionowym"),
        description: Text::new(
            "A subtask is one step of a larger issue.",
            "Podzadanie to jeden krok większego zadania.",
        ),
        parent: Some(5),
        labels: &[DESIGN, SOCIAL],
        ..SAMPLE
    },
    SampleIssue {
        kind: "Content",
        status: "Ideas",
        summary: Text::new("A customer story about the product", "Historia klienta o produkcie"),
        description: Text::new(
            "An idea for after the launch: an interview with one of the first customers.",
            "Pomysł na czas po premierze: wywiad z jednym z pierwszych klientów.",
        ),
        priority: 4,
        labels: &[BLOG],
        ..SAMPLE
    },
];

pub(super) const MARKETING: ProjectTemplate = ProjectTemplate {
    id: "marketing",
    name: Text::new("Marketing campaigns (Kanban)", "Kampanie marketingowe (Kanban)"),
    description: Text::new(
        "Campaigns with their content and tasks, from an idea through approval to publication, on a board with no sprints.",
        "Kampanie z ich treściami i zadaniami, od pomysłu przez akceptację do publikacji, na tablicy bez sprintów.",
    ),
    board_mode: BoardMode::Kanban,
    types: TYPES,
    statuses: STATUSES,
    sprints: &[],
    versions: &[],
    samples: SAMPLES,
    pages: super::pages::MARKETING_PAGES,
};
