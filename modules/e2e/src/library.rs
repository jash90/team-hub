//! The step library of a project (TEAM-84, `docs/e2e-jobs.md` → "The step library"): steps of
//! explorations saved once, without duplicates, each change kept as a version. Whether a step is
//! like one the library has is told here, without a model: by the words of the titles and the
//! letters of the instructions, leaving out the wording most of the project's steps share
//! (`Boilerplate`, TEAM-93). A step never holds a secret's value: a secret is named `{{NAME}}`,
//! and the value of one of the project's secrets is replaced with its name on every save. A change
//! or a merge written over a version that is no longer the latest is refused, never saved over the other.
//!
//! Each project has one built-in login step (`sign_in`) and one built-in upload step (`upload`,
//! TEAM-89), made when the library is first read or written: their text may change, they are never
//! deleted, and a scenario names the account the login step signs in as and the test file the
//! upload step uploads.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use hub_app::access::{project_access, project_access_by_id};
use hub_app::db::{query_all, query_one};
use hub_app::services::org_deletion;
use hub_app::{ApiError, ApiResult, App, AuthUser, Tx};
use hub_core::Id;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::model::run_by_id;
use crate::settings;
use crate::types::{
    E2eLibrary, E2eLibraryAlike, E2eLibraryCandidate, E2eLibraryDecision, E2eLibraryFromRun, E2eLibraryMatch, E2eLibraryNotice, E2eLibraryNoticeKind, E2eLibraryRevision, E2eLibrarySaved,
    E2eLibrarySimilar, E2eLibraryStep, E2eLibraryStepChoice, E2eLibraryStepInput, E2eLibraryStepKind, E2eLibraryStepSaved,
};

type Reply<T> = ApiResult<Json<T>>;

/// The most steps a project's library holds, the login step included.
pub const MAX_STEPS: i64 = 1000;
/// The longest title and instruction: those of a step of an exploration (`exploreStep` of e2e's
/// `schema/report-v1.schema.json`).
pub const MAX_TITLE_CHARS: usize = 200;
pub const MAX_INSTRUCTION_CHARS: usize = 2000;
/// The most texts one request looks for, or steps of an exploration it saves.
pub const MAX_CANDIDATES: usize = 200;
/// How alike a step of the library and a text have to be (`similarity`) for the step to be offered.
pub const SIMILAR_AT_LEAST: f64 = 0.55;
/// The most steps of the library offered for one text.
pub const MAX_MATCHES: usize = 3;
/// The fewest texts (steps of the library and texts looked for), besides the two compared, whose
/// shared wording is told apart as boilerplate (`Boilerplate`).
pub const MIN_BOILERPLATE_TEXTS: usize = 4;
/// How alike two texts have to be as they are (`similarity`) to be near copies of each other, which
/// stay as alike as that whatever the other texts share (`Boilerplate`). Different steps of one
/// project that share its wording score about 0.6 to 0.7 as they are, a step and its duplicate in
/// other words about 0.8, and two steps that differ by a number 0.96.
pub const NEAR_COPY_AT_LEAST: f64 = 0.9;
/// The fewest characters of a secret whose value is looked for in a step's text: e2e takes no
/// shorter static secret (`docs/reference/security.mdx` → "Minimum length"), and a shorter value
/// would be found in ordinary words.
pub const MIN_SECRET_CHARS: usize = 6;

/// The built-in login step as it is made: its title is shown to people (Polish, the team's
/// language), its instruction goes to the model, with the account's user name and password as
/// parameters.
pub const SIGN_IN_TITLE: &str = "Zaloguj jako {konto}";
pub const SIGN_IN_INSTRUCTION: &str = "Sign out if someone is signed in, then sign in with the given user name and password";
/// The built-in upload step as it is made (TEAM-89): its title names the file a scenario picks for
/// it, its instruction goes to the model, followed by the file's path on the runner.
pub const UPLOAD_TITLE: &str = "Wczytaj plik {plik}";
pub const UPLOAD_INSTRUCTION: &str = "Upload the given file into the page's file input";

const NOT_AN_EXPLORATION: &str = "This run is no exploration: the library takes the steps of an exploration";
const NOTHING_CHOSEN: &str = "Pick at least one step to save to the library";
const NO_TITLE: &str = "A step needs a title";
const NO_INSTRUCTION: &str = "A step needs an instruction";
const TITLE_ONE_LINE: &str = "The title of a step is one line of plain text";
const INSTRUCTION_PLAIN: &str = "The instruction of a step is plain text";
const NO_TARGET: &str = "Pick the step of the library to use or to merge into";
const NOT_IN_LIBRARY: &str = "That step is not in the library of this project";
const MERGE_NEEDS_TEXT: &str = "Merging into a step needs the merged title and instruction";
const ONLY_PASSED: &str = "Only a step that passed is saved to the library";
const SIGN_IN_STAYS: &str = "The login step cannot be deleted; its text can be changed";
const UPLOAD_STAYS: &str = "The upload step cannot be deleted; its text can be changed";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/projects/{key}/library/steps", get(list).post(create))
        .route("/projects/{key}/library/steps/similar", post(similar))
        .route("/library/steps/{id}", get(read_step).put(update).delete(remove))
        .route("/library/steps/{id}/revisions", get(revisions))
        .route("/runs/{id}/library-steps", post(from_run))
}

// ---------- telling alike steps apart, without a model ----------

/// The text as it is compared: lowercase, without diacritics (`ł` too, which has none to take
/// off), every run of what is not a letter or a digit one space.
pub fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let mut space = true;

    for character in text.to_lowercase().nfd().filter(|character| !is_combining_mark(*character)) {
        let character = if character == 'ł' { 'l' } else { character };

        if character.is_alphanumeric() {
            folded.push(character);
            space = false;
        } else if !space {
            folded.push(' ');
            space = true;
        }
    }

    folded.trim_end().to_string()
}

fn words(text: &str) -> Vec<String> {
    fold(text).split(' ').filter(|word| !word.is_empty()).map(str::to_string).collect()
}

fn word_set(text: &str) -> HashSet<String> {
    words(text).into_iter().collect()
}

fn jaccard<T: Eq + std::hash::Hash>(a: &HashSet<T>, b: &HashSet<T>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }

    a.intersection(b).count() as f64 / a.union(b).count() as f64
}

/// How many of the words of two titles they share, of all they have (Jaccard); 0 when one has none.
pub fn word_overlap(a: &str, b: &str) -> f64 {
    jaccard(&word_set(a), &word_set(b))
}

/// The runs of three characters of a folded text, with a space before and after it.
fn trigrams(text: &str) -> HashSet<String> {
    let folded = fold(text);

    if folded.is_empty() {
        return HashSet::new();
    }

    let characters: Vec<char> = format!(" {folded} ").chars().collect();

    characters.windows(3).map(|window| window.iter().collect()).collect()
}

fn dice<T: Eq + std::hash::Hash>(a: &HashSet<T>, b: &HashSet<T>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }

    2.0 * a.intersection(b).count() as f64 / (a.len() + b.len()) as f64
}

/// How alike two instructions read, letter by letter (the Dice coefficient of their trigrams); 0
/// when one is blank.
pub fn letter_overlap(a: &str, b: &str) -> f64 {
    dice(&trigrams(a), &trigrams(b))
}

/// How alike two steps are, from 0 to 1: the more alike of their titles (by words) and their
/// instructions (by letters).
pub fn similarity(a_title: &str, a_instruction: &str, b_title: &str, b_instruction: &str) -> f64 {
    word_overlap(a_title, b_title).max(letter_overlap(a_instruction, b_instruction))
}

/// The wording a project's steps repeat ("Open the page https://…, upload the sample file, click …
/// and check that the downloaded file …"), which made different steps of one project score 0.6
/// alike: two texts are compared without the title words and instruction trigrams that more than
/// half of the other texts at hand share (`Boilerplate::similarity`), so they are alike by what
/// they say of their own. The two compared are left out of the count, and two near copies of each
/// other (`NEAR_COPY_AT_LEAST` alike as they are) are compared as they are: near copies, however
/// many of the texts they are, never make their own wording boilerplate. Variants that differ more
/// than that and are most of the texts still can: by their words alone they cannot be told from a
/// project's wording. Told only when `MIN_BOILERPLATE_TEXTS` or more other texts are there: fewer
/// tell nothing of a project's wording.
///
/// Scoring a pair allocates nothing (TEAM-101): each text is made once into the sorted ids of its
/// title words and instruction trigrams, each with its `Wording` (`Boilerplate::text`), so a pair
/// is one walk along both. A request at the caps compares 1000 steps with 200 texts and the texts
/// with each other.
#[derive(Debug, Clone, Default)]
pub struct Boilerplate {
    /// How many of the texts have each title word, and each instruction trigram.
    words: Counted,
    grams: Counted,
    /// How many texts there are.
    texts: usize,
}

/// Tokens (title words, or instruction trigrams) by id, and how many of the texts have each.
#[derive(Debug, Clone, Default)]
struct Counted {
    ids: HashMap<String, u32>,
    counts: Vec<usize>,
}

impl Counted {
    /// The id of `token`, a new one (had by no text) when it was never seen.
    fn id(&mut self, token: String) -> u32 {
        let next = self.counts.len() as u32;
        let id = *self.ids.entry(token).or_insert(next);

        if id == next {
            self.counts.push(0);
        }

        id
    }
}

/// Whether a token of a text compared is wording of its own or the project's, by how many of the
/// other texts have it: the project's when more than half of them do. Whether the other text
/// compared has it too changes how many others do by one, so a token can be the text's own only
/// when both texts have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wording {
    /// The text's own, whichever the other text.
    Own,
    /// The text's own when the other text has it too, else the project's.
    OwnWhenShared,
    /// The project's, whichever the other text.
    Project,
}

/// The tokens of a text: their ids, ascending, each with its `Wording`, and how many are `Own`.
#[derive(Debug, Clone, Default)]
struct Tokens {
    ids: Vec<(u32, Wording)>,
    own: usize,
}

/// What two texts' tokens have in common: how many each has, how many both have, and the same of
/// their wording of their own.
#[derive(Debug, Clone, Copy, Default)]
struct Overlap {
    a: usize,
    b: usize,
    both: usize,
    own_a: usize,
    own_b: usize,
    own_both: usize,
}

