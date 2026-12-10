//! The comparison of a scenario's downloaded file with its expected file (`compare`) in a child
//! process of its own (TEAM-92, `docs/e2e-jobs.md` → "Expected result"). The files come from the app
//! under test and from people, and a file built for it can make a reader use a lot of memory before
//! any of `compare`'s budgets apply (lopdf decodes all of a PDF's object streams as it loads it), so
//! the server never reads them itself:
//!
//! - the child is the server's own binary, started with the hidden command `compare-files`
//!   (`SUBCOMMAND`); it is told the two paths, the download's name and whether e2e masked it, as one
//!   JSON line on its stdin, and answers the `Comparison` as one JSON line on its stdout;
//! - before it reads the files, the child limits its own address space to `LIMITS.memory_bytes`
//!   (`RLIMIT_AS`, on Linux only: macOS does not enforce it), so a file that needs more makes an
//!   allocation fail. Most make the child abort; a few are allowed to fail (`try_reserve`), and lopdf
//!   reads on with what it has after one (a stream it decodes stops short). So the child's allocator
//!   notes every allocation that fails (`WatchedAllocator`), and a child that saw one answers that it
//!   ran out of memory whatever it compared. The server kills a child that has not answered within
//!   `LIMITS.time`;
//! - a child that is killed, aborts, exits with an error or answers what cannot be read makes the
//!   comparison `Unreadable`, saying which of these it was. A reader that panics in the child is
//!   caught there (`guarded`).
//!
//! Each comparison has a child of its own, and comparisons may run at the same time: the limit is a
//! child's, not the server's.
//!
//! Under `cargo test` the process is a test binary, which has no `compare-files` command: a test
//! binary runs the child as itself, restricted to one test that calls `serve_in_test`
//! (`Child::test_harness`, `use_child`). Its harness prints a line before the test runs, so the answer
//! is the last line of the child's stdout.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::compare::{self, Comparison, Outcome};

/// The hidden command of the server's binary that makes it the child: `team-hub compare-files`.
pub const SUBCOMMAND: &str = "compare-files";
/// What a comparison may use.
pub const LIMITS: Limits = Limits { memory_bytes: 2 * 1024 * 1024 * 1024, time: Duration::from_secs(60) };
/// The most bytes of a child's answer that are read: twenty differences are a few kB.
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;
/// The most bytes of what a child says on stderr that are read, to tell why it failed.
const MAX_STDERR_BYTES: u64 = 64 * 1024;
/// The most bytes of the request a child reads from its stdin.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
/// How often the server looks whether a child has exited.
const POLL: Duration = Duration::from_millis(10);
/// The variable that makes a test binary the child (`Child::test_harness`).
const TEST_CHILD_ENV: &str = "TEAM_HUB_COMPARE_CHILD";
/// What Rust's allocator says on stderr before it aborts on an allocation that failed.
const ALLOCATION_FAILED: &[u8] = b"memory allocation of ";

pub const READER_FAILED: &str = "The files could not be compared: reading one of them failed";
const NOT_STARTED: &str = "The files could not be compared: the comparison could not be started";

fn out_of_memory(memory_bytes: u64) -> Comparison {
    Comparison::unreadable(format!("The files could not be compared: reading them needed more than {} MB of memory", memory_bytes / (1024 * 1024)))
}

/// Whether an allocation of this process has failed (`WatchedAllocator`).
static ALLOCATION_FAILED_HERE: AtomicBool = AtomicBool::new(false);

/// The system's allocator, noting when an allocation fails: the global allocator of any program that
/// may be the child (the server's binary; the test binaries that run as the child), so that the child
/// can tell an allocation that failed quietly (`try_reserve`) under its memory limit.
pub struct WatchedAllocator;

fn noted(pointer: *mut u8) -> *mut u8 {
    if pointer.is_null() {
        ALLOCATION_FAILED_HERE.store(true, Ordering::Relaxed);
    }

    pointer
}

// SAFETY: every call goes to `System` as it came; only a null result is noted.
unsafe impl GlobalAlloc for WatchedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        noted(unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        noted(unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        noted(unsafe { System.realloc(pointer, layout, new_size) })
    }
}

/// The allocator of the lib's own test binary, which runs as the child of its tests.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: WatchedAllocator = WatchedAllocator;

/// The memory and the time one comparison may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The address space of the child, in bytes (enforced on Linux).
    pub memory_bytes: u64,
    /// How long the child may take before it is killed.
    pub time: Duration,
}

