//! The desktop app's recordings on the server too (TEAM-161). The app keeps each video a job
//! recorded in `recordings/<job>/<n>.<ext>` of its data folder (TEAM-137) and names it so in the
//! report; with "Also send recordings to the server" on (the default) it then sends a lighter copy of
//! each to the run, under that same path, so the run has both: the original on this computer, the
//! copy on the server. The copy is made as a headless runner makes it (`recording_compression`);
//! one still past what one file may take is made again, harder, and left out only when even that
//! is too large. A recording that is not WebM goes as it is (MP4) or not at all (any other kind,
//! which the server would keep as a download).
//!
//! The recordings kept before, or while sending was off, can be sent afterwards: `hub recordings
//! upload <job>` or `--all`, or *Send recordings to the server* in the app. The server takes a
//! recording to the run of an ended job from the person whose runner carried it out
//! (docs/e2e-jobs.md → "Artifacts"). Each file sent is noted in `recordings/<job>/.sent`, and each
//! one that can never go (too large even compressed harder, or its job has no run) in `.left-out`,
//! so nothing is sent or offered twice.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::app::Core;
use crate::error::{CoreError, CoreResult};
use crate::headless::Folders;
use crate::jobs::{ArtifactLimits, JobLock, JobLockAttempt};
use crate::recording_compression::{self, Compressed};

/// The list of the job's files already sent, one name a line, in its recordings folder.
const SENT_LIST: &str = ".sent";
/// The list of the job's files that can never be sent, one name a line.
const LEFT_OUT_LIST: &str = ".left-out";

/// The folder of job `job`'s recordings.
fn folder_of(root: &Path, job: i64) -> PathBuf {
    root.join("recordings").join(job.to_string())
}

/// Whether `name` is a recording the app kept: `<n>.<ext>` (`video_stash::reserve_recording`).
pub(crate) fn is_kept_name(name: &str) -> bool {
    let Some((number, extension)) = name.split_once('.') else { return false };

    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) && matches!(extension, "webm" | "mp4" | "mov" | "video")
}

/// The recordings kept for job `job`, by their number.
pub fn kept(root: &Path, job: i64) -> Vec<String> {
    let mut names: Vec<(u64, String)> = std::fs::read_dir(folder_of(root, job))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().to_str().map(String::from))
        .filter(|name| is_kept_name(name))
        .filter_map(|name| Some((name.split_once('.')?.0.parse().ok()?, name)))
        .collect();
    names.sort();

    names.into_iter().map(|(_, name)| name).collect()
}

/// The names in the list `list` of job `job`'s recordings.
fn listed(root: &Path, job: i64, list: &str) -> BTreeSet<String> {
    std::fs::read_to_string(folder_of(root, job).join(list))
        .map(|text| text.lines().map(str::trim).filter(|name| is_kept_name(name)).map(String::from).collect())
        .unwrap_or_default()
}

/// The names of job `job`'s recordings already sent.
pub fn sent(root: &Path, job: i64) -> BTreeSet<String> {
    listed(root, job, SENT_LIST)
}

fn note(root: &Path, job: i64, list: &str, name: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    writeln!(options.open(folder_of(root, job).join(list))?, "{name}")
}

fn mark_sent(root: &Path, job: i64, name: &str) -> std::io::Result<()> {
    note(root, job, SENT_LIST, name)
}

/// Whether a kept recording is of a kind the server keeps as a recording.
fn sendable(name: &str) -> bool {
    name.ends_with(".webm") || name.ends_with(".mp4")
}

/// The recordings of job `job` still to be sent: kept, of a kind the server takes, neither sent
/// nor left out for good.
pub fn pending(root: &Path, job: i64) -> Vec<String> {
    let (sent, left_out) = (sent(root, job), listed(root, job, LEFT_OUT_LIST));

    kept(root, job).into_iter().filter(|name| sendable(name) && !sent.contains(name) && !left_out.contains(name)).collect()
}