impl Tokens {
    /// One walk along both, allocating nothing.
    fn overlap(&self, other: &Tokens) -> Overlap {
        let (mut both, mut own_both, mut shared_when_both) = (0, 0, 0);
        let (mut at, mut other_at) = (0, 0);

        while at < self.ids.len() && other_at < other.ids.len() {
            let (id, wording) = self.ids[at];
            let other_id = other.ids[other_at].0;

            if id < other_id {
                at += 1;
            } else if other_id < id {
                other_at += 1;
            } else {
                both += 1;
                match wording {
                    Wording::Own => own_both += 1,
                    Wording::OwnWhenShared => shared_when_both += 1,
                    Wording::Project => {}
                }
                at += 1;
                other_at += 1;
            }
        }

        Overlap {
            a: self.ids.len(),
            b: other.ids.len(),
            both,
            own_a: self.own + shared_when_both,
            own_b: other.own + shared_when_both,
            own_both: own_both + shared_when_both,
        }
    }
}

impl Overlap {
    /// (each one's, both's) without the project's wording; as they are when either would be left
    /// with nothing, so a text of boilerplate alone is still like itself.
    fn own(&self) -> (usize, usize, usize) {
        match self.own_a == 0 || self.own_b == 0 {
            true => (self.a, self.b, self.both),
            false => (self.own_a, self.own_b, self.own_both),
        }
    }

    fn whole(&self) -> (usize, usize, usize) {
        (self.a, self.b, self.both)
    }
}

/// `jaccard` of two sets of `a` and `b` items that share `both`.
fn jaccard_of((a, b, both): (usize, usize, usize)) -> f64 {
    if a == 0 || b == 0 {
        return 0.0;
    }

    both as f64 / (a + b - both) as f64
}

/// `dice` of two sets of `a` and `b` items that share `both`.
fn dice_of((a, b, both): (usize, usize, usize)) -> f64 {
    if a == 0 || b == 0 {
        return 0.0;
    }

    2.0 * both as f64 / (a + b) as f64
}

/// The wording of a token that `count` of `texts` have, the text compared among them: the other
/// texts are all but the two compared, and too few of them (under `MIN_BOILERPLATE_TEXTS`) tell
/// nothing of a project's wording.
fn wording(texts: usize, count: usize) -> Wording {
    let others = texts.saturating_sub(2);

    // Other texts that have it: all that do but this one, and but the other compared when it has
    // it too.
    if others < MIN_BOILERPLATE_TEXTS || 2 * count.saturating_sub(1) <= others {
        Wording::Own
    } else if 2 * count.saturating_sub(2) > others {
        Wording::Project
    } else {
        Wording::OwnWhenShared
    }
}

/// `tokens` of a text as ids of `counted` (of `texts` texts), ascending, each with its wording.
fn tokens(texts: usize, counted: &mut Counted, tokens: HashSet<String>) -> Tokens {
    let mut ids: Vec<(u32, Wording)> = tokens
        .into_iter()
        .map(|token| {
            let id = counted.id(token);

            (id, wording(texts, counted.counts[id as usize]))
        })
        .collect();
    ids.sort_unstable_by_key(|(id, _)| *id);
    let own = ids.iter().filter(|(_, wording)| *wording == Wording::Own).count();

    Tokens { ids, own }
}

/// A text as `Boilerplate` scores it (`Boilerplate::text`).
#[derive(Debug, Clone, Default)]
pub struct ScoredText {
    words: Tokens,
    grams: Tokens,
}

impl Boilerplate {
    /// From the (title, instruction) of every text of the project at hand: its library's steps and
    /// the texts looked for. Two texts compared later are to be among them.
    pub fn of<'a>(texts: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut counted = Self::default();

        for (title, instruction) in texts {
            counted.texts += 1;

            for word in word_set(title) {
                let id = counted.words.id(word);
                counted.words.counts[id as usize] += 1;
            }

            for gram in trigrams(instruction) {
                let id = counted.grams.id(gram);
                counted.grams.counts[id as usize] += 1;
            }
        }

        counted
    }

    /// A text made ready to be scored against others (`score`), once. A token no text counted had
    /// gets an id of its own, which no other text shares unless it has that token too.
    pub fn text(&mut self, title: &str, instruction: &str) -> ScoredText {
        ScoredText { words: tokens(self.texts, &mut self.words, word_set(title)), grams: tokens(self.texts, &mut self.grams, trigrams(instruction)) }
    }

    /// `similarity` of the words of the titles and the trigrams of the instructions, as sets, without
    /// the boilerplate, unless the two are near copies: whole counts, so a score near
    /// `SIMILAR_AT_LEAST` comes out the same every time. Allocates nothing.
    pub fn score(&self, a: &ScoredText, b: &ScoredText) -> f64 {
        let (words, grams) = (a.words.overlap(&b.words), a.grams.overlap(&b.grams));
        let whole = jaccard_of(words.whole()).max(dice_of(grams.whole()));

        if whole >= NEAR_COPY_AT_LEAST {
            return whole;
        }

        jaccard_of(words.own()).max(dice_of(grams.own()))
    }

    /// How alike two of the texts are, from 0 to 1, as `similarity` tells it but without the boilerplate.
    pub fn similarity(&mut self, a_title: &str, a_instruction: &str, b_title: &str, b_instruction: &str) -> f64 {
        let (a, b) = (self.text(a_title, a_instruction), self.text(b_title, b_instruction));

        self.score(&a, &b)
    }
}

/// The accounts whose password the text holds as e2e writes a redacted one: `<secret:NAME.password>`
/// (`credentials.user(NAME).password`, `docs/authentication.mdx`).
pub fn password_accounts(text: &str) -> Vec<String> {
    markers(text)
        .into_iter()
        .filter_map(|(_, _, name)| name.strip_suffix(".password").filter(|account| !account.is_empty()).map(str::to_string))
        .fold(Vec::new(), |mut accounts, account| {
            if !accounts.contains(&account) {
                accounts.push(account);
            }

            accounts
        })
}

/// Whether a step signs in: its words say so (in Polish or English), or it types an account's password.
pub fn looks_like_sign_in(title: &str, instruction: &str) -> bool {
    let text = format!("{title}\n{instruction}");

    if !password_accounts(&text).is_empty() {
        return true;
    }

    let words = words(&text);

    words.iter().any(|word| matches!(word.as_str(), "zaloguj" | "zalogowac" | "login" | "signin"))
        || words.windows(2).any(|pair| matches!((pair[0].as_str(), pair[1].as_str()), ("log", "in") | ("sign", "in")))
}

// ---------- secrets in a step's text ----------

/// A name a secret of the project can have (`settings::checked_name`): letters, digits and `_`,
/// not starting with a digit.
fn is_secret_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// The secrets a text names, `{{NAME}}`, each once, in order.
pub fn secret_refs(text: &str) -> Vec<String> {
    let mut names = Vec::new();

    for (_, _, name) in references(text) {
        if !names.contains(&name) {
            names.push(name);
        }
    }

    names
}

/// The `{{NAME}}` of a text, as (start, end, NAME) by byte.
fn references(text: &str) -> Vec<(usize, usize, String)> {
    let mut found = Vec::new();
    let mut from = 0;

    while let Some(open) = text[from..].find("{{").map(|at| at + from) {
        match text[open + 2..].find("}}").map(|at| at + open + 2) {
            Some(close) if is_secret_name(&text[open + 2..close]) => {
                found.push((open, close + 2, text[open + 2..close].to_string()));
                from = close + 2;
            }
            // `{{{NAME}}}` names NAME, as the web reads it (`secretSegments` of `library.ts`).
            _ => from = open + 1,
        }
    }

    found
}

/// The `<secret:NAME>` of a text, as (start, end, NAME) by byte: how e2e redacts a secret's value
/// in its reports (`docs/reference/security.mdx` → "Redaction").
fn markers(text: &str) -> Vec<(usize, usize, String)> {
    const OPEN: &str = "<secret:";
    let mut found = Vec::new();
    let mut from = 0;

    while let Some(open) = text[from..].find(OPEN).map(|at| at + from) {
        let start = open + OPEN.len();

        match text[start..].find('>').map(|at| at + start) {
            Some(close) if close > start && !text[start..close].contains(char::is_whitespace) && !text[start..close].contains('<') => {
                found.push((open, close + 1, text[start..close].to_string()));
                from = close + 1;
            }
            _ => from = start,
        }
    }

    found
}

/// What the project's secrets are, for a step's text: their names, and the values that are replaced
/// with their names (without the spaces around them, `MIN_SECRET_CHARS` or more, longest first). A
/// value that is a test account's login is no such value: a login stays plain (`docs/e2e-jobs.md`),
/// also when a secret still holds it, as the one an account named before TEAM-89 does. The password
/// of a test account (TEAM-89), which is none of the project's secrets, is looked for too and
/// written as e2e redacts it, `<secret:NAME.password>`: the login step signs in with it.
#[derive(Clone, Default)]
pub struct Secrets {
    pub names: BTreeSet<String>,
    /// (what replaces it, the value in ASCII lowercase, as it is looked for).
    values: Vec<(Hidden, String)>,
}

/// What a value found in a step's text is written as. Of two equal values, a password comes first:
/// an account's password kept in a secret before TEAM-89 too is typed by the login step.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Hidden {
    /// The password of the test account NAME: `<secret:NAME.password>`.
    Password(String),
    /// The project's secret NAME: `{{NAME}}`.
    Secret(String),
}

/// A value found in a text (`Secrets::values_in`), by whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueIn {
    /// The value of the project's secret NAME.
    Secret(String),
    /// The password of the test account NAME.
    Password(String),
}

impl Hidden {
    fn written(&self) -> String {
        match self {
            Self::Secret(name) => reference(name),
            Self::Password(account) => format!("<secret:{account}.password>"),
        }
    }
}

/// Names only: a debug print never shows a value.
impl fmt::Debug for Secrets {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hidden: Vec<&Hidden> = self.values.iter().map(|(hidden, _)| hidden).collect();

        formatter.debug_struct("Secrets").field("names", &self.names).field("values", &hidden).finish()
    }
}

