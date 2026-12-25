//! What the code says about an issue, whichever host the code lives on, and where that
//! disagrees with what the issue's status says ("drift").

use chrono::{DateTime, Duration, Utc};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::types::{string_enum, Id, StatusCategory};

string_enum!(
    /// Where a repository and its pull requests live.
    #[derive(Default)]
    CodeHost { #[default] Github => "github", Gitlab => "gitlab" }
);

impl CodeHost {
    /// The host's own name, for what a person reads.
    pub fn label(self) -> &'static str {
        match self {
            Self::Github => "GitHub",
            Self::Gitlab => "GitLab",
        }
    }
}

string_enum!(PrState { Open => "open", Merged => "merged", Closed => "closed" });
string_enum!(
    /// Where a pull request's review stands. A verdict outranks a plain comment review: a request
    /// for changes, then an approval, then `commented` (reviewed with comments only, no verdict),
    /// then `pending`. A comment review never hides a verdict given on the same pull request, as
    /// GitHub's own review decision ignores comment-only reviews (TEAM-127).
    ReviewState { Approved => "approved", ChangesRequested => "changes_requested", Commented => "commented", Pending => "pending" }
);
string_enum!(CheckState { Passing => "passing", Failing => "failing", Running => "running" });

string_enum!(
    /// A way an issue's status and its code disagree.
    DriftKind {
        DoneWithOpenPr => "done_with_open_pr",
        MergedNotDone => "merged_not_done",
        NoCodeYet => "no_code_yet",
        TodoWithCode => "todo_with_code",
        ChecksFailing => "checks_failing",
        ChangesRequested => "changes_requested",
        StalePr => "stale_pr",
        ClosedUnmerged => "closed_unmerged",
        PartiallyDelivered => "partially_delivered",
        ReviewWithoutPr => "review_without_pr",
    }
);

/// A pull request reduced to what board cards and drift detection need.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrBadge {
    /// The pull request's own id here, which its page in Teamhub is under.
    pub id: Id,
    /// Where it is. Absent from a server of before there were two hosts: GitHub.
    #[serde(default)]
    pub host: CodeHost,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub url: String,
    /// The key of the project its repository is connected to, which its page in Teamhub is under.
    pub project_key: String,
    pub state: PrState,
    pub draft: bool,
    pub review: Option<ReviewState>,
    pub checks: Option<CheckState>,
    pub updated_at: String,
    /// Set when the pull request says it delivers only part of this issue: what is left, maybe "".
    #[serde(default)]
    pub partial: Option<String>,
}

/// Everything linked to one issue, summarised.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DevSummary {
    pub branches: i64,
    pub commits: i64,
    pub prs: Vec<PrBadge>,
    pub drift: Vec<DriftKind>,
}

#[derive(Debug, Clone, Copy)]
pub struct DriftConfig {
    /// Days an issue may sit in progress with no branch, commit or pull request.
    pub idle_days: i64,
    /// Days an open pull request may go without an update.
    pub stale_days: i64,
}

impl Default for DriftConfig {
    fn default() -> Self {
        Self { idle_days: 3, stale_days: 7 }
    }
}

pub struct DriftInput<'a> {
    pub category: StatusCategory,
    /// The status is where merged work waits for review or QA (`Status::review_after_merge`).
    pub review_after_merge: bool,
    /// The status is where an open pull request waits for review: the one a project's "pull request
    /// opened" rule moves issues to.
    pub in_review: bool,
    /// When the issue entered its current status.
    pub in_status_since: &'a str,
    pub dev: &'a DevSummary,
}

fn older_than(timestamp: &str, days: i64, now: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(timestamp).is_ok_and(|at| now - at.with_timezone(&Utc) > Duration::days(days))
}