/// The program a comparison runs in.
#[derive(Debug, Clone)]
pub struct Child {
    program: PathBuf,
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

impl Child {
    /// This server's own binary, with the hidden command.
    pub fn server() -> std::io::Result<Self> {
        Ok(Self::program(std::env::current_exe()?))
    }

    /// The server's binary at `program`, with the hidden command.
    pub fn program(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), args: vec![SUBCOMMAND.into()], env: Vec::new() }
    }

    /// The test binary this runs in, made to run only its test `test` (its path in the binary, as
    /// `cargo test` names it), which calls `serve_in_test`.
    pub fn test_harness(test: &str) -> std::io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            args: ["--exact", test, "--nocapture", "--test-threads=1", "--quiet"].into_iter().map(OsString::from).collect(),
            env: vec![(TEST_CHILD_ENV.into(), "1".into())],
        })
    }
}

/// The program comparisons run in, when it is not the server's own binary (`use_child`).
static CHILD: OnceLock<Child> = OnceLock::new();

/// From now on comparisons run in `child`: for a test binary (`Child::test_harness`). The first call
/// decides.
pub fn use_child(child: Child) {
    let _ = CHILD.set(child);
}

fn child() -> std::io::Result<Child> {
    if let Some(child) = CHILD.get() {
        return Ok(child.clone());
    }

    #[cfg(test)]
    return Child::test_harness("compare_process::tests::child");
    #[cfg(not(test))]
    Child::server()
}

/// What the child is asked: the files by their paths.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    expected: PathBuf,
    actual: PathBuf,
    actual_name: String,
    masked: bool,
    memory_bytes: u64,
}

/// What the child answers: a `Comparison`.
#[derive(Debug, Serialize, Deserialize)]
struct Answer {
    outcome: String,
    differences: Vec<String>,
}

/// The downloaded file at `actual` (the app named it `actual_name`) compared with the file at
/// `expected` as `compare::compare_download` does, in a child process within `LIMITS`.
pub fn compare_files(expected: &Path, actual: &Path, actual_name: &str, masked: bool) -> Comparison {
    match child() {
        Ok(child) => compare_in(&child, LIMITS, expected, actual, actual_name, masked),
        Err(_) => Comparison::unreadable(NOT_STARTED),
    }
}

/// `compare_files` in `child`, within `limits`.
pub fn compare_in(child: &Child, limits: Limits, expected: &Path, actual: &Path, actual_name: &str, masked: bool) -> Comparison {
    let request = Request { expected: expected.to_path_buf(), actual: actual.to_path_buf(), actual_name: actual_name.to_string(), masked, memory_bytes: limits.memory_bytes };
    let Ok(mut request) = serde_json::to_vec(&request) else { return Comparison::unreadable(NOT_STARTED) };
    request.push(b'\n');

    // Nothing of the server's environment is the child's business.
    let spawned = Command::new(&child.program)
        .args(&child.args)
        .env_clear()
        .envs(child.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut process) = spawned else { return Comparison::unreadable(NOT_STARTED) };
    let stdout = process.stdout.take().map(|stdout| read_at_most(stdout, MAX_ANSWER_BYTES));
    let stderr = process.stderr.take().map(|stderr| read_at_most(stderr, MAX_STDERR_BYTES));

    // A child that has already failed does not read it: what it says then tells why.
    if let Some(mut stdin) = process.stdin.take() {
        let _ = stdin.write_all(&request);
    }

    let finished = wait_within(&mut process, limits.time);
    let read = |reader: Option<JoinHandle<Vec<u8>>>| reader.and_then(|reader| reader.join().ok()).unwrap_or_default();

    answer(finished, &read(stdout), &read(stderr), limits)
}

/// Reads at most `max` bytes of `from` on a thread of its own, so that neither of a child's outputs
/// fills up while the server waits for it.
fn read_at_most(from: impl Read + Send + 'static, max: u64) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = from.take(max).read_to_end(&mut bytes);
        bytes
    })
}

/// Waits for `process` to exit, at most `time`; then kills it. Whether it exited successfully, or
/// `None` when it was killed for its time.
fn wait_within(process: &mut std::process::Child, time: Duration) -> Option<bool> {
    let deadline = Instant::now() + time;

    loop {
        match process.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                let _ = process.kill();
                let _ = process.wait();
                return None;
            }
            Err(_) => {
                let _ = process.kill();
                let _ = process.wait();
                return Some(false);
            }
        }
    }
}