impl Secrets {
    /// From the project's secrets (name, value), its accounts' logins, and its accounts' passwords
    /// (account, password).
    pub fn new(
        values: impl IntoIterator<Item = (String, String)>,
        logins: impl IntoIterator<Item = String>,
        passwords: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        let logins: BTreeSet<String> = logins.into_iter().map(|login| login.trim().to_ascii_lowercase()).filter(|login| !login.is_empty()).collect();
        let mut names = BTreeSet::new();
        let mut replaced = Vec::new();
        let mut look_for = |hidden: Hidden, value: &str| {
            // A value saved with a space around it is still found where the text ends or goes on with punctuation.
            let value = value.trim();

            if value.chars().count() >= MIN_SECRET_CHARS && !logins.contains(&value.to_ascii_lowercase()) {
                replaced.push((hidden, value.to_ascii_lowercase()));
            }
        };

        for (name, value) in values {
            look_for(Hidden::Secret(name.clone()), &value);
            names.insert(name);
        }

        for (account, password) in passwords {
            look_for(Hidden::Password(account), &password);
        }

        replaced.sort_by(|(a_hidden, a), (b_hidden, b)| b.len().cmp(&a.len()).then_with(|| a_hidden.cmp(b_hidden)));

        Self { names, values: replaced }
    }

    /// Every place of every value in `text`, as (start, end, what it is) by byte, by start and the
    /// longest first.
    fn places(&self, text: &str) -> Vec<(usize, usize, &Hidden)> {
        let lower = text.to_ascii_lowercase();
        let mut found: Vec<(usize, usize, &Hidden)> = Vec::new();

        for (hidden, value) in &self.values {
            let step = value.chars().next().map_or(1, char::len_utf8);
            let mut from = 0;

            while let Some(at) = lower[from..].find(value.as_str()).map(|at| at + from) {
                found.push((at, at + value.len(), hidden));
                from = at + step;
            }
        }

        found.sort_by(|(a_start, a_end, _), (b_start, b_end, _)| a_start.cmp(b_start).then(b_end.cmp(a_end)));

        found
    }

    /// The secrets and test accounts whose value (password) `text` holds as it is, each once, in
    /// the order they are first found: for a text no value is ever replaced in, only refused with
    /// one (the name and description of a scenario). A name is told, never a value.
    pub fn values_in(&self, text: &str) -> Vec<ValueIn> {
        let mut found: Vec<ValueIn> = Vec::new();

        for (_, _, hidden) in self.places(text) {
            let value = match hidden {
                Hidden::Secret(name) => ValueIn::Secret(name.clone()),
                Hidden::Password(account) => ValueIn::Password(account.clone()),
            };

            if !found.contains(&value) {
                found.push(value);
            }
        }

        found
    }

    /// What tells these secrets from others, for a result kept while they stay the same
    /// (`metrics::project_findings`): a hash of their names and values, never the values.
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        self.names.hash(&mut hasher);
        self.values.hash(&mut hasher);

        hasher.finish()
    }

    /// The project's secrets and its accounts' passwords: decrypted here, and only to be looked for.
    pub fn of_project(app: &App, connection: &Connection, project_id: Id) -> ApiResult<Self> {
        let values = settings::secret_values(app, connection, project_id)?;
        let logins = settings::load(connection, project_id)?.accounts.into_iter().map(|account| account.login);
        let passwords = settings::account_passwords(app, connection, project_id)?;

        Ok(Self::new(values, logins, passwords))
    }
}

enum Piece {
    /// Text a secret's value may be in.
    Open(String),
    /// The name of a secret of the project: `{{NAME}}`.
    Kept(String),
}

/// `{{NAME}}`.
fn reference(name: &str) -> String {
    format!("{{{{{name}}}}}")
}

/// The pieces of `open` with each value of a secret or a password in it replaced with what it is
/// written as (`Hidden`), and what replaced one added to `used`. Every place of every value is found
/// first: where two overlap, both are written, so no part of either stays.
fn replace_values<'a>(open: &str, secrets: &'a Secrets, used: &mut BTreeSet<&'a Hidden>) -> Vec<Piece> {
    let found = secrets.places(open);

    let mut pieces = Vec::new();
    let (mut at, mut next) = (0, 0);

    while next < found.len() {
        let (mut start, mut end, name) = found[next];
        let mut names = vec![name];
        next += 1;

        while next < found.len() && found[next].0 < end {
            if found[next].1 > end {
                end = found[next].1;
                names.push(found[next].2);
            }

            next += 1;
        }

        // A value written as a name, `{{VALUE}}`, is the name alone, unless another value starts in the braces.
        let braces_free = found.get(next).is_none_or(|(following, _, _)| *following >= end + 2);

        if names.len() == 1 && braces_free && start >= at + 2 && open[..start].ends_with("{{") && open[end..].starts_with("}}") {
            (start, end) = (start - 2, end + 2);
        }

        pieces.push(Piece::Open(open[at..start].to_string()));
        pieces.push(Piece::Kept(names.iter().map(|hidden| hidden.written()).collect()));
        used.extend(names);
        at = end;
    }

    pieces.push(Piece::Open(open[at..].to_string()));

    pieces
}

/// A step's text as it is saved: what e2e redacted as `<secret:NAME>` becomes `{{NAME}}`; the
/// value of a secret of the project becomes `{{NAME}}` too, also where it is written inside
/// `{{…}}` or `<secret:…>`, and a test account's password `<secret:ACCOUNT.password>`, as e2e
/// redacts it, which a notice tells to sign in with the login step instead; and what it should know
/// of the secrets it names. Only the name of a secret of the project is left unread for values. A
/// notice names a secret or an account, never a value.
pub fn normalise(text: &str, secrets: &Secrets) -> (String, Vec<(E2eLibraryNoticeKind, String)>) {
    let mut notices: Vec<(E2eLibraryNoticeKind, String)> = Vec::new();
    let mut note = |kind: E2eLibraryNoticeKind, name: &str| {
        if !notices.iter().any(|(had, named)| *had == kind && named == name) {
            notices.push((kind, name.to_string()));
        }
    };
    let mut pieces: Vec<Piece> = Vec::new();
    // The names of markers that are no secret of the project: told once the text is saved, if they are still names in it.
    let mut marked: Vec<String> = Vec::new();
    let mut open = String::new();
    let mut at = 0;

    for (start, end, name) in markers(text) {
        open.push_str(&text[at..start]);

        if secrets.names.contains(&name) {
            pieces.push(Piece::Open(std::mem::take(&mut open)));
            pieces.push(Piece::Kept(reference(&name)));
            note(E2eLibraryNoticeKind::SecretMarker, &name);
        } else if is_secret_name(&name) {
            open.push_str(&reference(&name));
            marked.push(name);
        } else {
            open.push_str(&text[start..end]);
        }

        at = end;
    }

    open.push_str(&text[at..]);
    pieces.push(Piece::Open(open));

    // `{{NAME}}` of a secret of the project stays as it is; any other is read for values.
    let pieces: Vec<Piece> = pieces
        .into_iter()
        .flat_map(|piece| match piece {
            Piece::Kept(kept) => vec![Piece::Kept(kept)],
            Piece::Open(open) => {
                let mut split = Vec::new();
                let mut at = 0;

                for (start, end, _) in references(&open).into_iter().filter(|(_, _, name)| secrets.names.contains(name)) {
                    split.push(Piece::Open(open[at..start].to_string()));
                    split.push(Piece::Kept(open[start..end].to_string()));
                    at = end;
                }

                split.push(Piece::Open(open[at..].to_string()));
                split
            }
        })
        .collect();

    let mut used = BTreeSet::new();
    let saved: String = pieces
        .into_iter()
        .flat_map(|piece| match piece {
            Piece::Kept(kept) => vec![Piece::Kept(kept)],
            Piece::Open(open) => replace_values(&open, secrets, &mut used),
        })
        .map(|piece| match piece {
            Piece::Open(text) | Piece::Kept(text) => text,
        })
        .collect();

    for (hidden, _) in secrets.values.iter().filter(|(hidden, _)| used.contains(hidden)) {
        if let Hidden::Secret(name) = hidden {
            note(E2eLibraryNoticeKind::SecretValue, name);
        }
    }

    let names = secret_refs(&saved);

    for name in marked.iter().filter(|name| names.contains(name)) {
        note(E2eLibraryNoticeKind::SecretMarker, name);
    }

    for account in password_accounts(&saved) {
        note(E2eLibraryNoticeKind::SignIn, &account);
    }

    for name in names {
        if !secrets.names.contains(&name) {
            note(E2eLibraryNoticeKind::UnknownSecret, &name);
        }
    }

    (saved, notices)
}

/// A text of a report shown to an AI agent (the MCP tools of `explorations`, TEAM-29) with every
/// value of a secret of the project written as its name, `{{NAME}}`, and every test account's
/// password as e2e redacts it, `<secret:ACCOUNT.password>`, as a saved step writes them
/// (`normalise`). What e2e redacted already (`<secret:NAME>`) is a name and stays as it came; a
/// value shorter than `MIN_SECRET_CHARS`, and an account's login, are not looked for.
pub fn redact(text: &str, secrets: &Secrets) -> String {
    let mut used = BTreeSet::new();

    replace_values(text, secrets, &mut used)
        .into_iter()
        .map(|piece| match piece {
            Piece::Open(text) | Piece::Kept(text) => text,
        })
        .collect()
}

// ---------- the text of a step ----------

/// A title and an instruction as they are saved: normalised (`normalise`), trimmed and checked.
fn checked(title: &str, instruction: &str, secrets: &Secrets, step_index: Option<i64>) -> ApiResult<(String, String, Vec<E2eLibraryNotice>)> {
    let (title, mut notes) = normalise(title.trim(), secrets);
    let (instruction, more) = normalise(instruction.trim(), secrets);

    for note in more {
        if !notes.contains(&note) {
            notes.push(note);
        }
    }

    if title.is_empty() {
        return Err(ApiError::bad_request(NO_TITLE));
    }

    if instruction.is_empty() {
        return Err(ApiError::bad_request(NO_INSTRUCTION));
    }

    if title.chars().any(char::is_control) {
        return Err(ApiError::bad_request(TITLE_ONE_LINE));
    }

    if instruction.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(ApiError::bad_request(INSTRUCTION_PLAIN));
    }

    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(ApiError::bad_request(format!("The title of a step can be at most {MAX_TITLE_CHARS} characters")));
    }

    if instruction.chars().count() > MAX_INSTRUCTION_CHARS {
        return Err(ApiError::bad_request(format!("The instruction of a step can be at most {MAX_INSTRUCTION_CHARS} characters")));
    }

    let notices = notes.into_iter().map(|(kind, name)| E2eLibraryNotice { kind, name, step_index }).collect();

    Ok((title, instruction, notices))
}

