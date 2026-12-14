//! Videos kept safe while a job records them (TEAM-155, docs/e2e-jobs.md → "Jobs, for runners").
//!
//! The desktop app keeps the videos of a test job in `recordings/<job>/` and sends none
//! (TEAM-137). It used to take them only at the end, from the job's results folder, so a video
//! gone by then (its folder removed by another process, or by anything else) was lost after hours
//! of recording. Now, while the job's main command runs, each finished video below the results
//! folder is hard-linked into `recordings/<job>/.staging-<pid>/` (copied where a link cannot be
//! made), and at the end the link is renamed into `recordings/<job>/<n>.<ext>`: nothing is copied
//! and no disk is taken twice. A headless runner sends its videos and has no stash.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::jobs::{JobLock, JobLockAttempt};

/// How deep below the results folder videos are looked for, and how many entries are looked at.
const MAX_DEPTH: usize = 4;
const MAX_ENTRIES: usize = 5000;
/// How many files a listing of the results folder names, and how long one of its lines gets at
/// most, well short of the 2000 characters past which the job's log cuts a line.
const LISTED_FILES: usize = 50;
const LISTING_LINE: usize = 1500;
/// How many recordings one job may keep on the desktop: past it, more are not saved.
const MAX_LOCAL_RECORDINGS: u32 = 10_000;
/// The staging folder's name starts with a dot, so the numbers of `recordings/<job>` never count it.
const STAGING_PREFIX: &str = ".staging-";

/// What tells one file from another: the device and inode where there are such things.
type Identity = (u64, u64);

pub struct VideoStash {
    results: PathBuf,
    root: PathBuf,
    job: i64,
    staging: PathBuf,
    /// The staged file of each video, by its path below the results folder.
    staged: BTreeMap<String, PathBuf>,
    /// The original each one was staged from: one replaced since is staged again.
    sources: BTreeMap<String, Identity>,
    /// Videos that could not be linked, with their size and time at the last sweep: one is copied
    /// once they held still between two sweeps.
    unsettled: BTreeMap<String, (u64, Option<SystemTime>)>,
    next: u32,
    last: Option<Instant>,
    /// The staging folder could not be made: said once.
    failed: bool,
}

impl VideoStash {
    /// The stash of job `job` on the desktop app whose data folder is `root`, for the videos below
    /// `results`. Nothing is made on disk before there is a video to keep.
    pub fn new(results: PathBuf, root: &Path, job: i64) -> Self {
        // Its own folder per process: two servers may hand out the same job id.
        let staging = root.join("recordings").join(job.to_string()).join(format!("{STAGING_PREFIX}{}", std::process::id()));

        Self {
            results,
            root: root.to_path_buf(),
            job,
            staging,
            staged: BTreeMap::new(),
            sources: BTreeMap::new(),
            unsettled: BTreeMap::new(),
            next: 0,
            last: None,
            failed: false,
        }
    }

    /// Whether the last sweep is `every` ago or more.
    pub fn is_due(&self, every: Duration) -> bool {
        self.last.is_none_or(|last| last.elapsed() >= every)
    }

    /// Stages each video below the results folder that is not staged yet. Lines for the job's log.
    pub fn sweep(&mut self) -> Vec<String> {
        self.last = Some(Instant::now());

        let Ok(root) = std::fs::canonicalize(&self.results) else { return Vec::new() };

        files_below(&root, MAX_DEPTH)
            .0
            .into_iter()
            .filter(|(relative, _, _)| video_extension(relative).is_some())
            .filter_map(|(relative, path, meta)| self.stage(&root, relative, &path, &meta))
            .collect()
    }