/// The comparison a child made, from how it ended (`wait_within`) and what it wrote.
fn answer(finished: Option<bool>, stdout: &[u8], stderr: &[u8], limits: Limits) -> Comparison {
    match finished {
        None => Comparison::unreadable(format!("The files could not be compared: comparing them took longer than {} seconds", limits.time.as_secs_f64())),
        Some(true) => last_line(stdout).and_then(parsed).unwrap_or_else(|| Comparison::unreadable(READER_FAILED)),
        Some(false) if stderr.windows(ALLOCATION_FAILED.len()).any(|window| window == ALLOCATION_FAILED) => out_of_memory(limits.memory_bytes),
        Some(false) => Comparison::unreadable(READER_FAILED),
    }
}

/// The last line of `output` that is not blank.
fn last_line(output: &[u8]) -> Option<&[u8]> {
    output.split(|byte| *byte == b'\n').rev().find(|line| !line.iter().all(u8::is_ascii_whitespace))
}

fn parsed(line: &[u8]) -> Option<Comparison> {
    let answer: Answer = serde_json::from_slice(line).ok()?;
    let outcome = [Outcome::Matches, Outcome::Differs, Outcome::Unreadable].into_iter().find(|outcome| outcome.as_str() == answer.outcome)?;

    Some(Comparison { outcome, differences: answer.differences })
}

/// The comparison `compare` makes. The files come from the app under test: a reader that panics on
/// one makes it unreadable, and the child still answers.
fn guarded(compare: impl FnOnce() -> Comparison) -> Comparison {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(compare)).unwrap_or_else(|_| Comparison::unreadable(READER_FAILED))
}

/// The child's side: reads the request from stdin, limits its own memory, compares the files and
/// writes the answer to stdout. The exit code of the process. Called first thing by the server's
/// binary for `SUBCOMMAND`, before it starts a thread or writes a log line (`serve_in_test` in a test
/// binary).
pub fn serve() -> i32 {
    let mut request = Vec::new();

    if std::io::stdin().take(MAX_REQUEST_BYTES).read_to_end(&mut request).is_err() {
        return 2;
    }

    let Ok(request) = serde_json::from_slice::<Request>(&request) else { return 2 };

    // Before a byte of the files is read. A child that cannot be limited does not compare.
    if limit_memory(request.memory_bytes).is_err() {
        return 3;
    }

    let comparison = match (std::fs::read(&request.expected), std::fs::read(&request.actual)) {
        (Ok(expected), Ok(actual)) => guarded(|| compare::compare_download(&expected, &actual, &request.actual_name, request.masked)),
        _ => Comparison::unreadable(READER_FAILED),
    };
    // What was read after an allocation that failed quietly may be cut short: none of it counts.
    let comparison = if ALLOCATION_FAILED_HERE.load(Ordering::Relaxed) { out_of_memory(request.memory_bytes) } else { comparison };
    let answer = Answer { outcome: comparison.outcome.as_str().to_string(), differences: comparison.differences };
    let Ok(mut line) = serde_json::to_vec(&answer) else { return 4 };
    line.push(b'\n');
    let mut stdout = std::io::stdout().lock();

    match stdout.write_all(&line).and_then(|()| stdout.flush()) {
        Ok(()) => 0,
        Err(_) => 4,
    }
}

/// `serve` in a test binary started as the child (`Child::test_harness`), which then exits; in any
/// other run of the test, nothing.
pub fn serve_in_test() {
    if std::env::var_os(TEST_CHILD_ENV).is_some() {
        std::process::exit(serve());
    }
}

/// Limits the address space of this process to `bytes`, the hard limit too, so the comparison cannot
/// raise it again.
#[cfg(target_os = "linux")]
fn limit_memory(bytes: u64) -> std::io::Result<()> {
    use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

    // A hard limit already lower stays: raising it is not allowed.
    let limit = getrlimit(Resource::As).maximum.map_or(bytes, |hard| hard.min(bytes));

    Ok(setrlimit(Resource::As, Rlimit { current: Some(limit), maximum: Some(limit) })?)
}

/// macOS does not enforce `RLIMIT_AS`: there only the time is limited.
#[cfg(not(target_os = "linux"))]
fn limit_memory(_bytes: u64) -> std::io::Result<()> {
    Ok(())
}