/// A job whose recordings are only on this computer, for the list in the app and `hub recordings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalRecordings {
    pub job_id: i64,
    /// The recordings not sent yet, as `recordings/<job>/<n>.<ext>`.
    pub files: Vec<String>,
    pub bytes: u64,
}

/// Every job with recordings not sent yet, newest job first.
pub fn local_only(root: &Path) -> Vec<LocalRecordings> {
    let mut jobs: Vec<LocalRecordings> = std::fs::read_dir(root.join("recordings"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i64>().ok())
        .filter_map(|job| {
            let files = pending(root, job);
            let bytes = files.iter().filter_map(|name| std::fs::metadata(folder_of(root, job).join(name)).ok()).map(|meta| meta.len()).sum();

            (!files.is_empty()).then(|| LocalRecordings { job_id: job, files: files.iter().map(|name| format!("recordings/{job}/{name}")).collect(), bytes })
        })
        .collect();
    jobs.sort_by(|a, b| b.job_id.cmp(&a.job_id));

    jobs
}

/// The ffmpeg the desktop app uses: `TEAM_HUB_FFMPEG`, else the first on the `PATH` (the app takes
/// a terminal's `PATH` when it starts), else where Homebrew puts it, which an app started from the
/// Finder may not have on its `PATH`.
pub fn ffmpeg() -> PathBuf {
    if std::env::var_os(recording_compression::FFMPEG_VAR).is_some_and(|value| !value.is_empty()) {
        return recording_compression::ffmpeg_from_env();
    }

    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let on_path = std::env::var_os("PATH").into_iter().flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>()).map(|folder| folder.join(name));
    let usual = ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"].into_iter().map(PathBuf::from);

    on_path.chain(usual).find(|candidate| candidate.is_file()).unwrap_or_else(|| PathBuf::from(name))
}

/// What sending one recording needs: the ffmpeg, and what the run takes of a file and in all.
pub struct Sending<'a> {
    pub ffmpeg: &'a Path,
    pub limits: ArtifactLimits,
    /// What the run's files sent so far take, toward `limits.max_run_bytes`.
    pub total: u64,
}

/// What came of one recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Sent, this many bytes.
    Sent(u64),
    /// It can never go: of a kind the server does not keep as a recording, or too large even
    /// compressed harder. Not offered again.
    LeftOut,
    /// Not now (the server could not be reached, the file could not be read): it may go later.
    NotNow,
}

/// A line for the job's log; `urgent` ones go at once, before something that takes minutes, so
/// the server keeps hearing from the job while it is at work.
pub type Say<'a> = dyn FnMut(String, bool) + 'a;

/// What a copy is sent as: the file, its size, and the compressed copy whose file it is, which
/// must live until it is sent.
type Chosen = (File, u64, Option<Compressed>);