    /// The same rules as for a file a report names (`open_artifact`), and stricter: a regular file,
    /// not a link, that is really below the results folder and is the runner's own user's. One with
    /// other names already is never linked: it may be a link the job made to a file of someone else's.
    fn stage(&mut self, root: &Path, relative: String, path: &Path, meta: &std::fs::Metadata) -> Option<String> {
        if !meta.is_file() || !owned_by_us(meta) || !std::fs::canonicalize(path).is_ok_and(|place| place.starts_with(root)) {
            return None;
        }

        let identity = identity_of(meta);

        if self.sources.get(&relative) == Some(&identity) || names(meta) > 1 {
            return None;
        }

        if let Err(error) = self.make_staging() {
            let first = !std::mem::replace(&mut self.failed, true);

            return first.then(|| format!("[runner] Videos cannot be kept safe while the job runs: {error}"));
        }

        let target = self.free_name(video_extension(&relative)?);
        let kept = match std::fs::hard_link(path, &target) {
            // The link is checked to be the file that was looked at, and not a link the job slipped in.
            Ok(()) => std::fs::symlink_metadata(&target).is_ok_and(|linked| linked.is_file() && identity_of(&linked) == identity),
            // Across volumes, or where links are not allowed: a copy, of a file that holds still.
            Err(_) => {
                let now = (meta.len(), meta.modified().ok());

                if self.unsettled.insert(relative.clone(), now) != Some(now) {
                    return None;
                }

                copy_whole(path, &target, identity).is_ok()
            }
        };

        if !kept {
            let _ = std::fs::remove_file(&target);

            return None;
        }

        self.unsettled.remove(&relative);

        let first = self.sources.insert(relative.clone(), identity).is_none();

        if let Some(older) = self.staged.insert(relative.clone(), target) {
            let _ = std::fs::remove_file(older);
        }

        first.then(|| format!("[runner] Keeping {relative} safe while the job runs"))
    }

    fn make_staging(&self) -> std::io::Result<()> {
        recordings_folder(&self.root, self.job)?;
        private_folder(&self.staging)
    }

    fn free_name(&mut self, extension: &str) -> PathBuf {
        loop {
            self.next += 1;

            let target = self.staging.join(format!("{}.{extension}", self.next));

            if std::fs::symlink_metadata(&target).is_err() {
                return target;
            }
        }
    }

    /// The staged file of the video at `path` below the results folder, taken out of the stash.
    pub fn take(&mut self, path: &str) -> Option<PathBuf> {
        self.sources.remove(path);
        self.staged.remove(path)
    }

    /// A report came and named what is kept: the staged videos it did not name go.
    pub fn discard(self) {
        let _ = std::fs::remove_dir_all(&self.staging);
    }

    /// No report says which videos the job made (it crashed, ran past its time or was cancelled, or
    /// its report could not be read or sent): every staged video is kept as a recording, since a run
    /// that ended that way after hours should keep its video.
    pub fn keep_all(mut self) -> Vec<String> {
        let mut number = 0;
        let lines = std::mem::take(&mut self.staged)
            .into_iter()
            .map(|(relative, staged)| match place(&self.root, self.job, &staged, &mut number) {
                Ok(saved) => format!("[runner] The job ended without a report that names its videos; the video recorded at {relative} is kept: {saved}"),
                Err(error) => format!("[runner] The job ended without a report that names its videos, and the video recorded at {relative} could not be kept ({error})."),
            })
            .collect();

        // What could not be put in place stays, for the next start of the runner to keep.
        let _ = std::fs::remove_dir(&self.staging);

        lines
    }
}

/// Moves the staged video `staged` to the next free `recordings/<job>/<n>.<ext>` (returned). Nothing
/// is copied: the file is renamed onto an empty one made to hold the number.
pub(crate) fn place(root: &Path, job: i64, staged: &Path, number: &mut u32) -> std::io::Result<String> {
    let extension = staged.extension().and_then(|extension| extension.to_str()).unwrap_or("video");
    let (relative, placeholder) = reserve_recording(root, job, extension, number)?;

    drop(placeholder);

    if let Err(error) = std::fs::rename(staged, root.join(&relative)) {
        let _ = std::fs::remove_file(root.join(&relative));

        return Err(error);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let _ = std::fs::set_permissions(root.join(&relative), std::fs::Permissions::from_mode(0o600));
    }

    Ok(relative)
}