/// `compare::compare_download` of `expected` and `actual` through a child process (for the tests of
/// `compare`): the bytes are written to files first.
#[cfg(test)]
pub(crate) fn compare_bytes(expected: &[u8], actual: &[u8], actual_name: &str, masked: bool) -> Comparison {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("team-hub-compare-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let (expected_file, actual_file) = (dir.join("expected"), dir.join("actual"));
    std::fs::write(&expected_file, expected).unwrap();
    std::fs::write(&actual_file, actual).unwrap();
    let comparison = compare_files(&expected_file, &actual_file, actual_name, masked);
    let _ = std::fs::remove_dir_all(&dir);

    comparison
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The child this test binary starts for the comparisons of its tests (`child`).
    #[test]
    fn child() {
        serve_in_test();
    }

    const SMALL: Limits = Limits { memory_bytes: 64 * 1024 * 1024, time: Duration::from_millis(1500) };

    #[test]
    fn a_child_that_answers_gives_its_comparison_after_what_its_harness_printed() {
        let answer = br#"{"outcome":"differs","differences":["pages: 2 instead of 3"]}"#;
        let stdout = [b"\nrunning 1 test\n".as_slice(), answer, b"\n"].concat();

        assert_eq!(answer_of(Some(true), &stdout, b""), Comparison { outcome: Outcome::Differs, differences: vec!["pages: 2 instead of 3".into()] });
        assert_eq!(answer_of(Some(true), br#"{"outcome":"matches","differences":[]}"#, b"").outcome, Outcome::Matches);
    }

    #[test]
    fn a_child_that_fails_runs_out_of_time_or_memory_or_answers_nonsense_makes_the_files_unreadable() {
        let unreadable = |why: &str| Comparison::unreadable(why);

        assert_eq!(answer_of(None, b"", b""), unreadable("The files could not be compared: comparing them took longer than 1.5 seconds"));
        assert_eq!(
            answer_of(Some(false), b"", b"memory allocation of 16777216 bytes failed\n"),
            unreadable("The files could not be compared: reading them needed more than 64 MB of memory")
        );
        assert_eq!(answer_of(Some(false), b"", b"thread 'main' panicked"), unreadable(READER_FAILED));
        assert_eq!(answer_of(Some(true), b"", b""), unreadable(READER_FAILED));
        assert_eq!(answer_of(Some(true), b"{\"outcome\":\"maybe\",\"differences\":[]}", b""), unreadable(READER_FAILED));
        assert_eq!(answer_of(Some(true), b"running 1 test", b""), unreadable(READER_FAILED));
        // An answer is believed only from a child that exited successfully.
        assert_eq!(answer_of(Some(false), br#"{"outcome":"matches","differences":[]}"#, b""), unreadable(READER_FAILED));
    }

    fn answer_of(finished: Option<bool>, stdout: &[u8], stderr: &[u8]) -> Comparison {
        answer(finished, stdout, stderr, SMALL)
    }

    #[test]
    fn an_allocation_that_fails_quietly_is_noted() {
        // This test binary's allocator is `WatchedAllocator`; no allocation of that size succeeds.
        let mut bytes: Vec<u8> = Vec::new();

        assert!(bytes.try_reserve_exact(isize::MAX as usize - 1).is_err());
        assert!(ALLOCATION_FAILED_HERE.load(Ordering::Relaxed));
    }

    #[test]
    fn a_reader_that_panics_makes_the_files_unreadable() {
        assert_eq!(guarded(|| panic!("a reader failed")), Comparison::unreadable(READER_FAILED));
        assert_eq!(guarded(|| compare::compare(b"a", b"a")).outcome, Outcome::Matches);
    }

    #[test]
    fn the_files_are_compared_in_a_child_that_reads_them_by_their_paths() {
        assert_eq!(compare_bytes(b"id;total\n1;120\n", b"id;total\n1;120\n", "orders.csv", true).outcome, Outcome::Matches);
        assert_eq!(
            compare_bytes(b"id;total\n1;120\n", b"id;total\n1;<secret:TOTAL>\n", "orders.csv", false),
            compare::compare_download(b"id;total\n1;120\n", b"id;total\n1;<secret:TOTAL>\n", "orders.csv", false)
        );

        // A file gone between the server's look and the child's read.
        let missing = std::env::temp_dir().join("team-hub-compare-no-such-file");
        assert_eq!(compare_files(&missing, &missing, "x.csv", false), Comparison::unreadable(READER_FAILED));
    }

    #[test]
    fn a_child_that_cannot_be_started_makes_the_files_unreadable() {
        let child = Child::program("/no/such/team-hub");
        let file = std::env::temp_dir();
        let comparison = compare_in(&child, LIMITS, &file, &file, "x", false);

        // Spawning says so where the system reports the failed exec (macOS); in an emulated Linux
        // container it was only seen as a child that failed once started.
        assert!([Comparison::unreadable(NOT_STARTED), Comparison::unreadable(READER_FAILED)].contains(&comparison), "{comparison:?}");
    }
}