/// Sends a lighter copy of the kept recording `relative` (`recordings/<job>/<n>.<ext>`, below
/// `root`) with `send(path, media type, file)`, and says what came of it.
pub fn send_copy(root: &Path, relative: &str, sending: &Sending, send: &mut dyn FnMut(&str, &str, File) -> CoreResult<()>, say: &mut Say) -> Outcome {
    let extension = relative.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    let media_type = match extension.as_str() {
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        _ => {
            say(format!("[runner] {relative} is not sent to the server: only WebM and MP4 recordings are kept there as recordings"), false);
            return Outcome::LeftOut;
        }
    };
    let original = root.join(relative);
    let open = || -> Option<(File, u64)> {
        let meta = std::fs::symlink_metadata(&original).ok().filter(|meta| meta.is_file())?;
        Some((File::open(&original).ok()?, meta.len()))
    };
    let Some((file, size)) = open() else {
        say(format!("[runner] {relative} is no longer on this computer; not sent"), false);
        return Outcome::NotNow;
    };
    let webm = extension == "webm";
    let limit = sending.limits.max_file_bytes;

    // The light copy, else the original; a WebM still past the limit on a file is made again harder.
    let mut chosen: Chosen = if webm {
        // Said at once: compressing may take minutes, and the server must keep hearing from the job.
        say(format!("[runner] Compressing {relative} ({} MB) to send a copy to the server", recording_compression::megabytes(size)), true);

        match recording_compression::compress(sending.ffmpeg, file, size) {
            Ok(copy) => {
                say(format!("[runner] {relative} compressed from {} MB to {} MB", recording_compression::megabytes(size), recording_compression::megabytes(copy.size)), false);
                let Ok(file) = copy.open() else { return Outcome::NotNow };
                (file, copy.size, Some(copy))
            }
            Err(reason) => {
                say(format!("[runner] {relative} goes uncompressed: {reason}"), false);
                let Some((file, size)) = open() else { return Outcome::NotNow };
                (file, size, None)
            }
        }
    } else {
        (file, size, None)
    };
    let mut harder_tried = false;

    if webm && chosen.1 > limit {
        chosen = match harder(root, relative, sending, size, say) {
            Ok(chosen) => chosen,
            Err(outcome) => return outcome,
        };
        harder_tried = true;
    }

    loop {
        if let Some(line) = sending.limits.left_out(relative, chosen.1, sending.total) {
            say(line, false);
            return Outcome::LeftOut;
        }

        let bytes = chosen.1;

        match send(relative, media_type, chosen.0) {
            Ok(()) => {
                say(format!("[runner] {relative} is on the server too ({} MB); the original stays on this computer", recording_compression::megabytes(bytes)), false);
                return Outcome::Sent(bytes);
            }
            // The project takes less than the claim said (or a job sent afterwards has no claim).
            Err(CoreError::Api { status: 413, message, .. }) if webm && !harder_tried => {
                say(format!("[runner] The server did not take {relative}: {message}"), false);
                chosen = match harder(root, relative, sending, size, say) {
                    Ok(chosen) => chosen,
                    Err(outcome) => return outcome,
                };
                harder_tried = true;
            }
            Err(CoreError::Api { status: 413, message, .. }) => {
                say(format!("[runner] {relative} is left out: {message}"), false);
                return Outcome::LeftOut;
            }
            Err(error) => {
                say(format!("[runner] {relative} could not be sent: {error}"), false);
                return Outcome::NotNow;
            }
        }
    }
}

fn harder(root: &Path, relative: &str, sending: &Sending, size: u64, say: &mut Say) -> Result<Chosen, Outcome> {
    say(
        format!(
            "[runner] {relative} is still more than one file may take ({} MB); compressing it harder (half the size, at most 10 frames a second)",
            sending.limits.max_file_bytes / (1024 * 1024)
        ),
        true,
    );
    let file = File::open(root.join(relative)).map_err(|_| Outcome::NotNow)?;

    match recording_compression::compress_harder(sending.ffmpeg, file, size) {
        Ok(copy) => {
            say(format!("[runner] {relative} compressed harder to {} MB", recording_compression::megabytes(copy.size)), false);
            let file = copy.open().map_err(|_| Outcome::NotNow)?;
            Ok((file, copy.size, Some(copy)))
        }
        // Only the recording itself rules it out for good: a copy no smaller. Anything of this
        // computer (no ffmpeg, too slow, no temporary file) may be put right, so it is offered again.
        Err(reason) if reason.starts_with("the compressed copy is not smaller") => {
            say(format!("[runner] {relative} is left out: it could not be compressed harder ({reason})"), false);
            Err(Outcome::LeftOut)
        }
        Err(reason) => {
            say(format!("[runner] {relative} is not sent now: it could not be compressed harder ({reason})"), false);
            Err(Outcome::NotNow)
        }
    }
}

