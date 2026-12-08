//! The built-in templates a new project can start from (TEAM-65): its issue types, statuses and
//! board mode, and a handful of sample issues with nobody assigned, plus a sample sprint and
//! version where the way of working has them. Every text a person reads is a pair, English and
//! Polish, picked by the language the project is started in; the structure is one.
//!
//! A sample names its type and status by their English names and its parent by its position
//! among the samples: the key of an issue is only known once the project has one. A template's
//! sample pages go into a space of the project's own when the wiki is on for it (`pages`).

mod marketing;
mod mobile;
mod pages;
mod support;
mod web;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::demo::{DemoLanguage, DemoText};
use crate::types::{BoardMode, StatusCategory, TypeLevel};

pub struct ProjectTemplate {
    /// What the API and the web call it: `web`, `mobile`, `kanban`, `marketing`.
    pub id: &'static str,
    pub name: DemoText,
    pub description: DemoText,
    pub board_mode: BoardMode,
    pub types: &'static [TemplateType],
    pub statuses: &'static [TemplateStatus],
    /// The goals of the sample sprints; their names are the project's own ("WEB Sprint 1").
    pub sprints: &'static [DemoText],
    pub versions: &'static [TemplateVersion],
    pub samples: &'static [SampleIssue],
    /// The pages of the project's space in the knowledge base, made by the wiki module.
    pub pages: &'static [TemplatePage],
}

pub struct TemplateType {
    pub name: DemoText,
    pub level: TypeLevel,
    pub icon: &'static str,
}

pub struct TemplateStatus {
    pub name: DemoText,
    pub category: StatusCategory,
    pub on_board: bool,
}

pub struct TemplateVersion {
    pub name: &'static str,
    pub description: DemoText,
}

pub struct SampleIssue {
    /// The English name of one of the template's types.
    pub kind: &'static str,
    /// The English name of one of the template's statuses.
    pub status: &'static str,
    pub summary: DemoText,
    pub description: DemoText,
    /// The position of an earlier sample among the template's samples.
    pub parent: Option<usize>,
    /// The position of one of the template's sprints.
    pub sprint: Option<usize>,
    /// The position of one of the template's versions.
    pub version: Option<usize>,
    pub priority: i64,
    pub points: Option<f64>,
    pub labels: &'static [DemoText],
}

pub struct TemplatePage {
    pub title: DemoText,
    /// The position of an earlier page among the template's pages.
    pub parent: Option<usize>,
    /// Markdown; a `[[link]]` names the title of another page of the template.
    pub body: DemoText,
}

/// What every sample starts from; each one says what is different.
pub(crate) const SAMPLE: SampleIssue = SampleIssue {
    kind: "Task",
    status: "To Do",
    summary: DemoText::EMPTY,
    description: DemoText::EMPTY,
    parent: None,
    sprint: None,
    version: None,
    priority: 3,
    points: None,
    labels: &[],
};

/// The names of the types other code picks by name: the type an issue gets when none is named,
/// the type a failed test is filed as, the type a branch is named after. A project started from a
/// template in Polish has the Polish ones, so whatever looks them up matches either name.
pub const TASK_TYPE: DemoText = DemoText::new("Task", "Zadanie");
pub const BUG_TYPE: DemoText = DemoText::new("Bug", "Błąd");
pub const EPIC_TYPE: DemoText = DemoText::new("Epic", "Epik");
/// The status the default "pull request opened" rule of a newly connected repository moves an
/// issue to, picked by name in either language like the types above.
pub const REVIEW_STATUS: DemoText = DemoText::new("In Review", "Do sprawdzenia");

/// The issue types of a team that builds software in sprints.
pub(crate) const SOFTWARE_TYPES: &[TemplateType] = &[
    TemplateType { name: EPIC_TYPE, level: TypeLevel::Epic, icon: "epic" },
    TemplateType { name: DemoText::new("Story", "Historyjka"), level: TypeLevel::Standard, icon: "story" },
    TemplateType { name: TASK_TYPE, level: TypeLevel::Standard, icon: "task" },
    TemplateType { name: BUG_TYPE, level: TypeLevel::Standard, icon: "bug" },
    TemplateType { name: DemoText::new("Subtask", "Podzadanie"), level: TypeLevel::Subtask, icon: "subtask" },
];

pub const TEMPLATES: &[ProjectTemplate] = &[web::WEB, mobile::MOBILE, support::KANBAN, marketing::MARKETING];

pub fn find_template(id: &str) -> Option<&'static ProjectTemplate> {
    TEMPLATES.iter().find(|template| template.id == id)
}

impl ProjectTemplate {
    /// The labels the samples carry, each once, in the order they first appear.
    pub fn labels(&self, language: DemoLanguage) -> Vec<&'static str> {
        let mut labels = Vec::new();