/// The title a step of an exploration without one is saved under: the first line of its
/// instruction as saved (`normalise`d, so that no part of a secret's value is cut into it), cut
/// short before a `{{NAME}}` the cut would split.
fn title_from(instruction: &str) -> String {
    let line = instruction.trim().lines().next().unwrap_or("").trim();
    let Some((cut, _)) = line.char_indices().nth(MAX_TITLE_CHARS) else {
        return line.to_string();
    };
    let cut = references(line).into_iter().find(|(start, end, _)| *start < cut && cut < *end).map_or(cut, |(start, _, _)| start);

    line[..cut].trim_end().to_string()
}

// ---------- the rows ----------

const STEP_COLUMNS: &str = "s.id, s.kind, s.title, s.instruction, s.version, s.source_run_id, s.source_step_index, s.created_at, s.updated_at, u.name, s.project_id,
     (SELECT count(DISTINCT ss.scenario_id) FROM e2e_library_scenario_step ss WHERE ss.step_id = s.id), s.stale_at, s.stale_run_id";

fn map_step(row: &rusqlite::Row) -> rusqlite::Result<(E2eLibraryStep, Id)> {
    let kind: String = row.get(1)?;

    Ok((
        E2eLibraryStep {
            id: row.get(0)?,
            kind: E2eLibraryStepKind::parse(&kind).unwrap_or(E2eLibraryStepKind::Act),
            title: row.get(2)?,
            instruction: row.get(3)?,
            version: row.get(4)?,
            source_run_id: row.get(5)?,
            source_step_index: row.get(6)?,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
            updated_by: row.get(9)?,
            used_in: row.get(11)?,
            stale_at: row.get(12)?,
            stale_run_id: row.get(13)?,
        },
        row.get(10)?,
    ))
}

/// A step of the library and its project.
fn step_by_id(connection: &Connection, id: Id) -> ApiResult<Option<(E2eLibraryStep, Id)>> {
    query_one(connection, &format!("SELECT {STEP_COLUMNS} FROM e2e_library_step s LEFT JOIN user u ON u.id = s.updated_by WHERE s.id = ?1"), [id], map_step)
}

/// The steps of a project's library, the login step first and the upload step second, then the oldest first.
pub fn steps_of(connection: &Connection, project_id: Id) -> ApiResult<Vec<E2eLibraryStep>> {
    let rows = query_all(
        connection,
        &format!(
            "SELECT {STEP_COLUMNS} FROM e2e_library_step s LEFT JOIN user u ON u.id = s.updated_by WHERE s.project_id = ?1
             ORDER BY s.kind = 'sign_in' DESC, s.kind = 'upload' DESC, s.id"
        ),
        [project_id],
        map_step,
    )?;

    Ok(rows.into_iter().map(|(step, _)| step).collect())
}

fn add_revision(tx: &Tx, step_id: Id, version: i64, kind: E2eLibraryStepKind, title: &str, instruction: &str, author: Option<(Option<Id>, Option<String>)>) -> ApiResult<()> {
    let (author_id, author_label) = author.unwrap_or_else(|| (tx.actor.user_id, tx.actor.label.clone()));

    tx.execute(
        "INSERT INTO e2e_library_step_revision (step_id, version, kind, title, instruction, author_id, author_label, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![step_id, version, kind.as_str(), title, instruction, author_id, author_label, &tx.now],
    )?;

    Ok(())
}

/// The project's built-in steps as they are made: the login step and the upload step.
const BUILT_IN: [(E2eLibraryStepKind, &str, &str); 2] =
    [(E2eLibraryStepKind::SignIn, SIGN_IN_TITLE, SIGN_IN_INSTRUCTION), (E2eLibraryStepKind::Upload, UPLOAD_TITLE, UPLOAD_INSTRUCTION)];

/// Makes the project's login step and upload step when it has not got them: no person made them,
/// so none is named. Each has a partial unique index of its own, so a project never has two.
pub fn ensure_built_in(tx: &Tx, project_id: Id) -> ApiResult<()> {
    for (kind, title, instruction) in BUILT_IN {
        let made = tx.execute(
            "INSERT OR IGNORE INTO e2e_library_step (project_id, kind, title, instruction, version, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
            (project_id, kind.as_str(), title, instruction, &tx.now),
        )?;

        if made == 1 {
            let id = tx.last_insert_rowid();
            add_revision(tx, id, 1, kind, title, instruction, Some((None, None)))?;
        }
    }

    Ok(())
}

fn has_built_in(connection: &Connection, project_id: Id) -> ApiResult<bool> {
    let had: i64 = connection.query_row(
        "SELECT count(DISTINCT kind) FROM e2e_library_step WHERE project_id = ?1 AND kind IN ('sign_in', 'upload')",
        [project_id],
        |row| row.get(0),
    )?;

    Ok(had == BUILT_IN.len() as i64)
}

/// Makes the built-in steps for a person who only reads the library, when one is missing. Nothing
/// the person reads depends on them being written now: an organization that may only be read (it
/// is to be deleted or suspended, `org_deletion::is_frozen`) lists its library without them.
fn ensure_built_in_on_read(app: &App, user: &AuthUser, project_id: Id) {
    let missing = app.read(|connection| Ok(!has_built_in(connection, project_id)? && !org_deletion::is_frozen(connection, user.org)?)).unwrap_or(false);

    if missing {
        if let Err(error) = app.write(user.actor(), |tx| ensure_built_in(tx, project_id)) {
            tracing::debug!("the built-in steps of project {project_id} were not made: {}", error.message);
        }
    }
}

/// A new step of the project's library, in its first version.
fn insert_step(tx: &Tx, project_id: Id, kind: E2eLibraryStepKind, title: &str, instruction: &str, source: Option<(Id, i64)>) -> ApiResult<Id> {
    let count: i64 = tx.query_row("SELECT count(*) FROM e2e_library_step WHERE project_id = ?1", [project_id], |row| row.get(0))?;

    if count >= MAX_STEPS {
        return Err(ApiError::conflict(format!("The library of a project holds at most {MAX_STEPS} steps")));
    }

    tx.execute(
        "INSERT INTO e2e_library_step (project_id, kind, title, instruction, version, source_run_id, source_step_index, created_by, created_at, updated_by, updated_at)
         VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?7, ?8)",
        rusqlite::params![project_id, kind.as_str(), title, instruction, source.map(|(run, _)| run), source.map(|(_, index)| index), tx.actor.user_id, &tx.now],
    )?;
    let id = tx.last_insert_rowid();
    add_revision(tx, id, 1, kind, title, instruction, None)?;

    Ok(id)
}