/// Sends the recordings of job `job` that are only on this computer to its run, as lighter copies.
/// For a job that has ended, done by this person's runner. Answers lines saying what happened.
pub fn upload_job(core: &Core, root: &Path, job: i64) -> CoreResult<Vec<String>> {
    let pending = pending(root, job);

    if pending.is_empty() {
        return Ok(vec![format!("Job {job}: no recording on this computer waits to be sent.")]);
    }

    // Never beside the job itself, nor beside another sending of the same job.
    let locks = Folders::under(root).job_locks;
    let _ = std::fs::create_dir_all(&locks);
    crate::config::private_to_owner(&locks);
    let _lock = match JobLock::take(&locks, &job.to_string())? {
        JobLockAttempt::Taken(lock) => lock,
        JobLockAttempt::Held => return Ok(vec![format!("Job {job} is being carried out or sent right now; try again once it is done.")]),
    };

    let client = core.client()?;
    let detail: Value = client.get(&format!("/api/m/e2e/jobs/{job}?after=0"))?;
    let state = detail["job"]["state"].as_str().unwrap_or_default();

    if !matches!(state, "succeeded" | "failed" | "cancelled") {
        return Ok(vec![format!("Job {job} is still {state}; its recordings are sent once it has ended.")]);
    }

    let Some(run_id) = detail["job"]["runId"].as_i64() else {
        // It never will: the job has ended. They stay on this computer and are not offered again.
        for name in &pending {
            note(root, job, LEFT_OUT_LIST, name)?;
        }

        return Ok(vec![format!("Job {job} has no run on the server (no report reached it), so its recordings have nowhere to go; they stay on this computer.")]);
    };

    let ffmpeg = ffmpeg();
    let mut lines = Vec::new();
    let mut sending = Sending { ffmpeg: &ffmpeg, limits: ArtifactLimits::default(), total: 0 };
    let mut send = |path: &str, media_type: &str, file: File| client.send_artifact(run_id, path, media_type, file);
    let mut count = 0;

    for name in pending {
        let relative = format!("recordings/{job}/{name}");
        let mut say = |line: String, _urgent: bool| lines.push(line);

        match send_copy(root, &relative, &sending, &mut send, &mut say) {
            Outcome::Sent(bytes) => {
                sending.total += bytes;
                count += 1;
                mark_sent(root, job, &name)?;
            }
            Outcome::LeftOut => note(root, job, LEFT_OUT_LIST, &name)?,
            Outcome::NotNow => {}
        }
    }

    lines.push(format!("Job {job}: {count} recordings sent to run {run_id}."));

    Ok(lines)
}

/// Sends what `upload_job` sends, for every job with recordings only on this computer.
pub fn upload_all(core: &Core, root: &Path) -> CoreResult<Vec<String>> {
    let mut lines = Vec::new();

    for job in local_only(root) {
        match upload_job(core, root, job.job_id) {
            Ok(said) => lines.extend(said),
            Err(error) => lines.push(format!("Job {}: {error}", job.job_id)),
        }
    }

    if lines.is_empty() {
        lines.push("No recording on this computer waits to be sent.".to_string());
    }

    Ok(lines)
}