        for label in self.samples.iter().flat_map(|sample| sample.labels) {
            let label = label.pick(language);

            if !labels.contains(&label) {
                labels.push(label);
            }
        }

        labels
    }

    pub fn summary(&self, language: DemoLanguage) -> ProjectTemplateSummary {
        ProjectTemplateSummary {
            id: self.id.to_string(),
            name: self.name.pick(language).to_string(),
            description: self.description.pick(language).to_string(),
            board_mode: self.board_mode,
            type_count: self.types.len() as i64,
            status_count: self.statuses.len() as i64,
            label_count: self.labels(language).len() as i64,
            sample_issue_count: self.samples.len() as i64,
            sample_sprint_count: self.sprints.len() as i64,
            sample_version_count: self.versions.len() as i64,
            sample_page_count: self.pages.len() as i64,
        }
    }
}

/// A template as the "New project" dialog offers it, in one language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProjectTemplateSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub board_mode: BoardMode,
    pub type_count: i64,
    pub status_count: i64,
    /// How many different labels the sample issues carry.
    pub label_count: i64,
    pub sample_issue_count: i64,
    pub sample_sprint_count: i64,
    pub sample_version_count: i64,
    /// Made only where the wiki is on for the project.
    pub sample_page_count: i64,
}

/// What "Remove examples" did to a project started from a template: how many of each kind of
/// example went, and how many were kept because people built on them (an issue or page of
/// theirs under one, an issue of theirs in a sample sprint or version, a sample sprint they
/// completed). What is kept is theirs from then on and no longer counts as an example.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ExamplesRemoved {
    pub issues: i64,
    pub pages: i64,
    pub sprints: i64,
    pub versions: i64,
    pub kept: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLISH_LETTERS: &str = "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ";

    fn texts(template: &ProjectTemplate) -> Vec<DemoText> {
        let mut texts = vec![template.name, template.description];
        texts.extend(template.types.iter().map(|kind| kind.name));
        texts.extend(template.statuses.iter().map(|status| status.name));
        texts.extend(template.sprints.iter().copied());
        texts.extend(template.versions.iter().map(|version| version.description));
        texts.extend(template.samples.iter().flat_map(|sample| [sample.summary, sample.description]));
        texts.extend(template.samples.iter().flat_map(|sample| sample.labels.iter().copied()));
        texts.extend(template.pages.iter().flat_map(|page| [page.title, page.body]));

        texts
    }

    #[test]
    fn there_are_four_templates_with_ids_of_their_own() {
        let ids: Vec<&str> = TEMPLATES.iter().map(|template| template.id).collect();

        assert_eq!(ids, ["web", "mobile", "kanban", "marketing"]);
        assert!(find_template("web").is_some());
        assert!(find_template("Web").is_none());
        assert!(find_template("").is_none());
    }

    #[test]
    fn every_text_is_written_in_both_languages() {
        for template in TEMPLATES {
            for text in texts(template) {
                assert!(!text.en.trim().is_empty() && !text.pl.trim().is_empty(), "{}: an empty text next to \"{}\"", template.id, text.en);
                assert!(!text.en.chars().any(|letter| POLISH_LETTERS.contains(letter)), "{}: \"{}\" is not English", template.id, text.en);
                assert!(!text.en.contains('@') && !text.pl.contains('@'), "{}: \"{}\" mentions somebody", template.id, text.en);
            }

            // A label is one word: the server would join the words of one with dashes.
            for label in template.samples.iter().flat_map(|sample| sample.labels) {
                assert!(!label.en.contains(char::is_whitespace) && !label.pl.contains(char::is_whitespace), "{}: label \"{}\"", template.id, label.en);
            }
        }
    }

    #[test]
    fn the_names_of_types_and_statuses_are_unique_in_each_language() {
        for template in TEMPLATES {
            for language in [DemoLanguage::En, DemoLanguage::Pl] {
                let mut types: Vec<&str> = template.types.iter().map(|kind| kind.name.pick(language)).collect();
                let mut statuses: Vec<&str> = template.statuses.iter().map(|status| status.name.pick(language)).collect();
                types.sort_unstable();
                types.dedup();
                statuses.sort_unstable();
                statuses.dedup();

                assert_eq!(types.len(), template.types.len(), "{} {language:?}", template.id);
                assert_eq!(statuses.len(), template.statuses.len(), "{} {language:?}", template.id);
            }
        }
    }

    #[test]
    fn every_template_has_a_type_of_each_level_and_a_status_of_each_category() {
        for template in TEMPLATES {
            for level in TypeLevel::ALL {
                assert!(template.types.iter().any(|kind| kind.level == *level), "{} has no {level} type", template.id);
            }

            for category in StatusCategory::ALL {
                assert!(template.statuses.iter().any(|status| status.category == *category), "{} has no {category} status", template.id);
            }

            assert!(template.statuses[0].category == StatusCategory::Todo, "{}: a new issue starts in a status to do", template.id);
            assert!(template.types.iter().all(|kind| ["epic", "story", "task", "bug", "subtask"].contains(&kind.icon)), "{}", template.id);
        }
    }

    #[test]
    fn a_template_has_sprints_only_if_it_works_in_sprints() {
        for template in TEMPLATES {
            if template.board_mode == BoardMode::Kanban {
                assert!(template.sprints.is_empty(), "{}", template.id);
                assert!(template.samples.iter().all(|sample| sample.sprint.is_none() && sample.points.is_none()), "{}", template.id);
            }
        }
    }

    #[test]
    fn every_sample_points_at_what_its_template_has() {
        for template in TEMPLATES {
            assert!((5..=8).contains(&template.samples.len()), "{} has {} samples", template.id, template.samples.len());

            for (index, sample) in template.samples.iter().enumerate() {
                let what = format!("{} sample {index}", template.id);
                let kind = template.types.iter().find(|kind| kind.name.en == sample.kind).unwrap_or_else(|| panic!("{what}: no type {}", sample.kind));

                assert!(template.statuses.iter().any(|status| status.name.en == sample.status), "{what}: no status {}", sample.status);
                assert!(sample.sprint.is_none_or(|sprint| sprint < template.sprints.len()), "{what}: no such sprint");
                assert!(sample.version.is_none_or(|version| version < template.versions.len()), "{what}: no such version");
                assert!((1..=5).contains(&sample.priority), "{what}: priority {}", sample.priority);

                let parent_level = sample.parent.map(|parent| {
                    assert!(parent < index, "{what}: the parent comes later");
                    let parent_kind = template.samples[parent].kind;

                    template.types.iter().find(|kind| kind.name.en == parent_kind).expect("the parent's type").level
                });

                match kind.level {
                    TypeLevel::Epic => assert_eq!(parent_level, None, "{what}: an epic has no parent"),
                    TypeLevel::Standard => assert!(matches!(parent_level, None | Some(TypeLevel::Epic)), "{what}: under an epic or nothing"),
                    TypeLevel::Subtask => assert_eq!(parent_level, Some(TypeLevel::Standard), "{what}: a subtask is part of an issue"),
                }
            }
        }
    }

    /// The titles a body links to: what stands between `[[` and `]]`.
    fn links(body: &str) -> Vec<&str> {
        body.split("[[").skip(1).filter_map(|rest| rest.split_once("]]").map(|(title, _)| title)).collect()
    }

    #[test]
    fn every_template_has_a_few_pages_that_link_to_each_other_in_the_same_language() {
        for template in TEMPLATES {
            assert!((2..=5).contains(&template.pages.len()), "{} has {} pages", template.id, template.pages.len());

            for (index, page) in template.pages.iter().enumerate() {
                assert!(page.parent.is_none_or(|parent| parent < index), "{} page {index}: the parent comes first", template.id);
            }

            for language in [DemoLanguage::En, DemoLanguage::Pl] {
                let mut titles: Vec<&str> = template.pages.iter().map(|page| page.title.pick(language)).collect();

                // The first page leads to all the others.
                let first = links(template.pages[0].body.pick(language));
                assert!(titles[1..].iter().all(|title| first.contains(title)), "{} {language:?}: the first page links to every other one", template.id);

                for page in template.pages {
                    let body = page.body.pick(language);

                    for link in links(body) {
                        assert!(titles.contains(&link), "{} {language:?}: \"{}\" links to \"{link}\", which is no page of it", template.id, page.title.en);
                        assert_ne!(link, page.title.pick(language), "{}: a page links to itself", template.id);
                    }
                }

                titles.sort_unstable();
                titles.dedup();
                assert_eq!(titles.len(), template.pages.len(), "{} {language:?}: two pages of one title", template.id);
            }
        }
    }

    #[test]
    fn the_summary_counts_what_the_template_makes() {
        let web = find_template("web").expect("web");
        let summary = web.summary(DemoLanguage::Pl);

        assert_eq!(summary.name, web.name.pl);
        assert_eq!(summary.board_mode, BoardMode::Scrum);
        assert_eq!(summary.type_count, web.types.len() as i64);
        assert_eq!(summary.sample_issue_count, web.samples.len() as i64);
        assert_eq!(summary.sample_page_count, web.pages.len() as i64);
        assert_eq!(summary.label_count, web.labels(DemoLanguage::Pl).len() as i64);
        assert!(summary.label_count > 0);
    }
}
