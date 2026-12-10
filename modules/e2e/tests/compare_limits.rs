//! The limits of the child process the files of a scenario's expected result are compared in
//! (TEAM-92, `compare_process`): a PDF built to use up memory as it loads is unreadable, and the
//! server's own memory stays as it was; a comparison past its time is killed, one past its processor
//! time is stopped by the kernel, and a child whose server dies dies with it (TEAM-97). The child is
//! this test binary, running only `compare_child`.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use hub_mod_e2e::compare::{Comparison, Outcome, MAX_PDF_STREAM_BYTES};
use hub_mod_e2e::compare_process::{self, Child, Limits, LIMITS};

#[global_allocator]
static ALLOCATOR: compare_process::WatchedAllocator = compare_process::WatchedAllocator;

/// The child process of the tests here.
#[test]
fn compare_child() {
    compare_process::serve_in_test();
}

fn child() -> Child {
    Child::test_harness("compare_child").unwrap()
}

/// The object every object stream of `memory_eater` holds, by its number.
const EATEN: usize = 1_000_000;

/// A PDF of `streams` object streams, each one string of just under `MAX_PDF_STREAM_BYTES`, deflated
/// to some 16 kB. lopdf decodes every object stream as the PDF loads, within that limit each, and
/// keeps what is in each until all are read: some 16 MB of memory for each, from a file of a few MB.
/// They all hold object `EATEN`, so one deflated stream serves for all.
fn memory_eater(streams: usize) -> Vec<u8> {
    static DEFLATED: std::sync::OnceLock<(usize, Vec<u8>)> = std::sync::OnceLock::new();
    let (first, deflated) = DEFLATED.get_or_init(|| {
        let header = format!("{EATEN} 0 (");
        let mut deflated = ZlibEncoder::new(Vec::new(), Compression::best());
        deflated.write_all(header.as_bytes()).unwrap();
        let chunk = [b'a'; 64 * 1024];
        let mut left = MAX_PDF_STREAM_BYTES - 1024 - header.len();

        while left > 0 {
            let take = left.min(chunk.len());
            deflated.write_all(&chunk[..take]).unwrap();
            left -= take;
        }

        deflated.write_all(b")").unwrap();
        (header.len() - 1, deflated.finish().unwrap())
    });
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    let catalog = streams + 1;

    for index in 1..=streams {
        offsets.push(pdf.len());
        pdf.extend(format!("{index} 0 obj\n<< /Type /ObjStm /N 1 /First {first} /Filter /FlateDecode /Length {} >>\nstream\n", deflated.len()).as_bytes());
        pdf.extend(deflated);
        pdf.extend(b"\nendstream\nendobj\n");
    }

    let catalog_at = pdf.len();
    pdf.extend(format!("{catalog} 0 obj\n<< /Type /Catalog /Pages {} 0 R >>\nendobj\n", catalog + 1).as_bytes());
    let pages_at = pdf.len();
    pdf.extend(format!("{} 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\n", catalog + 1).as_bytes());

    // The object inside the streams is in no table: lopdf keeps what each stream holds.
    let xref_at = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", streams + 1).as_bytes());
    offsets.iter().for_each(|offset| pdf.extend(format!("{offset:010} 00000 n \n").as_bytes()));
    pdf.extend(format!("{catalog} 2\n{catalog_at:010} 00000 n \n{pages_at:010} 00000 n \n").as_bytes());
    pdf.extend(format!("trailer\n<< /Size {} /Root {catalog} 0 R >>\nstartxref\n{xref_at}\n%%EOF\n", catalog + 2).as_bytes());

    pdf
}

/// `bytes` written to a file of their own, which goes with the value.
struct TempFile(PathBuf);