/// The step's text, changed: a new version of it, unless the text is what it is already.
fn change_text(tx: &Tx, step_id: Id, title: &str, instruction: &str) -> ApiResult<()> {
    let (kind, old_title, old_instruction, version): (String, String, String, i64) =
        tx.query_row("SELECT kind, title, instruction, version FROM e2e_library_step WHERE id = ?1", [step_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;

    if old_title == title && old_instruction == instruction {
        return Ok(());
    }

    let version = version + 1;
    tx.execute(
        "UPDATE e2e_library_step SET title = ?2, instruction = ?3, version = ?4, updated_by = ?5, updated_at = ?6 WHERE id = ?1",
        rusqlite::params![step_id, title, instruction, version, tx.actor.user_id, &tx.now],
    )?;

    add_revision(tx, step_id, version, E2eLibraryStepKind::parse(&kind).unwrap_or(E2eLibraryStepKind::Act), title, instruction, None)
}

/// Open pages of the project's library hear that it changed; what changed is read again.
pub(crate) fn announce(tx: &Tx, project_id: Id, step_ids: &[Id]) -> ApiResult<()> {
    tx.emit("e2e.library", Some(project_id), None, json!({ "stepIds": step_ids }))
}

/// A step of the library for `user`: one of a project they do not see is not found, and to change
/// one (`edit`) they have to be able to edit its project.
fn step_for(connection: &Connection, user: &AuthUser, id: Id, edit: bool) -> ApiResult<(E2eLibraryStep, Id)> {
    let (step, project_id) = step_by_id(connection, id)?.ok_or_else(|| ApiError::not_found("Step"))?;
    let access = project_access_by_id(connection, user, project_id).map_err(|_| ApiError::not_found("Step"))?;

    if edit {
        access.require_edit()?;
    }

    Ok((step, project_id))
}

/// A text written over `version` of a step that is at version `latest`: refused when it is another
/// (someone changed the step meanwhile, and their version stays, with every one before it); left
/// out, it goes over the latest.
fn over_latest(version: Option<i64>, latest: i64) -> ApiResult<()> {
    match version {
        Some(version) if version != latest => Err(ApiError::conflict(format!(
            "This step was changed meanwhile and is at version {latest} now: read it again and make the change over that version"
        ))),
        _ => Ok(()),
    }
}

/// A step of the project's library a step of an exploration is used as or merged into.
fn target_in(connection: &Connection, project_id: Id, target: Option<Id>) -> ApiResult<Id> {
    let target = target.ok_or_else(|| ApiError::bad_request(NO_TARGET))?;

    query_one(connection, "SELECT id FROM e2e_library_step WHERE id = ?1 AND project_id = ?2", (target, project_id), |row| row.get(0))?
        .ok_or_else(|| ApiError::bad_request(NOT_IN_LIBRARY))
}

// ---------- what the routes do ----------

/// Whether every word of a search is in the step's title or instruction, folded alike.
pub fn matches_search(step: &E2eLibraryStep, search: &str) -> bool {
    let text = fold(&format!("{}\n{}", step.title, step.instruction));

    words(search).iter().all(|word| text.contains(word.as_str()))
}

/// The library of project `key`, or the steps of it a search finds.
pub fn library(app: &App, user: &AuthUser, key: &str, search: Option<&str>) -> ApiResult<E2eLibrary> {
    let access = app.read(|connection| project_access(connection, user, key))?;
    ensure_built_in_on_read(app, user, access.id);

    app.read(|connection| {
        let mut steps = steps_of(connection, access.id)?;

        if let Some(search) = search.filter(|search| !search.trim().is_empty()) {
            steps.retain(|step| matches_search(step, search));
        }

        let secret_names = settings::load(connection, access.id)?.secret_names;

        Ok(E2eLibrary { steps, secret_names, can_edit: access.can_edit() })
    })
}

fn saved(connection: &Connection, step_id: Id, notices: Vec<E2eLibraryNotice>) -> ApiResult<E2eLibrarySaved> {
    let (step, _) = step_by_id(connection, step_id)?.ok_or_else(|| ApiError::not_found("Step"))?;

    Ok(E2eLibrarySaved { step, notices })
}

/// A step a person writes into project `key`'s library.
pub fn create_step(app: &App, user: &AuthUser, key: &str, input: &E2eLibraryStepInput) -> ApiResult<E2eLibrarySaved> {
    app.write(user.actor(), |tx| {
        let access = project_access(tx, user, key)?;
        access.require_edit()?;
        ensure_built_in(tx, access.id)?;

        let secrets = Secrets::of_project(tx.app(), tx, access.id)?;
        let (title, instruction, notices) = checked(&input.title, &input.instruction, &secrets, None)?;
        let id = insert_step(tx, access.id, E2eLibraryStepKind::Act, &title, &instruction, None)?;
        announce(tx, access.id, &[id])?;

        saved(tx, id, notices)
    })
}

/// A step's new text, as a new version; a built-in step stays what it is. A text written over a
/// version that is no longer the latest (`input.version`) is refused (`over_latest`).
pub fn update_step(app: &App, user: &AuthUser, id: Id, input: &E2eLibraryStepInput) -> ApiResult<E2eLibrarySaved> {
    app.write(user.actor(), |tx| {
        let (step, project_id) = step_for(tx, user, id, true)?;
        over_latest(input.version, step.version)?;

        let secrets = Secrets::of_project(tx.app(), tx, project_id)?;
        let (title, instruction, notices) = checked(&input.title, &input.instruction, &secrets, None)?;
        change_text(tx, id, &title, &instruction)?;
        announce(tx, project_id, &[id])?;

        saved(tx, id, notices)
    })
}

/// Deletes a step with its versions; a built-in step is never deleted, nor a step a scenario uses.
pub fn delete_step(app: &App, user: &AuthUser, id: Id) -> ApiResult<()> {
    app.write(user.actor(), |tx| {
        let (step, project_id) = step_for(tx, user, id, true)?;

        match step.kind {
            E2eLibraryStepKind::SignIn => return Err(ApiError::conflict(SIGN_IN_STAYS)),
            E2eLibraryStepKind::Upload => return Err(ApiError::conflict(UPLOAD_STAYS)),
            E2eLibraryStepKind::Act => {}
        }

        // A scenario keeps its steps by their library step: one it uses stays. The runs that
        // used it keep their own copy of its title (`e2e_library_run_step`).
        if step.used_in > 0 {
            return Err(ApiError::conflict(format!(
                "This step is used in scenarios of the library ({}): take it out of each of them before deleting it",
                step.used_in
            )));
        }

        tx.execute("DELETE FROM e2e_library_step WHERE id = ?1", [id])?;

        announce(tx, project_id, &[id])
    })
}

/// Every version of a step, newest first.
pub fn step_revisions(app: &App, user: &AuthUser, id: Id) -> ApiResult<Vec<E2eLibraryRevision>> {
    app.read(|connection| {
        step_for(connection, user, id, false)?;

        query_all(
            connection,
            "SELECT r.version, r.kind, r.title, r.instruction, coalesce(u.name, r.author_label), r.created_at
             FROM e2e_library_step_revision r LEFT JOIN user u ON u.id = r.author_id WHERE r.step_id = ?1 ORDER BY r.version DESC",
            [id],
            |row| {
                let kind: String = row.get(1)?;

                Ok(E2eLibraryRevision {
                    version: row.get(0)?,
                    kind: E2eLibraryStepKind::parse(&kind).unwrap_or(E2eLibraryStepKind::Act),
                    title: row.get(2)?,
                    instruction: row.get(3)?,
                    author: row.get(4)?,
                    created_at: row.get(5)?,
                })
            },
        )
    })
}

/// A redacted secret of a report named as a step names it, so that a text from a report and one
/// of the library compare alike.
fn as_saved(text: &str) -> String {
    normalise(text, &Secrets::default()).0
}

/// What the library of project `key` holds like each candidate (`Boilerplate::similarity`, the
/// project's boilerplate told from its library and the candidates together): up to `MAX_MATCHES`
/// of its steps, most alike first, and its login step when the candidate signs in; and up to
/// `MAX_MATCHES` of the candidates before it in the same request that are alike, as they would be
/// saved as steps of their own side by side otherwise.
pub fn similar_steps(app: &App, user: &AuthUser, key: &str, candidates: &[E2eLibraryCandidate]) -> ApiResult<Vec<E2eLibrarySimilar>> {
    if candidates.len() > MAX_CANDIDATES {
        return Err(ApiError::bad_request(format!("At most {MAX_CANDIDATES} steps can be looked for at once")));
    }

    let access = app.read(|connection| project_access(connection, user, key))?;
    ensure_built_in_on_read(app, user, access.id);
    let steps = app.read(|connection| steps_of(connection, access.id))?;
    let (sign_in, steps): (Vec<E2eLibraryStep>, Vec<E2eLibraryStep>) = steps.into_iter().partition(|step| step.kind == E2eLibraryStepKind::SignIn);
    // A candidate is read as far as a step of the library can be long.
    let capped = |text: &str, most: usize| -> String { text.chars().take(most).collect() };
    let raw: Vec<(String, String)> = candidates.iter().map(|candidate| (capped(&candidate.title, MAX_TITLE_CHARS), capped(&candidate.instruction, MAX_INSTRUCTION_CHARS))).collect();
    let saved: Vec<(String, String)> = raw.iter().map(|(title, instruction)| (as_saved(title), as_saved(instruction))).collect();
    let mut boilerplate =
        Boilerplate::of(steps.iter().map(|step| (step.title.as_str(), step.instruction.as_str())).chain(saved.iter().map(|(title, instruction)| (title.as_str(), instruction.as_str()))));
    // Each text made ready once, so scoring each pair allocates nothing.
    let library: Vec<ScoredText> = steps.iter().map(|step| boilerplate.text(&step.title, &step.instruction)).collect();
    let looked_for: Vec<ScoredText> = saved.iter().map(|(title, instruction)| boilerplate.text(title, instruction)).collect();
    let score = |a: &ScoredText, b: &ScoredText| boilerplate.score(a, b);
    let rounded = |score: f64| (score * 1000.0).round() / 1000.0;
    let as_match = |step: &E2eLibraryStep, score: f64| E2eLibraryMatch { step_id: step.id, version: step.version, title: step.title.clone(), instruction: step.instruction.clone(), score: rounded(score) };

    Ok(looked_for
        .iter()
        .enumerate()
        .map(|(at, candidate)| {
            let (raw_title, raw_instruction) = &raw[at];
            let (title, instruction) = &saved[at];
            let mut scored: Vec<(f64, &E2eLibraryStep)> =
                steps.iter().zip(&library).map(|(step, sets)| (score(candidate, sets), step)).filter(|(score, _)| *score >= SIMILAR_AT_LEAST).collect();
            scored.sort_by(|(a, a_step), (b, b_step)| b.total_cmp(a).then(a_step.id.cmp(&b_step.id)));
            let mut earlier: Vec<(f64, usize)> =
                looked_for[..at].iter().enumerate().map(|(index, other)| (score(candidate, other), index)).filter(|(score, _)| *score >= SIMILAR_AT_LEAST).collect();
            earlier.sort_by(|(a, a_index), (b, b_index)| b.total_cmp(a).then(a_index.cmp(b_index)));

            E2eLibrarySimilar {
                matches: scored.into_iter().take(MAX_MATCHES).map(|(score, step)| as_match(step, score)).collect(),
                sign_in: sign_in
                    .first()
                    .filter(|_| looks_like_sign_in(raw_title, raw_instruction))
                    .map(|step| as_match(step, similarity(title, instruction, &step.title, &step.instruction))),
                alike_in_request: earlier.into_iter().take(MAX_MATCHES).map(|(score, index)| E2eLibraryAlike { index: index as i64, score: rounded(score) }).collect(),
            }
        })
        .collect())
}

/// The steps of an exploration's record by their `index`.
fn steps_by_index(explore: &Value) -> HashMap<i64, &Value> {
    explore.get("steps").and_then(Value::as_array).into_iter().flatten().filter_map(|step| Some((step.get("index")?.as_i64()?, step))).collect()
}

fn text_of<'a>(step: &'a Value, field: &str) -> &'a str {
    step.get(field).and_then(Value::as_str).unwrap_or("")
}