/// The next free `recordings/<job>/<n>.<extension>` (with the folders made, the runner's own), and
/// that file, made empty and the runner's own. Numbers go up across the job's recordings, after any
/// already on disk (the same job id from another server, or an id the server gave again), which are
/// never overwritten. `number` carries on from the last one taken; 0 at first.
pub(crate) fn reserve_recording(root: &Path, job: i64, extension: &str, number: &mut u32) -> std::io::Result<(String, std::fs::File)> {
    let folder = recordings_folder(root, job)?;

    // Past the highest number already there, whatever its extension, so `3.webm` never sits
    // beside an older `3.video`.
    if *number == 0 {
        *number = std::fs::read_dir(&folder)?.filter_map(|entry| entry.ok()?.file_name().to_str()?.split('.').next()?.parse::<u32>().ok()).max().unwrap_or(0);
    }

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);

    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    loop {
        *number += 1;

        if *number > MAX_LOCAL_RECORDINGS {
            return Err(std::io::Error::other(format!("recordings/{job} already holds {MAX_LOCAL_RECORDINGS} files")));
        }

        let relative = format!("recordings/{job}/{number}.{extension}");

        match options.open(root.join(&relative)) {
            Ok(file) => return Ok((relative, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

/// `recordings/<job>` under `root`, made if it is not there, as the runner's own.
fn recordings_folder(root: &Path, job: i64) -> std::io::Result<PathBuf> {
    let folder = root.join("recordings").join(job.to_string());

    private_folder(&root.join("recordings"))?;
    private_folder(&folder)?;

    Ok(folder)
}

/// Makes `folder`, the runner's own, unless a folder is there already (never a link).
fn private_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();

    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);

    match builder.create(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists || !std::fs::symlink_metadata(folder)?.is_dir() => Err(error),
        _ => Ok(()),
    }
}

/// Keeps the videos that staging folders left by a process that died while its job recorded hold,
/// as recordings of their job, once no process holds the job's lock (TEAM-154). Lines for the
/// runner's log.
pub fn keep_left_staging(root: &Path, locks: &Path) -> Vec<String> {
    let mut lines = Vec::new();

    for entry in std::fs::read_dir(root.join("recordings")).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(job) = name.parse::<i64>() else { continue };
        let left: Vec<PathBuf> = std::fs::read_dir(entry.path())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|staging| staging.file_name().to_string_lossy().starts_with(STAGING_PREFIX))
            .filter(|staging| std::fs::symlink_metadata(staging.path()).is_ok_and(|meta| meta.is_dir()))
            .map(|staging| staging.path())
            .collect();

        if left.is_empty() {
            continue;
        }

        // Another process is still carrying the job out: they are its.
        let Ok(JobLockAttempt::Taken(lock)) = JobLock::take(locks, &name) else { continue };
        let mut number = 0;

        for staging in left {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&staging).into_iter().flatten().flatten().map(|file| file.path()).collect();

            files.sort();

            for file in files {
                let regular = std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file());

                // A copy that was being made when the process died is not a whole video.
                if !regular || file.extension().is_some_and(|extension| extension == "part") {
                    let _ = std::fs::remove_file(&file);
                    continue;
                }

                lines.push(match place(root, job, &file, &mut number) {
                    Ok(saved) => format!("Job {job} ended with its runner; a video it recorded is kept: {saved}"),
                    Err(error) => format!("Job {job} ended with its runner; a video it recorded could not be kept: {error}"),
                });
            }

            let _ = std::fs::remove_dir(&staging);
        }

        lock.release();
    }

    lines
}