/// Notes what came of `relative` of job `job` in the run's own sending (`jobs::send_results`).
pub(crate) fn note_outcome(root: &Path, job: i64, relative: &str, outcome: Outcome) {
    let Some(name) = relative.rsplit('/').next() else { return };
    let _ = match outcome {
        Outcome::Sent(_) => mark_sent(root, job, name),
        Outcome::LeftOut => note(root, job, LEFT_OUT_LIST, name),
        Outcome::NotNow => Ok(()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hub-recording-upload-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("recordings/41")).unwrap();
        std::fs::create_dir_all(root.join("recordings/42/.staging-7")).unwrap();

        root
    }

    #[test]
    fn the_kept_recordings_not_yet_sent_are_listed_by_job() {
        let root = root("list");
        for name in ["2.webm", "10.webm", "1.mp4", "notes.txt", ".sent-not", "3.webm.part"] {
            std::fs::write(root.join("recordings/41").join(name), b"12345").unwrap();
        }
        std::fs::write(root.join("recordings/42/.staging-7/video.webm"), b"staged").unwrap();
        std::fs::create_dir_all(root.join("recordings/not-a-job")).unwrap();

        assert_eq!(kept(&root, 41), vec!["1.mp4", "2.webm", "10.webm"]);
        assert_eq!(kept(&root, 42), Vec::<String>::new());
        mark_sent(&root, 41, "2.webm").unwrap();
        assert_eq!(sent(&root, 41), BTreeSet::from(["2.webm".to_string()]));

        std::fs::write(root.join("recordings/41/4.mov"), b"12345").unwrap();
        assert_eq!(kept(&root, 41), vec!["1.mp4", "2.webm", "4.mov", "10.webm"]);

        // A .mov is never offered: the server would keep it as a download.
        assert_eq!(
            local_only(&root),
            vec![LocalRecordings { job_id: 41, files: vec!["recordings/41/1.mp4".into(), "recordings/41/10.webm".into()], bytes: 10 }]
        );

        // Sent, or left out for good: not offered again.
        mark_sent(&root, 41, "1.mp4").unwrap();
        note_outcome(&root, 41, "recordings/41/10.webm", Outcome::LeftOut);
        note_outcome(&root, 41, "recordings/41/2.webm", Outcome::NotNow);
        assert_eq!(pending(&root, 41), Vec::<String>::new());
        assert_eq!(local_only(&root), Vec::new());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A stand-in for ffmpeg that writes `light` bytes for the light copy and `hard` for the
    /// harder one (told apart by its `scale` filter).
    #[cfg(unix)]
    fn fake_ffmpeg(root: &Path, light: usize, hard: usize) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script = root.join("ffmpeg");
        let body = format!(
            "#!/bin/sh\nbytes={light}\ncase \"$*\" in *scale=*) bytes={hard};; esac\nfor last in \"$@\"; do :; done\nhead -c $bytes /dev/zero > \"$last\"\n"
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        script
    }

    fn sending(ffmpeg: &Path, max_file_bytes: u64) -> Sending<'_> {
        Sending { ffmpeg, limits: ArtifactLimits { max_file_bytes, max_run_bytes: 10_000 }, total: 0 }
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_goes_under_the_recordings_path_and_a_large_one_is_compressed_harder_first() {
        let root = root("send");
        std::fs::write(root.join("recordings/41/1.webm"), vec![1u8; 1000]).unwrap();
        let mut sent: Vec<(String, String, u64)> = Vec::new();
        let mut lines: Vec<(String, bool)> = Vec::new();

        // The light copy fits: it goes, under the report's path.
        let ffmpeg = fake_ffmpeg(&root, 300, 100);
        let mut send = |path: &str, media: &str, file: File| -> CoreResult<()> {
            sent.push((path.to_string(), media.to_string(), file.metadata().unwrap().len()));
            Ok(())
        };
        let bytes = send_copy(&root, "recordings/41/1.webm", &sending(&ffmpeg, 500), &mut send, &mut |line, urgent| lines.push((line, urgent)));
        assert_eq!(bytes, Outcome::Sent(300));
        assert_eq!(sent, vec![("recordings/41/1.webm".to_string(), "video/webm".to_string(), 300)]);
        // Only the line before ffmpeg goes at once.
        assert_eq!(lines.iter().filter(|(_, urgent)| *urgent).count(), 1, "{lines:?}");
        assert!(lines[0].1 && lines[0].0.starts_with("[runner] Compressing recordings/41/1.webm"), "{lines:?}");

        // Past the limit on a file: the harder copy, said at once.
        sent.clear();
        lines.clear();
        let mut send = |path: &str, media: &str, file: File| -> CoreResult<()> {
            sent.push((path.to_string(), media.to_string(), file.metadata().unwrap().len()));
            Ok(())
        };
        assert_eq!(send_copy(&root, "recordings/41/1.webm", &sending(&ffmpeg, 200), &mut send, &mut |line, urgent| lines.push((line, urgent))), Outcome::Sent(100));
        assert_eq!(sent[0].2, 100);
        assert!(lines.iter().any(|(line, urgent)| *urgent && line.contains("compressing it harder")), "{lines:?}");

        // Too large even then: left out, with the reason.
        lines.clear();
        let mut send = |_: &str, _: &str, _: File| -> CoreResult<()> { panic!("nothing is sent") };
        assert_eq!(send_copy(&root, "recordings/41/1.webm", &sending(&ffmpeg, 50), &mut send, &mut |line, urgent| lines.push((line, urgent))), Outcome::LeftOut);
        assert!(lines.last().unwrap().0.contains("is left out: 0 MB is more than one file may take"), "{lines:?}");

        // The server refusing it as too large is a reason to try the harder copy, once.
        lines.clear();
        let mut tries = Vec::new();
        let mut send = |_: &str, _: &str, file: File| -> CoreResult<()> {
            let size = file.metadata().unwrap().len();
            tries.push(size);
            if size > 150 {
                Err(CoreError::Api { status: 413, code: "too_large".into(), message: "too large for the project".into() })
            } else {
                Ok(())
            }
        };
        assert_eq!(send_copy(&root, "recordings/41/1.webm", &sending(&ffmpeg, 500), &mut send, &mut |line, urgent| lines.push((line, urgent))), Outcome::Sent(100));
        assert_eq!(tries, vec![300, 100]);

        // The original stays.
        assert_eq!(std::fs::metadata(root.join("recordings/41/1.webm")).unwrap().len(), 1000);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn an_mp4_goes_as_it_is_and_other_kinds_stay() {
        let root = root("kinds");
        std::fs::write(root.join("recordings/41/1.mp4"), vec![1u8; 40]).unwrap();
        std::fs::write(root.join("recordings/41/2.mov"), vec![1u8; 40]).unwrap();
        let ffmpeg = root.join("no-ffmpeg-needed");
        let mut sent = Vec::new();
        let mut lines = Vec::new();
        let mut send = |path: &str, media: &str, _: File| -> CoreResult<()> {
            sent.push((path.to_string(), media.to_string()));
            Ok(())
        };

        assert_eq!(send_copy(&root, "recordings/41/1.mp4", &sending(&ffmpeg, 500), &mut send, &mut |line, _| lines.push(line)), Outcome::Sent(40));
        assert_eq!(send_copy(&root, "recordings/41/2.mov", &sending(&ffmpeg, 500), &mut send, &mut |line, _| lines.push(line)), Outcome::LeftOut);
        assert_eq!(send_copy(&root, "recordings/41/3.webm", &sending(&ffmpeg, 500), &mut send, &mut |line, _| lines.push(line)), Outcome::NotNow);
        assert_eq!(sent, vec![("recordings/41/1.mp4".to_string(), "video/mp4".to_string())]);
        assert!(lines[0].contains("1.mp4 is on the server too"), "{lines:?}");
        assert!(lines[1].contains("2.mov is not sent"), "{lines:?}");
        assert!(lines[2].contains("3.webm is no longer on this computer"), "{lines:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn without_ffmpeg_the_original_goes_when_it_fits() {
        let root = root("no-ffmpeg");
        std::fs::write(root.join("recordings/41/1.webm"), vec![1u8; 40]).unwrap();
        let ffmpeg = root.join("no-such-ffmpeg");
        let mut sizes = Vec::new();
        let mut lines = Vec::new();
        let mut send = |_: &str, _: &str, file: File| -> CoreResult<()> {
            sizes.push(file.metadata().unwrap().len());
            Ok(())
        };

        assert_eq!(send_copy(&root, "recordings/41/1.webm", &sending(&ffmpeg, 500), &mut send, &mut |line, _| lines.push(line)), Outcome::Sent(40));
        assert!(lines[1].contains("goes uncompressed: ffmpeg is not installed"), "{lines:?}");

        // Past the limit without ffmpeg: not now, so it is offered again once ffmpeg is there.
        lines.clear();
        assert_eq!(send_copy(&root, "recordings/41/1.webm", &sending(&ffmpeg, 20), &mut send, &mut |line, _| lines.push(line)), Outcome::NotNow);
        assert!(lines.last().unwrap().contains("is not sent now: it could not be compressed harder (ffmpeg is not installed)"), "{lines:?}");
        // The original went the first time only.
        assert_eq!(sizes, vec![40]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