/// Saves steps of the exploration of run `run_id` to its project's library, each as the person
/// decided: all of them in one transaction, so one that cannot be saved saves none. A step to save
/// as new that says what a step of the library already says (folded title and instruction alike,
/// one saved earlier in the same request included) is not saved again: that step is used, and the
/// answer says `existing`. A merge written over a version of its step that is no longer the latest
/// (`target_version`) is refused, naming the step of the exploration and the step merged into; a
/// merge earlier in the same request is no change of it.
pub fn save_from_run(app: &App, user: &AuthUser, run_id: Id, choices: &[E2eLibraryStepChoice]) -> ApiResult<E2eLibraryFromRun> {
    if choices.is_empty() {
        return Err(ApiError::bad_request(NOTHING_CHOSEN));
    }

    if choices.len() > MAX_CANDIDATES {
        return Err(ApiError::bad_request(format!("At most {MAX_CANDIDATES} steps can be saved at once")));
    }

    let mut seen = HashSet::new();

    if let Some(twice) = choices.iter().find(|choice| !seen.insert(choice.step_index)) {
        return Err(ApiError::bad_request(format!("Step {} is chosen twice", twice.step_index)));
    }

    app.write(user.actor(), |tx| {
        let (run, project_id) = run_by_id(tx, run_id)?.ok_or_else(|| ApiError::not_found("Run"))?;
        project_access_by_id(tx, user, project_id).map_err(|_| ApiError::not_found("Run"))?.require_edit()?;

        let explore: Option<String> = query_one(tx, "SELECT explore FROM e2e_run WHERE id = ?1", [run_id], |row| row.get(0))?.flatten();
        let explore = explore.and_then(|text| serde_json::from_str::<Value>(&text).ok()).filter(|_| run.explored).ok_or_else(|| ApiError::bad_request(NOT_AN_EXPLORATION))?;
        let by_index = steps_by_index(&explore);

        ensure_built_in(tx, project_id)?;

        let secrets = Secrets::of_project(tx.app(), tx, project_id)?;
        let said = |title: &str, instruction: &str| (fold(title), fold(instruction));
        let steps = steps_of(tx, project_id)?;
        // Each step's version and title as they were before this save: a merge earlier in it is no change.
        let before: HashMap<Id, (i64, String)> = steps.iter().map(|step| (step.id, (step.version, step.title.clone()))).collect();
        let mut library: Vec<(Id, (String, String))> = steps.into_iter().map(|step| (step.id, said(&step.title, &step.instruction))).collect();
        let mut outcome = E2eLibraryFromRun { saved: Vec::new(), notices: Vec::new() };

        for choice in choices {
            let index = choice.step_index;
            let step = by_index.get(&index).ok_or_else(|| ApiError::bad_request(format!("The exploration has no step {index}")))?;

            if text_of(step, "status") != "passed" {
                return Err(ApiError::bad_request(ONLY_PASSED));
            }

            let (step_id, decision) = match choice.decision {
                E2eLibraryDecision::Existing => (target_in(tx, project_id, choice.target_step_id)?, E2eLibraryDecision::Existing),
                E2eLibraryDecision::Merge => {
                    let target = target_in(tx, project_id, choice.target_step_id)?;
                    match (choice.target_version, before.get(&target)) {
                        (Some(version), Some((latest, title))) if version != *latest => {
                            return Err(ApiError::conflict(format!(
                                "Step {index} is merged into \"{title}\", which was changed meanwhile and is at version {latest} now: open the dialog again and merge into that version"
                            )));
                        }
                        _ => {}
                    }
                    let (Some(title), Some(instruction)) = (&choice.title, &choice.instruction) else {
                        return Err(ApiError::bad_request(MERGE_NEEDS_TEXT));
                    };
                    let (title, instruction, notices) = checked(title, instruction, &secrets, Some(index))?;
                    change_text(tx, target, &title, &instruction)?;
                    outcome.notices.extend(notices);

                    if let Some((_, text)) = library.iter_mut().find(|(id, _)| *id == target) {
                        *text = said(&title, &instruction);
                    }

                    (target, E2eLibraryDecision::Merge)
                }
                E2eLibraryDecision::New => {
                    let instruction = choice.instruction.as_deref().unwrap_or_else(|| text_of(step, "instruction"));
                    let title = match choice.title.as_deref().unwrap_or_else(|| text_of(step, "title")) {
                        title if title.trim().is_empty() => title_from(&normalise(instruction, &secrets).0),
                        title => title.to_string(),
                    };
                    let (title, instruction, notices) = checked(&title, instruction, &secrets, Some(index))?;
                    let text = said(&title, &instruction);

                    match library.iter().find(|(_, had)| *had == text) {
                        Some((id, _)) => (*id, E2eLibraryDecision::Existing),
                        None => {
                            outcome.notices.extend(notices);
                            let id = insert_step(tx, project_id, E2eLibraryStepKind::Act, &title, &instruction, Some((run_id, index)))?;
                            library.push((id, text));

                            (id, E2eLibraryDecision::New)
                        }
                    }
                }
            };

            outcome.saved.push(E2eLibraryStepSaved { step_index: index, decision, step_id });
        }

        let ids: Vec<Id> = outcome.saved.iter().map(|saved| saved.step_id).collect();
        announce(tx, project_id, &ids)?;

        Ok(outcome)
    })
}

// ---------- the routes ----------

#[derive(Deserialize, Default)]
#[serde(default)]
struct Search {
    q: Option<String>,
}

/// The project's library, for anyone who sees the project: `?q=` finds the steps with all its words.
async fn list(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Query(search): Query<Search>) -> Reply<E2eLibrary> {
    app.run(move |app| library(app, &user, &key, search.q.as_deref())).await.map(Json)
}

async fn create(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(input): Json<E2eLibraryStepInput>) -> Reply<E2eLibrarySaved> {
    app.run(move |app| create_step(app, &user, &key, &input)).await.map(Json)
}

async fn similar(State(app): State<App>, user: AuthUser, Path(key): Path<String>, Json(candidates): Json<Vec<E2eLibraryCandidate>>) -> Reply<Vec<E2eLibrarySimilar>> {
    app.run(move |app| similar_steps(app, &user, &key, &candidates)).await.map(Json)
}

