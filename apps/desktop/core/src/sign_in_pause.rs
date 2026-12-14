//! A pause of one of the person's own sign-ins while it is at its usage limit (TEAM-156): the
//! Codex (ChatGPT) sign-in today, a Claude subscription later.
//!
//! While a sign-in is paused, the runner offers nothing on it: no exploration ("explore-codex-login")
//! and no engine of agent runs. The pause ends by itself at the time the provider said the limit
//! resets; when it said none (e2e's error line carries no time), the runner backs off an hour, then
//! two, then four for each limit in a row it learns no time for. Signing out or in again, or "Resume
//! now" in the settings, ends it at once.
//!
//! It is kept in a file of its own, so that the app restarted meanwhile does not spend the next job
//! on a sign-in that is still at its limit: `{ "until": <seconds since the epoch>, "unknown": <how
//! many limits in a row came without a time> }`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The first back-off when the reset time is not known: an hour, then doubled.
const FIRST_BACK_OFF_SECONDS: i64 = 3600;
/// The longest back-off when the reset time is not known: four hours.
const LONGEST_BACK_OFF_SECONDS: i64 = 4 * 3600;
/// A reset time further away than this is not believed: the back-off is used instead.
const LATEST_RESET_SECONDS: i64 = 7 * 24 * 3600;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    /// Until when the sign-in is paused (seconds since the epoch); none: it is not.
    #[serde(default)]
    until: Option<i64>,
    /// How many limits in a row came without a reset time: the next back-off doubles with each.
    #[serde(default)]
    unknown: u32,
}

/// The pause of one sign-in, kept at `file`.
#[derive(Debug)]
pub struct SignInPause {
    file: PathBuf,
    kept: Mutex<Kept>,
}

impl SignInPause {
    /// The pause kept at `file`; none when the file is not there or cannot be read.
    pub fn new(file: &Path) -> Self {
        let kept = std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();

        Self { file: file.to_path_buf(), kept: Mutex::new(kept) }
    }

    /// Until when the sign-in is paused at `now` (seconds since the epoch), while that is ahead.
    pub fn until_at(&self, now: i64) -> Option<i64> {
        lock(&self.kept).until.filter(|until| *until > now)
    }

    /// Until when the sign-in is paused now.
    pub fn until(&self) -> Option<i64> {
        self.until_at(now())
    }

    /// The sign-in reached its usage limit at `now`; the provider said it resets at `resets_at`, or
    /// did not say. Paused until then, or, when that is not known (or in the past, or more than a
    /// week away), for the next back-off. Returns until when.
    pub fn pause_at(&self, resets_at: Option<i64>, now: i64) -> i64 {
        let mut kept = lock(&self.kept);
        let believed = resets_at.filter(|at| *at > now && *at - now <= LATEST_RESET_SECONDS);
        let until = match believed {
            Some(at) => {
                kept.unknown = 0;
                at
            }
            None => {
                let doublings = kept.unknown.min(2);

                kept.unknown = kept.unknown.saturating_add(1);
                now + (FIRST_BACK_OFF_SECONDS << doublings).min(LONGEST_BACK_OFF_SECONDS)
            }
        };

        // A later pause already on (another job's, a thread's) is kept.
        kept.until = Some(kept.until.filter(|current| *current > until).unwrap_or(until));

        let until = kept.until.unwrap_or(until);

        self.save(&kept);

        until
    }

    /// `pause_at` now.
    pub fn pause(&self, resets_at: Option<i64>) -> i64 {
        self.pause_at(resets_at, now())
    }

    /// Ends the pause and forgets the back-off: the person resumed by hand, signed out or in again.
    pub fn resume(&self) {
        let mut kept = lock(&self.kept);

        *kept = Kept::default();

        if let Err(error) = std::fs::remove_file(&self.file) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("The pause of a sign-in could not be deleted: {error}");
            }
        }
    }

    /// The sign-in did its work without reaching its limit: the next limit without a time backs off
    /// an hour again. A pause on now stays.
    pub fn worked(&self) {
        let mut kept = lock(&self.kept);

        if kept.unknown == 0 {
            return;
        }

        kept.unknown = 0;
        self.save(&kept);
    }

    fn save(&self, kept: &Kept) {
        let written = self
            .file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| serde_json::to_vec(kept).map_err(std::io::Error::other))
            .and_then(|bytes| std::fs::write(&self.file, bytes));

        if let Err(error) = written {
            tracing::warn!("The pause of a sign-in could not be kept: {error}");
        }
    }
}

/// Seconds since the epoch, as RFC 3339 in UTC (what the server takes as `until` and `codexLimitedUntil`).
pub fn rfc3339(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(label: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("hub-sign-in-pause-{label}-{}", std::process::id()));

        let _ = std::fs::remove_dir_all(&folder);
        folder.join("codex-login").join("limited-until")
    }

    #[test]
    fn a_pause_lasts_until_the_reset_it_was_told_and_is_kept_for_the_app_started_again() {
        let path = file("told");
        let pause = SignInPause::new(&path);
        let now = 1_800_000_000;

        assert_eq!(pause.until_at(now), None);
        assert_eq!(pause.pause_at(Some(now + 5400), now), now + 5400);
        assert_eq!(pause.until_at(now + 5399), Some(now + 5400));
        assert_eq!(pause.until_at(now + 5400), None, "over once its time has come");

        // The app started again: the same pause.
        assert_eq!(SignInPause::new(&path).until_at(now), Some(now + 5400));

        pause.resume();
        assert_eq!(pause.until_at(now), None);
        assert!(!path.exists());
        assert_eq!(SignInPause::new(&path).until_at(now), None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn without_a_believable_reset_it_backs_off_an_hour_then_two_then_four_until_it_works_again() {
        let path = file("back-off");
        let pause = SignInPause::new(&path);
        let mut now = 1_800_000_000;
        let mut backs_off = Vec::new();

        // Unknown, in the past, and more than a week away all count as unknown.
        for said in [None, Some(now - 10), Some(now + 8 * 24 * 3600), None] {
            let until = pause.pause_at(said, now);

            backs_off.push((until - now) / 3600);
            now = until;
        }

        assert_eq!(backs_off, vec![1, 2, 4, 4]);

        // A pause that expired keeps the streak: the next unknown one is long too.
        assert_eq!(SignInPause::new(&path).pause_at(None, now + 10) - (now + 10), 4 * 3600);

        // Work done without the limit starts over at an hour; so does a reset it was told.
        pause.worked();
        now += 5 * 3600;
        assert_eq!(pause.pause_at(None, now) - now, 3600);
        now += 2 * 3600;
        assert_eq!(pause.pause_at(Some(now + 60), now), now + 60);
        now += 120;
        assert_eq!(pause.pause_at(None, now) - now, 3600);

        // A later pause already on is not cut short by an earlier one.
        assert_eq!(pause.pause_at(Some(now + 60), now), now + 3600);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn times_go_to_the_server_as_rfc_3339_in_utc() {
        assert_eq!(rfc3339(1_797_672_000), "2026-12-19T09:20:00Z");
    }
}