/// The ways one issue's status disagrees with its code. An empty list means they agree.
pub fn classify_drift(input: &DriftInput, config: DriftConfig, now: DateTime<Utc>) -> Vec<DriftKind> {
    let prs = &input.dev.prs;
    let open: Vec<&PrBadge> = prs.iter().filter(|pr| pr.state == PrState::Open).collect();
    let merged = prs.iter().filter(|pr| pr.state == PrState::Merged).count();
    // A pull request that says it delivers only part of the issue is not the issue's code yet;
    // one that does not say so (an earlier or later one) still is.
    let open_full = open.iter().filter(|pr| pr.partial.is_none()).count();
    let merged_full = prs.iter().filter(|pr| pr.state == PrState::Merged && pr.partial.is_none()).count();
    let has_code = input.dev.branches > 0 || input.dev.commits > 0 || !prs.is_empty();
    let mut kinds = Vec::new();

    match input.category {
        StatusCategory::Done => {
            if !open.is_empty() {
                kinds.push(DriftKind::DoneWithOpenPr);
            }
        }
        StatusCategory::Todo => {
            if open_full > 0 || merged_full > 0 {
                kinds.push(DriftKind::TodoWithCode);
            } else if !open.is_empty() || merged > 0 {
                kinds.push(DriftKind::PartiallyDelivered);
            }
        }
        StatusCategory::InProgress => {
            if merged_full > 0 && open.is_empty() && !input.review_after_merge {
                kinds.push(DriftKind::MergedNotDone);
            }

            // Waiting for review with nothing to review says so at once; elsewhere in progress gets
            // a few days to show a branch or a commit.
            if input.in_review && open.is_empty() && merged == 0 {
                kinds.push(DriftKind::ReviewWithoutPr);
            } else if !has_code && older_than(input.in_status_since, config.idle_days, now) {
                kinds.push(DriftKind::NoCodeYet);
            }

            if !prs.is_empty() && open.is_empty() && merged == 0 {
                kinds.push(DriftKind::ClosedUnmerged);
            }
        }
    }

    if input.category != StatusCategory::Done {
        if open.iter().any(|pr| pr.checks == Some(CheckState::Failing)) {
            kinds.push(DriftKind::ChecksFailing);
        }

        if open.iter().any(|pr| pr.review == Some(ReviewState::ChangesRequested)) {
            kinds.push(DriftKind::ChangesRequested);
        }

        if open.iter().any(|pr| !pr.draft && older_than(&pr.updated_at, config.stale_days, now)) {
            kinds.push(DriftKind::StalePr);
        }
    }

    kinds
}