async fn read_step(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<E2eLibraryStep> {
    app.run(move |app| app.read(|connection| step_for(connection, &user, id, false).map(|(step, _)| step))).await.map(Json)
}

/// A step's new text; to restore an older version, its text is sent, and becomes the newest.
async fn update(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(input): Json<E2eLibraryStepInput>) -> Reply<E2eLibrarySaved> {
    app.run(move |app| update_step(app, &user, id, &input)).await.map(Json)
}

async fn remove(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Value> {
    app.run(move |app| delete_step(app, &user, id)).await?;

    Ok(Json(Value::Null))
}

async fn revisions(State(app): State<App>, user: AuthUser, Path(id): Path<Id>) -> Reply<Vec<E2eLibraryRevision>> {
    app.run(move |app| step_revisions(app, &user, id)).await.map(Json)
}

async fn from_run(State(app): State<App>, user: AuthUser, Path(id): Path<Id>, Json(choices): Json<Vec<E2eLibraryStepChoice>>) -> Reply<E2eLibraryFromRun> {
    app.run(move |app| save_from_run(app, &user, id, &choices)).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The project's secrets, among them the two the account `admin` named before TEAM-89, which stay;
    /// `admin@example.com` is that account's login now.
    fn secrets() -> Secrets {
        Secrets::new(
            [
                ("ADMIN_PASSWORD".to_string(), "Tajne-Haslo-42".to_string()),
                ("ADMIN_USER".to_string(), "admin@example.com".to_string()),
                ("PIN".to_string(), "1234".to_string()),
                ("API_KEY".to_string(), "Tajne-Haslo-42-extra".to_string()),
            ],
            [" Admin@Example.com ".to_string()],
            [],
        )
    }

    #[test]
    fn text_is_folded_without_case_diacritics_and_punctuation() {
        assert_eq!(fold("  Zażółć gęślą JAŹŃ! "), "zazolc gesla jazn");
        assert_eq!(fold("Łódź — „Otwórz” koszyk…"), "lodz otworz koszyk");
        assert_eq!(fold("Add  item #3, then\tcheck"), "add item 3 then check");
        assert_eq!(fold("?!…"), "");
    }

    #[test]
    fn steps_that_say_the_same_are_alike_and_others_are_not() {
        // Polish, with and without diacritics and in other words around the same instruction.
        let polish = similarity("Dodaj produkt do koszyka", "Dodaj pierwszy produkt z listy do koszyka", "Dodaj produkt do koszyka", "Dodaj pierwszy produkt z listy do koszyka.");
        assert!(polish > 0.99, "{polish}");
        let without_marks = similarity("Zmień ilość w koszyku", "Zmień ilość produktu w koszyku na 3", "Zmien ilosc", "zmien ilosc produktu w koszyku na 3");
        assert!(without_marks >= SIMILAR_AT_LEAST, "{without_marks}");
        // `ł` has no diacritic to take off: it is folded by hand.
        assert!(similarity("Wyłącz", "Wyłącz powiadomienia w ustawieniach", "Wylacz", "Wylacz powiadomienia w ustawieniach") > 0.99);
        // English: the same instruction worded a little differently.
        let english = similarity("Change cart quantities", "Change the quantities in the cart and watch the total", "Cart quantities", "Change the quantities in the cart and check the total");
        assert!(english >= SIMILAR_AT_LEAST, "{english}");

        // Unrelated steps are not.
        let unrelated = similarity("Discount code", "Apply the code WELCOME10 at the cart", "Order history", "Open the order history from the account menu");
        assert!(unrelated < SIMILAR_AT_LEAST, "{unrelated}");
        let unrelated_polish = similarity("Wyloguj", "Wyloguj się z menu konta", "Dodaj produkt", "Dodaj produkt do koszyka");
        assert!(unrelated_polish < SIMILAR_AT_LEAST, "{unrelated_polish}");
    }

    /// The steps of `library-boilerplate.json` as (title, instruction).
    fn boilerplate_fixture() -> (Vec<(String, String)>, Value) {
        let fixture: Value = serde_json::from_str(include_str!("../tests/fixtures/library-boilerplate.json")).unwrap();
        let text = |step: &Value| (step["title"].as_str().unwrap().to_string(), step["instruction"].as_str().unwrap().to_string());
        let library = fixture["library"].as_array().unwrap().iter().map(text).collect();

        (library, fixture)
    }

    #[test]
    fn wording_every_step_of_a_project_repeats_does_not_make_different_steps_alike() {
        let (library, fixture) = boilerplate_fixture();
        let text = |key: &str| (fixture[key]["title"].as_str().unwrap().to_string(), fixture[key]["instruction"].as_str().unwrap().to_string());
        let (different, duplicate, near) = (text("different"), text("duplicate"), text("nearDuplicateOfDifferent"));
        let duplicate_of = fixture["duplicate"]["of"].as_u64().unwrap() as usize;
        let looked_for = [&different, &duplicate, &near];
        let mut boilerplate = Boilerplate::of(library.iter().chain(looked_for).map(|(title, instruction)| (title.as_str(), instruction.as_str())));

        // Compared as they are, the shared wording makes the new step a duplicate of every step (0.62 to 0.69).
        for (title, instruction) in &library {
            let plain = similarity(&different.0, &different.1, title, instruction);
            assert!(plain >= SIMILAR_AT_LEAST, "{title}: {plain}");
        }

        // Without it, it is like none of them, and the duplicate in other words only like its step.
        for (at, (title, instruction)) in library.iter().enumerate() {
            let score = boilerplate.similarity(&different.0, &different.1, title, instruction);
            assert!(score < 0.3, "{title}: {score}");

            let score = boilerplate.similarity(&duplicate.0, &duplicate.1, title, instruction);
            if at == duplicate_of {
                assert!(score >= SIMILAR_AT_LEAST, "{title}: {score}");
            } else {
                assert!(score < 0.3, "{title}: {score}");
            }
        }

        // Two texts of one request that say the same are alike; the others are not.
        assert!(boilerplate.similarity(&different.0, &different.1, &near.0, &near.1) >= SIMILAR_AT_LEAST);
        assert!(boilerplate.similarity(&different.0, &different.1, &duplicate.0, &duplicate.1) < 0.3);
        // A text is like itself, whatever it shares.
        assert_eq!(boilerplate.similarity(&library[0].0, &library[0].1, &library[0].0, &library[0].1), 1.0);
    }

    #[test]
    fn too_few_texts_tell_no_boilerplate_and_a_text_of_boilerplate_alone_is_still_like_itself() {
        let texts = [("Cart", "Open the cart"), ("Checkout", "Walk the checkout to the payment page"), ("Order history", "Open the order history")];
        let mut few = Boilerplate::of(texts);

        for (a_title, a_instruction) in texts {
            for (b_title, b_instruction) in texts {
                assert_eq!(few.similarity(a_title, a_instruction, b_title, b_instruction), similarity(a_title, a_instruction, b_title, b_instruction));
            }
        }

        // Every text the same: all of it is boilerplate, and two copies are still duplicates, never 0/0.
        let mut same = Boilerplate::of([("Cart", "Open the cart"); MIN_BOILERPLATE_TEXTS + 2]);
        assert_eq!(same.similarity("Cart", "Open the cart", "Cart", "Open the cart"), 1.0);
        assert_eq!(same.similarity("", "", "Cart", "Open the cart"), 0.0);
    }

    /// "Change quantity to N": near copies of one another (0.963 alike as they are).
    fn quantity(n: usize) -> (String, String) {
        (format!("Change quantity to {n}"), format!("Open the cart and change the quantity of the first item to {n}"))
    }

    #[test]
    fn near_copies_that_are_most_of_the_texts_stay_duplicates() {
        let upload = (UPLOAD_TITLE.to_string(), UPLOAD_INSTRUCTION.to_string());
        let checkout = ("Checkout".to_string(), "Walk the checkout to the payment page".to_string());
        let alike = |texts: &[(String, String)], copies: std::ops::Range<usize>| {
            let mut boilerplate = Boilerplate::of(texts.iter().map(|(title, instruction)| (title.as_str(), instruction.as_str())));

            for a in copies.clone() {
                for b in copies.clone().filter(|b| *b != a) {
                    let score = boilerplate.similarity(&texts[a].0, &texts[a].1, &texts[b].0, &texts[b].1);
                    assert!(score >= SIMILAR_AT_LEAST, "{} / {}: {score}", texts[a].0, texts[b].0);
                }
            }

            boilerplate
        };

        // A first save: the upload step, one step of the library and four near copies of it looked
        // for; or five near copies and the upload step alone. The copies are most of the texts, and
        // what they share is in more than half of the others, but it is no boilerplate of theirs.
        let mut texts = vec![upload.clone()];
        texts.extend((2..7).map(quantity));
        alike(&texts, 1..6);
        let mut texts = vec![upload.clone()];
        texts.extend((3..8).map(quantity));
        alike(&texts, 1..6);

        // Six near copies among two other steps: still alike, and still unlike the others.
        let mut texts = vec![upload, checkout];
        texts.extend((2..8).map(quantity));
        let mut boilerplate = alike(&texts, 2..8);
        for (title, instruction) in &texts[2..] {
            assert!(boilerplate.similarity(title, instruction, &texts[1].0, &texts[1].1) < SIMILAR_AT_LEAST);
        }

        // Among the project's other steps too, more of them than the boilerplate is told from.
        let (mut library, _) = boilerplate_fixture();
        let at = library.len();
        library.extend([2, 3, 5].map(quantity));
        alike(&library, at..at + 3);
    }

    #[test]
    fn the_two_texts_compared_never_count_as_the_others_sharing_a_word() {
        // Four other texts, so a word is boilerplate when more than two of them have it: "alpha" is
        // in the two compared and in two others, which is not more than half of the others.
        let mut texts = vec![("Alpha beta", ""), ("Alpha gamma", ""), ("Alpha one", ""), ("Alpha two", ""), ("Three", ""), ("Four", "")];
        let mut boilerplate = Boilerplate::of(texts.iter().copied());
        assert_eq!(boilerplate.similarity("Alpha beta", "", "Alpha gamma", ""), 1.0 / 3.0);

        // In three others it is boilerplate, and the two share nothing of their own.
        texts[4] = ("Alpha three", "");
        let mut boilerplate = Boilerplate::of(texts.iter().copied());
        assert_eq!(boilerplate.similarity("Alpha beta", "", "Alpha gamma", ""), 0.0);
    }

    #[test]
    fn a_blank_title_or_instruction_is_like_nothing() {
        assert_eq!(word_overlap("", "Checkout"), 0.0);
        assert_eq!(word_overlap("…", "…"), 0.0);
        assert_eq!(letter_overlap("", ""), 0.0);
        assert_eq!(similarity("", "", "", ""), 0.0);
        assert!(similarity("", "Walk the checkout to the payment page", "", "Walk the checkout to the payment page") > 0.99);
    }

    #[test]
    fn a_login_is_told_by_its_words_or_by_a_password() {
        assert!(looks_like_sign_in("Zaloguj się", "Zaloguj się jako administrator"));
        assert!(looks_like_sign_in("Logowanie", "Zalogować się na konto testowe"));
        assert!(looks_like_sign_in("Sign in", "Sign in with the saved test account"));
        assert!(looks_like_sign_in("Log in", "Log in as the owner"));
        assert!(looks_like_sign_in("Start", "Type <secret:owner.password> into the password field"));
        // Words that only hold the letters of one are no login.
        assert!(!looks_like_sign_in("Design in dark mode", "Open the design in the editor"));
        assert!(!looks_like_sign_in("Wyloguj", "Wyloguj się z menu konta"));
        assert!(!looks_like_sign_in("Cart", "Type <secret:API_KEY> into the field"));
        assert_eq!(password_accounts("<secret:owner.password> and <secret:owner.password>, <secret:.password>"), vec!["owner"]);
    }

    #[test]
    fn a_redacted_secret_becomes_its_name_and_a_password_of_an_account_stays_for_the_login_step() {
        let (text, notices) = normalise("Type <secret:ADMIN_PASSWORD> and <secret:owner.password> and <secret:codex.api-key>", &secrets());

        assert_eq!(text, "Type {{ADMIN_PASSWORD}} and <secret:owner.password> and <secret:codex.api-key>");
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretMarker, "ADMIN_PASSWORD".to_string()), (E2eLibraryNoticeKind::SignIn, "owner".to_string())]);
    }

    #[test]
    fn a_secret_value_becomes_its_name_but_not_a_login_or_a_short_value() {
        let (text, notices) = normalise("Sign in as admin@example.com with Tajne-Haslo-42, then tajne-haslo-42-EXTRA, PIN 1234", &secrets());

        // The longer value first; letters in any case; a login stays plain, though a secret from before
        // TEAM-89 still holds it; a short value is ordinary text.
        assert_eq!(text, "Sign in as admin@example.com with {{ADMIN_PASSWORD}}, then {{API_KEY}}, PIN 1234");
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretValue, "API_KEY".to_string()), (E2eLibraryNoticeKind::SecretValue, "ADMIN_PASSWORD".to_string())]);
        assert!(!text.contains("Tajne"));
    }

    #[test]
    fn a_text_shown_to_an_agent_names_each_secret_and_password_and_keeps_what_e2e_redacted() {
        let secrets = Secrets::new(
            [("SHOP_PASSWORD".to_string(), "Tajne-Haslo-42".to_string()), ("PIN".to_string(), "1234".to_string())],
            ["admin@example.com".to_string()],
            [("owner".to_string(), "Inne-Haslo-77".to_string())],
        );
        let text = "As admin@example.com type TAJNE-haslo-42, then Inne-Haslo-77, <secret:SHOP_PASSWORD>, {{Tajne-Haslo-42}} and PIN 1234";

        assert_eq!(
            redact(text, &secrets),
            "As admin@example.com type {{SHOP_PASSWORD}}, then <secret:owner.password>, <secret:SHOP_PASSWORD>, {{SHOP_PASSWORD}} and PIN 1234"
        );
        assert_eq!(redact("Nothing secret here", &secrets), "Nothing secret here");
        assert_eq!(redact("", &Secrets::default()), "");
    }

    #[test]
    fn names_already_written_stay_and_unknown_secrets_are_noticed() {
        let (text, notices) = normalise("Type {{ADMIN_PASSWORD}} then {{NOPE}} then {{ADMIN_USER}} then {{ not a name }} {{9X}}", &secrets());

        assert_eq!(text, "Type {{ADMIN_PASSWORD}} then {{NOPE}} then {{ADMIN_USER}} then {{ not a name }} {{9X}}");
        // A secret that held an account's user name before TEAM-89 is a secret like any other now.
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::UnknownSecret, "NOPE".to_string())]);
        assert_eq!(secret_refs("{{A}} {{B_2}} {{A}} {{}} {{x y}}"), vec!["A", "B_2"]);
        assert_eq!(secret_refs("{{{C}}} and {{{{D}}"), vec!["C", "D"]);
    }

    #[test]
    fn a_typed_account_password_is_written_as_e2e_redacts_it_and_asks_for_the_login_step() {
        // The account's password is its own (TEAM-89), none of the project's secrets.
        let secrets = Secrets::new(
            [("API_KEY".to_string(), "sk-test-123456".to_string())],
            ["owner@example.com".to_string()],
            [("owner".to_string(), "Hunter2-Hunter2".to_string()), ("short".to_string(), "abc".to_string())],
        );
        let (text, notices) = normalise("Sign in as owner@example.com with hunter2-HUNTER2, or {{Hunter2-Hunter2}}, then use sk-test-123456 and abc", &secrets);

        assert_eq!(text, "Sign in as owner@example.com with <secret:owner.password>, or <secret:owner.password>, then use {{API_KEY}} and abc");
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretValue, "API_KEY".to_string()), (E2eLibraryNoticeKind::SignIn, "owner".to_string())]);
        assert!(!secrets.names.contains("owner"), "a password is no secret a step can name");
        assert!(!format!("{text}{notices:?}{secrets:?}").to_lowercase().contains("hunter2"));
        // Saved again, it stays as it is.
        assert_eq!(normalise(&text, &secrets).0, text);
        assert!(looks_like_sign_in("Start", &text));
    }

    #[test]
    fn a_value_inside_a_name_already_written_is_left_alone() {
        let secrets = Secrets::new([("SECRET".to_string(), "SECRET".to_string())], [], []);
        let (text, notices) = normalise("{{SECRET}} and SECRET and <secret:SECRET>", &secrets);

        assert_eq!(text, "{{SECRET}} and {{SECRET}} and {{SECRET}}");
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretMarker, "SECRET".to_string()), (E2eLibraryNoticeKind::SecretValue, "SECRET".to_string())]);
    }

    #[test]
    fn a_text_is_checked_after_its_secrets_are_named() {
        let (title, instruction, notices) = checked("  Pay  ", " Pay with Tajne-Haslo-42 \n then confirm ", &secrets(), Some(4)).unwrap();
        assert_eq!((title.as_str(), instruction.as_str()), ("Pay", "Pay with {{ADMIN_PASSWORD}} \n then confirm"));
        assert_eq!(notices, vec![E2eLibraryNotice { kind: E2eLibraryNoticeKind::SecretValue, name: "ADMIN_PASSWORD".to_string(), step_index: Some(4) }]);

        assert_eq!(checked(" ", "x", &secrets(), None).unwrap_err().message, NO_TITLE);
        assert_eq!(checked("x", " ", &secrets(), None).unwrap_err().message, NO_INSTRUCTION);
        assert_eq!(checked("a\nb", "x", &secrets(), None).unwrap_err().message, TITLE_ONE_LINE);
        assert_eq!(checked("x", "a\u{7}b", &secrets(), None).unwrap_err().message, INSTRUCTION_PLAIN);
        assert!(checked(&"t".repeat(MAX_TITLE_CHARS), &"i".repeat(MAX_INSTRUCTION_CHARS), &secrets(), None).is_ok());
        assert!(checked(&"t".repeat(MAX_TITLE_CHARS + 1), "x", &secrets(), None).is_err());
        assert!(checked("x", &"i".repeat(MAX_INSTRUCTION_CHARS + 1), &secrets(), None).is_err());
        assert_eq!(title_from("  First line of it\nsecond"), "First line of it");
    }

    #[test]
    fn a_value_written_as_a_name_or_inside_a_marker_is_replaced_and_never_noticed() {
        // A token shaped like a secret's name: a value, not a name of the project.
        let secrets = Secrets::new([("GH_TOKEN".to_string(), "ghp_AbC123xyz".to_string()), ("PW".to_string(), "Tajne-Haslo-42".to_string())], [], []);
        let (text, notices) = normalise("Use {{ghp_AbC123xyz}}, <secret:GHP_abc123XYZ>, <secret:admin:Tajne-Haslo-42> and {{GH_TOKEN}}", &secrets);

        assert_eq!(text, "Use {{GH_TOKEN}}, {{GH_TOKEN}}, <secret:admin:{{PW}}> and {{GH_TOKEN}}");
        // Told longest value first, as every value is.
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretValue, "PW".to_string()), (E2eLibraryNoticeKind::SecretValue, "GH_TOKEN".to_string())]);
        assert!(!format!("{text}{notices:?}").to_lowercase().contains("ghp_abc123xyz"));

        // A marker of a name the project does not have is still that name, and told as both.
        let (text, notices) = normalise("Type <secret:GONE>", &secrets);
        assert_eq!(text, "Type {{GONE}}");
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretMarker, "GONE".to_string()), (E2eLibraryNoticeKind::UnknownSecret, "GONE".to_string())]);
    }

    #[test]
    fn two_values_that_overlap_leave_no_part_of_either() {
        let secrets = Secrets::new([("A".to_string(), "abcdefgh".to_string()), ("B".to_string(), "efghijkl".to_string())], [], []);
        let (text, notices) = normalise("Type abcdefghijkl, then aaefghijkl", &secrets);

        assert_eq!(text, "Type {{A}}{{B}}, then aa{{B}}");
        assert_eq!(notices, vec![(E2eLibraryNoticeKind::SecretValue, "A".to_string()), (E2eLibraryNoticeKind::SecretValue, "B".to_string())]);
    }

    #[test]
    fn a_value_that_starts_in_the_braces_of_another_value_written_as_a_name_is_replaced_too() {
        let secrets = Secrets::new([("A".to_string(), "abcdefgh".to_string()), ("B".to_string(), "}}xyz12".to_string())], [], []);
        let (text, _) = normalise("Type {{abcdefgh}}xyz12", &secrets);

        assert_eq!(text, "Type {{{{A}}{{B}}");
        assert!(!text.contains("abcdefgh") && !text.contains("xyz12"));
    }

    #[test]
    fn a_value_saved_with_spaces_around_it_is_found_at_the_edge_of_a_text() {
        let secrets = Secrets::new([("PW".to_string(), " Tajne-Haslo-42 ".to_string())], [], []);

        assert_eq!(normalise("Tajne-Haslo-42", &secrets).0, "{{PW}}");
        assert_eq!(normalise("Type Tajne-Haslo-42.", &secrets).0, "Type {{PW}}.");
        // Without its spaces it is too short to be looked for.
        assert_eq!(normalise("abc12", &Secrets::new([("PIN".to_string(), " abc12 ".to_string())], [], [])).0, "abc12");
    }

    #[test]
    fn a_debug_print_of_the_secrets_shows_no_value() {
        let printed = format!("{:?}", secrets());

        assert!(printed.contains("ADMIN_PASSWORD"), "{printed}");
        assert!(!printed.to_lowercase().contains("tajne"), "{printed}");
    }

    #[test]
    fn a_title_cut_from_an_instruction_does_not_split_a_name() {
        let (instruction, _) = normalise(&format!("{}Tajne-Haslo-42 and on", "x".repeat(194)), &secrets());
        let title = title_from(&instruction);

        assert_eq!(title, "x".repeat(194));
        let short = title_from(&format!("{} {{{{ADMIN_PASSWORD}}}}", "y".repeat(150)));
        assert!(short.ends_with("{{ADMIN_PASSWORD}}"), "{short}");
        assert_eq!(title_from(&"z".repeat(MAX_TITLE_CHARS + 5)).chars().count(), MAX_TITLE_CHARS);
    }

    /// How the scoring of TEAM-93 scored two texts, before each text was made ready once (four new
    /// sets per pair), and which of its ways out it took: (score, near copies, too few other texts,
    /// a side left with nothing). What `Boilerplate::score` must give, to the bit.
    fn reference_score(boilerplate: &Boilerplate, a: (&str, &str), b: (&str, &str)) -> (f64, bool, bool, bool) {
        let count = |counted: &Counted, token: &String| counted.ids.get(token).map_or(0, |id| counted.counts[*id as usize]);
        let mut fell_back = false;
        let mut without = |a: &HashSet<String>, b: &HashSet<String>, counted: &Counted| -> (HashSet<String>, HashSet<String>) {
            let others = boilerplate.texts.saturating_sub(2);
            if others < MIN_BOILERPLATE_TEXTS {
                return (a.clone(), b.clone());
            }
            let shared = |token: &String| 2 * count(counted, token).saturating_sub(usize::from(a.contains(token)) + usize::from(b.contains(token))) > others;
            let (own_a, own_b): (HashSet<String>, HashSet<String>) = (a.iter().filter(|token| !shared(token)).cloned().collect(), b.iter().filter(|token| !shared(token)).cloned().collect());
            if own_a.is_empty() || own_b.is_empty() {
                fell_back = true;
                (a.clone(), b.clone())
            } else {
                (own_a, own_b)
            }
        };
        let (a_words, a_grams, b_words, b_grams) = (word_set(a.0), trigrams(a.1), word_set(b.0), trigrams(b.1));
        let whole = jaccard(&a_words, &b_words).max(dice(&a_grams, &b_grams));
        let few = boilerplate.texts.saturating_sub(2) < MIN_BOILERPLATE_TEXTS;
        if whole >= NEAR_COPY_AT_LEAST {
            return (whole, true, few, false);
        }
        let (own_a, own_b) = without(&a_words, &b_words, &boilerplate.words);
        let titles = jaccard(&own_a, &own_b);
        let (own_a, own_b) = without(&a_grams, &b_grams, &boilerplate.grams);
        let score = titles.max(dice(&own_a, &own_b));

        (score, false, few, fell_back)
    }

    #[test]
    fn texts_made_ready_once_score_to_the_bit_as_four_sets_per_pair_did() {
        // A project's wording, a few words of its own, near copies, blank parts and repeats, in sets
        // of 2 to 13 texts, so every way out of the scoring is taken.
        let wording = ["open the page https://shop.example.com/", "upload the sample file", "click save", "check that the downloaded file", "wait for the toast", "in the admin panel"];
        let own = ["cart", "checkout", "invoice", "quantity", "coupon", "orders", "profile", "language", "zażółć", "report", "csv", "pdf"];
        let mut seed: u64 = 101;
        let mut next = |below: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % below
        };
        let (mut pairs, mut near, mut few, mut fell_back, mut told) = (0, 0, 0, 0, 0);

        for round in 0..120 {
            let size = 2 + round % 12;
            let mut texts: Vec<(String, String)> = Vec::new();
            for _ in 0..size {
                let text = match next(6) {
                    0 if !texts.is_empty() => texts[next(texts.len())].clone(),
                    1 => quantity(next(9)),
                    2 => (String::new(), wording[next(wording.len())].to_string()),
                    _ => {
                        let title = (0..1 + next(3)).map(|_| own[next(own.len())]).collect::<Vec<_>>().join(" ");
                        let mut instruction: Vec<&str> = (0..next(4)).map(|_| wording[next(wording.len())]).collect();
                        instruction.extend((0..next(3)).map(|_| own[next(own.len())]));
                        (title, instruction.join(", "))
                    }
                };
                texts.push(text);
            }
            let mut boilerplate = Boilerplate::of(texts.iter().map(|(title, instruction)| (title.as_str(), instruction.as_str())));
            let ready: Vec<ScoredText> = texts.iter().map(|(title, instruction)| boilerplate.text(title, instruction)).collect();

            for a in 0..texts.len() {
                for b in 0..texts.len() {
                    let (expected, was_near, too_few, emptied) = reference_score(&boilerplate, (&texts[a].0, &texts[a].1), (&texts[b].0, &texts[b].1));
                    let score = boilerplate.score(&ready[a], &ready[b]);
                    assert_eq!(score.to_bits(), expected.to_bits(), "{:?} / {:?}: {score} against {expected}", texts[a], texts[b]);
                    pairs += 1;
                    near += usize::from(was_near);
                    few += usize::from(too_few && !was_near);
                    fell_back += usize::from(emptied);
                    told += usize::from(!was_near && !too_few && !emptied);
                }
            }
        }

        assert!(near > 0 && few > 0 && fell_back > 0 && told > 0, "{pairs} pairs: {near} near copies, {few} with too few others, {fell_back} emptied, {told} told apart");

        // A text no text counted had is scored as before too, by its own tokens.
        let mut boilerplate = Boilerplate::of([("Cart", "Open the cart"); 7]);
        let (expected, ..) = reference_score(&boilerplate, ("Brand new words", "Nothing like the rest"), ("Cart words", "Open the cart, nothing like it"));
        assert_eq!(boilerplate.similarity("Brand new words", "Nothing like the rest", "Cart words", "Open the cart, nothing like it").to_bits(), expected.to_bits());
    }
}