/// Lines for the job's log saying what is there, when a file a report names is not: whether the
/// job's folder and its results folder are there, and up to 50 files of it with their sizes, over
/// as many lines as keep each one short of what the log cuts.
pub(crate) fn results_listing(results: &Path, job_folder: &Path) -> Vec<String> {
    if !job_folder.is_dir() {
        return vec!["[runner] The job's folder is gone, and its results folder with it.".to_string()];
    }

    if !results.is_dir() {
        return vec!["[runner] The job's folder is there, but its results folder is gone.".to_string()];
    }

    let (found, cut) = files_below(results, 16);
    let mut files: Vec<(String, u64)> = found.into_iter().filter(|(_, _, meta)| !meta.is_dir()).map(|(relative, _, meta)| (relative, meta.len())).collect();

    files.sort();

    if files.is_empty() {
        return vec!["[runner] The job's folder is there, and its results folder holds no files.".to_string()];
    }

    // Past `MAX_ENTRIES` the folder was not looked at to its end.
    let at_least = if cut { "at least " } else { "" };
    let count = match files.len() {
        1 => "1 file".to_string(),
        count => format!("{at_least}{count} files"),
    };
    let more = match files.len().saturating_sub(LISTED_FILES) {
        0 => ".".to_string(),
        more => format!(" … and {at_least}{more} more."),
    };
    let mut lines = vec![format!("[runner] The job's folder is there, and its results folder holds {count}: ")];

    for (index, (path, size)) in files.iter().take(LISTED_FILES).enumerate() {
        let shown = format!("{path} ({} KB)", size.div_ceil(1024));
        let line = lines.last_mut().expect("one line at least");

        if index > 0 && line.chars().count() + shown.chars().count() > LISTING_LINE {
            line.push_str(", …");
            lines.push(format!("[runner] … {shown}"));
        } else {
            if index > 0 {
                line.push_str(", ");
            }

            line.push_str(&shown);
        }
    }

    lines.last_mut().expect("one line at least").push_str(&more);

    lines
}

/// Every entry below `root` down to `depth` folders, not following links, with its path below
/// `root` (`/` between names) and what `symlink_metadata` says of it; at most `MAX_ENTRIES`, and
/// whether there were more.
fn files_below(root: &Path, depth: usize) -> (Vec<(String, PathBuf, std::fs::Metadata)>, bool) {
    let (mut found, mut waiting, mut seen) = (Vec::new(), vec![(root.to_path_buf(), String::new(), 0)], 0);

    while let Some((folder, prefix, level)) = waiting.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            seen += 1;

            if seen > MAX_ENTRIES {
                return (found, true);
            }

            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            let relative = format!("{prefix}{}", entry.file_name().to_string_lossy());

            if meta.is_dir() && level + 1 < depth {
                waiting.push((entry.path(), format!("{relative}/"), level + 1));
            }

            found.push((relative, entry.path(), meta));
        }
    }

    (found, false)
}

/// The extension a video below the results folder is staged with, by its name.
fn video_extension(path: &str) -> Option<&'static str> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();

    ["webm", "mp4", "mov"].into_iter().find(|known| *known == extension)
}

/// Copies `path`, when it is still the file `identity` says, to `target` by way of a `.part` file.
fn copy_whole(path: &Path, target: &Path, identity: Identity) -> std::io::Result<()> {
    let mut source = std::fs::File::open(path)?;

    if identity_of(&source.metadata()?) != identity {
        return Err(std::io::Error::other("the file was replaced"));
    }

    let part = target.with_extension(format!("{}.part", target.extension().and_then(|extension| extension.to_str()).unwrap_or_default()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);

    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    let copied = options.open(&part).and_then(|mut output| {
        std::io::copy(&mut source, &mut output)?;
        output.sync_all()
    });

    match copied.and_then(|()| std::fs::rename(&part, target)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&part);

            Err(error)
        }
    }
}

#[cfg(unix)]
fn identity_of(meta: &std::fs::Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;

    (meta.dev(), meta.ino())
}

/// Without inodes, its size and time: a file written again is staged again.
#[cfg(not(unix))]
fn identity_of(meta: &std::fs::Metadata) -> Identity {
    let time = meta.modified().ok().and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |time| time.as_nanos() as u64);

    (meta.len(), time)
}

/// How many names the file has.
#[cfg(unix)]
fn names(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::nlink(meta)
}

#[cfg(not(unix))]
fn names(_meta: &std::fs::Metadata) -> u64 {
    1
}

#[cfg(unix)]
fn owned_by_us(meta: &std::fs::Metadata) -> bool {
    // SAFETY: geteuid only reads the process's own user id.
    std::os::unix::fs::MetadataExt::uid(meta) == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn owned_by_us(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Whether `staged` is another name of the file `file` is open on: the link made while it recorded.
pub(crate) fn is_link_of(staged: &Path, file: &std::fs::File) -> bool {
    cfg!(unix) && matches!((std::fs::symlink_metadata(staged), file.metadata()), (Ok(staged), Ok(open)) if staged.is_file() && identity_of(&staged) == identity_of(&open))
}