/// Drift for a whole board or project at once.
pub fn classify_drift_many(inputs: &[DriftInput], config: DriftConfig, now: DateTime<Utc>) -> Vec<Vec<DriftKind>> {
    inputs.par_iter().map(|input| classify_drift(input, config, now)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(state: PrState) -> PrBadge {
        PrBadge {
            id: 1,
            host: CodeHost::Github,
            repo: "acme/web".into(),
            number: 1,
            title: "WEB-1 login".into(),
            url: String::new(),
            project_key: "WEB".into(),
            state,
            draft: false,
            review: None,
            checks: None,
            updated_at: "2026-11-10T10:00:00Z".into(),
            partial: None,
        }
    }

    fn partial(state: PrState) -> PrBadge {
        PrBadge { number: 2, partial: Some("the export".into()), ..pr(state) }
    }

    fn now() -> DateTime<Utc> {
        "2026-11-12T10:00:00Z".parse().unwrap()
    }

    fn drift(category: StatusCategory, since: &str, dev: DevSummary) -> Vec<DriftKind> {
        classify_drift(
            &DriftInput { category, review_after_merge: false, in_review: false, in_status_since: since, dev: &dev },
            DriftConfig::default(),
            now(),
        )
    }

    #[test]
    fn agreement_is_silent() {
        let dev = DevSummary { branches: 1, prs: vec![pr(PrState::Open)], ..Default::default() };

        assert!(drift(StatusCategory::InProgress, "2026-11-01T00:00:00Z", dev).is_empty());
        assert!(drift(StatusCategory::Done, "2026-11-01T00:00:00Z", DevSummary { prs: vec![pr(PrState::Merged)], ..Default::default() }).is_empty());
        assert!(drift(StatusCategory::Todo, "2026-01-01T00:00:00Z", DevSummary::default()).is_empty());
    }

    #[test]
    fn status_ahead_of_or_behind_the_code() {
        assert_eq!(
            drift(StatusCategory::Done, "", DevSummary { prs: vec![pr(PrState::Open)], ..Default::default() }),
            vec![DriftKind::DoneWithOpenPr]
        );
        assert_eq!(
            drift(StatusCategory::InProgress, "", DevSummary { prs: vec![pr(PrState::Merged)], ..Default::default() }),
            vec![DriftKind::MergedNotDone]
        );
        assert_eq!(drift(StatusCategory::Todo, "", DevSummary { prs: vec![pr(PrState::Open)], ..Default::default() }), vec![DriftKind::TodoWithCode]);
        assert_eq!(
            drift(StatusCategory::InProgress, "", DevSummary { prs: vec![pr(PrState::Closed)], ..Default::default() }),
            vec![DriftKind::ClosedUnmerged]
        );
    }

    #[test]
    fn in_progress_without_code_only_after_a_few_days() {
        assert_eq!(drift(StatusCategory::InProgress, "2026-11-05T10:00:00Z", DevSummary::default()), vec![DriftKind::NoCodeYet]);
        assert!(drift(StatusCategory::InProgress, "2026-11-11T10:00:00Z", DevSummary::default()).is_empty());
    }

    #[test]
    fn in_review_without_a_pull_request_at_once() {
        let review = |dev: DevSummary| {
            classify_drift(
                &DriftInput {
                    category: StatusCategory::InProgress,
                    review_after_merge: false,
                    in_review: true,
                    in_status_since: "2026-11-12T09:00:00Z",
                    dev: &dev,
                },
                DriftConfig::default(),
                now(),
            )
        };

        // Nothing at all, or only a branch and commits: there is nothing to review, from the first hour.
        assert_eq!(review(DevSummary::default()), vec![DriftKind::ReviewWithoutPr]);
        assert_eq!(review(DevSummary { branches: 1, commits: 3, ..Default::default() }), vec![DriftKind::ReviewWithoutPr]);
        // Only a closed one: still nothing to review, and the closed one is news of its own.
        assert_eq!(
            review(DevSummary { prs: vec![pr(PrState::Closed)], ..Default::default() }),
            vec![DriftKind::ReviewWithoutPr, DriftKind::ClosedUnmerged]
        );
        // An open pull request, a draft included, is what review is for.
        assert!(review(DevSummary { prs: vec![pr(PrState::Open)], ..Default::default() }).is_empty());
        assert!(review(DevSummary { prs: vec![PrBadge { draft: true, ..pr(PrState::Open) }], ..Default::default() }).is_empty());
        // Merged: "merged, not done" says it, not this.
        assert_eq!(review(DevSummary { prs: vec![pr(PrState::Merged)], ..Default::default() }), vec![DriftKind::MergedNotDone]);
        // The same issue in a status that is not for review waits the usual days.
        assert!(drift(StatusCategory::InProgress, "2026-11-12T09:00:00Z", DevSummary::default()).is_empty());
    }

    #[test]
    fn an_old_merged_pull_request_is_code_however_old() {
        let mut old = pr(PrState::Merged);
        old.updated_at = "2026-08-01T00:00:00Z".into();

        let kinds = drift(StatusCategory::InProgress, "2026-09-01T00:00:00Z", DevSummary { prs: vec![old], ..Default::default() });

        assert!(!kinds.contains(&DriftKind::NoCodeYet), "{kinds:?}");
    }

    #[test]
    fn open_pull_request_trouble() {
        let mut failing = pr(PrState::Open);
        failing.checks = Some(CheckState::Failing);
        failing.review = Some(ReviewState::ChangesRequested);
        failing.updated_at = "2026-10-01T00:00:00Z".into();

        assert_eq!(
            drift(StatusCategory::InProgress, "", DevSummary { prs: vec![failing], ..Default::default() }),
            vec![DriftKind::ChecksFailing, DriftKind::ChangesRequested, DriftKind::StalePr]
        );
    }

    #[test]
    fn merged_work_waiting_for_review_is_not_drift() {
        let dev = |prs: Vec<PrBadge>| DevSummary { prs, ..Default::default() };
        let review = |category, dev: &DevSummary| {
            classify_drift(
                &DriftInput { category, review_after_merge: true, in_review: false, in_status_since: "", dev },
                DriftConfig::default(),
                now(),
            )
        };

        assert!(review(StatusCategory::InProgress, &dev(vec![pr(PrState::Merged)])).is_empty());
        // A closed, unmerged pull request is still news there, and so is a failing open one.
        assert_eq!(review(StatusCategory::InProgress, &dev(vec![pr(PrState::Closed)])), vec![DriftKind::ClosedUnmerged]);
        let failing = PrBadge { checks: Some(CheckState::Failing), ..pr(PrState::Open) };
        assert_eq!(review(StatusCategory::InProgress, &dev(vec![failing])), vec![DriftKind::ChecksFailing]);
        // Plain in progress with nothing open left keeps the alarm.
        assert_eq!(drift(StatusCategory::InProgress, "", dev(vec![pr(PrState::Merged)])), vec![DriftKind::MergedNotDone]);
    }

    #[test]
    fn partly_delivered_work_is_a_softer_note() {
        let dev = |prs: Vec<PrBadge>| DevSummary { prs, ..Default::default() };

        // Only partial pull requests: not "code exists, not started", but a note of its own.
        assert_eq!(drift(StatusCategory::Todo, "", dev(vec![partial(PrState::Merged)])), vec![DriftKind::PartiallyDelivered]);
        assert_eq!(drift(StatusCategory::Todo, "", dev(vec![partial(PrState::Open)])), vec![DriftKind::PartiallyDelivered]);
        // A later pull request that delivers the rest counts as code again.
        assert_eq!(drift(StatusCategory::Todo, "", dev(vec![partial(PrState::Merged), pr(PrState::Merged)])), vec![DriftKind::TodoWithCode]);
        assert_eq!(drift(StatusCategory::InProgress, "", dev(vec![partial(PrState::Merged), pr(PrState::Merged)])), vec![DriftKind::MergedNotDone]);
        // Merged part of the work, issue in progress: they agree.
        assert!(drift(StatusCategory::InProgress, "", dev(vec![partial(PrState::Merged)])).is_empty());
        // A closed partial pull request is still closed without merging; done issues are left alone.
        assert_eq!(drift(StatusCategory::InProgress, "", dev(vec![partial(PrState::Closed)])), vec![DriftKind::ClosedUnmerged]);
        assert!(drift(StatusCategory::Done, "", dev(vec![partial(PrState::Merged)])).is_empty());
        assert!(drift(StatusCategory::Todo, "", dev(vec![partial(PrState::Closed)])).is_empty());
    }

    #[test]
    fn many_inputs_keep_their_order() {
        let merged = DevSummary { prs: vec![pr(PrState::Merged)], ..Default::default() };
        let empty = DevSummary::default();
        let inputs = [
            DriftInput { category: StatusCategory::InProgress, review_after_merge: false, in_review: false, in_status_since: "", dev: &merged },
            DriftInput { category: StatusCategory::Todo, review_after_merge: false, in_review: false, in_status_since: "", dev: &empty },
        ];

        assert_eq!(classify_drift_many(&inputs, DriftConfig::default(), now()), vec![vec![DriftKind::MergedNotDone], vec![]]);
    }
}