impl TempFile {
    fn new(name: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("team-hub-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What the kernel says of this process's memory, in kB: `VmHWM` is the most it has ever had.
#[cfg(target_os = "linux")]
fn memory_kb(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with(field)).unwrap();

    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// RLIMIT_AS is enforced only on Linux.
#[cfg(target_os = "linux")]
#[test]
fn a_pdf_built_to_use_up_memory_as_it_loads_is_unreadable_and_the_server_memory_stays_flat() {
    // Some 3 GB once loaded, past the child's 2 GB.
    let pdf = TempFile::new("memory-eater.pdf", &memory_eater(200));
    let expected = TempFile::new("expected.pdf", &memory_eater(1));
    let peak_before = memory_kb("VmHWM:");

    let comparison = compare_process::compare_in(&child(), LIMITS, &expected.0, &pdf.0, "report.pdf", false);

    assert_eq!(comparison, Comparison::unreadable("The files could not be compared: reading them needed more than 2048 MB of memory"));
    // The server read neither file: its memory never grew by more than what starting a child and the
    // other tests here take, far from the gigabytes the PDF takes.
    let grown = memory_kb("VmHWM:").saturating_sub(peak_before);
    assert!(grown < 64 * 1024, "the server's memory grew by {grown} kB");
}

#[test]
fn a_comparison_past_its_time_is_killed_and_unreadable() {
    // Without a memory limit worth the name, the child loads the PDF until it is killed.
    let pdf = TempFile::new("slow.pdf", &memory_eater(200));
    let expected = TempFile::new("slow-expected.pdf", &memory_eater(1));
    let limits = Limits { memory_bytes: 64 * 1024 * 1024 * 1024, time: Duration::from_millis(300), cpu: Duration::from_secs(60) };

    let comparison = compare_process::compare_in(&child(), limits, &expected.0, &pdf.0, "report.pdf", false);

    assert_eq!(comparison, Comparison::unreadable("The files could not be compared: comparing them took longer than 0.3 seconds"));
}

#[test]
fn a_pdf_that_fits_the_limits_is_compared_in_the_child() {
    // Loaded both, some 80 MB: no pages either.
    let pdf = TempFile::new("fits.pdf", &memory_eater(2));
    let other = TempFile::new("fits-other.pdf", &memory_eater(3));

    assert_eq!(compare_process::compare_in(&child(), LIMITS, &pdf.0, &other.0, "report.pdf", false).outcome, Outcome::Matches);
}

#[test]
fn a_comparison_past_its_processor_time_is_stopped_by_the_kernel_without_the_server() {
    // The server would wait half a minute; the child's own processor limit ends it after a second.
    let pdf = TempFile::new("busy.pdf", &memory_eater(400));
    let expected = TempFile::new("busy-expected.pdf", &memory_eater(1));
    let limits = Limits { memory_bytes: 64 * 1024 * 1024 * 1024, time: Duration::from_secs(30), cpu: Duration::from_secs(1) };
    let begun = std::time::Instant::now();

    let comparison = compare_process::compare_in(&child(), limits, &expected.0, &pdf.0, "report.pdf", false);

    assert_eq!(comparison, Comparison::unreadable("The files could not be compared: comparing them took longer than 1 seconds"));
    assert!(begun.elapsed() < Duration::from_secs(25), "it took {:?}", begun.elapsed());
}

/// The variable that makes this test binary the "server" of `a_child_dies_with_its_server`: the two
/// files to compare, separated by a newline.
#[cfg(target_os = "linux")]
const SERVER_ENV: &str = "TEAM_HUB_COMPARE_TEST_SERVER";

/// The "server" a test kills while its child compares: compares the files `SERVER_ENV` names, with a
/// time far past the test's.
#[cfg(target_os = "linux")]
#[test]
fn compare_server() {
    let Ok(files) = std::env::var(SERVER_ENV) else { return };
    let (expected, actual) = files.split_once('\n').unwrap();
    let limits = Limits { memory_bytes: 64 * 1024 * 1024 * 1024, time: Duration::from_secs(600), cpu: Duration::from_secs(600) };

    compare_process::compare_in(&child(), limits, expected.as_ref(), actual.as_ref(), "report.pdf", false);
}

/// The parent and the state (`R`, `S`, `Z`…) of process `pid`, from `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<(u32, char)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name, in parentheses, may hold spaces: what follows its last `)` is "state ppid …".
    let mut after = stat[stat.rfind(')')? + 1..].split_whitespace();
    let state = after.next()?.chars().next()?;

    Some((after.next()?.parse().ok()?, state))
}

/// The processes whose parent is `parent`.
#[cfg(target_os = "linux")]
fn children_of(parent: u32) -> Vec<u32> {
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| process(*pid).is_some_and(|(of, _)| of == parent))
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn a_child_dies_with_its_server() {
    let pdf = TempFile::new("orphan.pdf", &memory_eater(200));
    let expected = TempFile::new("orphan-expected.pdf", &memory_eater(1));
    let mut server = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "compare_server", "--nocapture", "--test-threads=1", "--quiet"])
        .env(SERVER_ENV, format!("{}\n{}", expected.0.display(), pdf.0.display()))
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let child = loop {
        if let Some(child) = children_of(server.id()).first() {
            break *child;
        }

        assert!(std::time::Instant::now() < deadline, "the server started no child");
        std::thread::sleep(Duration::from_millis(20));
    };

    // Well into loading the PDF, which takes it seconds more. The server dies as a stopped one
    // would, with no chance to kill its child.
    std::thread::sleep(Duration::from_millis(500));
    server.kill().unwrap();
    server.wait().unwrap();

    // Gone at once, or a zombie nobody reaps (in a container this binary's parent may be process 1).
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while process(child).is_some_and(|(_, state)| state != 'Z') {
        assert!(std::time::Instant::now() < deadline, "the child {child} outlived its server");
        std::thread::sleep(Duration::from_millis(20));
    }
}
