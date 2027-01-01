//! Ending every process a thread's turn started (TEAM-94; docs/sidecar-protocol.md § The process).
//!
//! An engine may start the agent's commands in a session of their own, as Claude Code does:
//! a program the agent leaves running in the background then belongs to neither the helper's
//! process group nor, once its shell has ended, the helper's process tree. Killing the group
//! does not reach it.
//!
//! On Linux each helper therefore runs under a keeper: the process the core starts forks the
//! helper and stays behind as a child subreaper (`PR_SET_CHILD_SUBREAPER`). Whatever the helper
//! starts stays below the keeper: a process whose parent ends is handed to the keeper, not to
//! the system, wherever its session or group. When the helper ends, or the core asks for the
//! end of the turn (SIGTERM), or the core itself is gone, the keeper kills every process below
//! it, collects them, and exits with the helper's own status. The helper still leads a process
//! group of its own, which the core also kills, as before.
//!
//! The keeper starts as a fork of a process with many threads, so from the fork on it uses
//! nothing but system calls on memory of its own stack: no allocation, no lock, no formatting,
//! nothing that can panic. Right after it has forked the helper it executes the binary it was
//! forked from once more (`/proc/self/exe`), as a keeper only (TEAM-98): an entry that runs
//! before `main` in every binary with the core (`KEEPER_ENTRY`) takes the new image over and
//! never lets it reach `main`, so a running turn does not hold a copy-on-write snapshot of the
//! core's memory. Where that exec fails (no `/proc`), the fork goes on as the keeper itself.
//!
//! The keeper never writes a core dump: it is not dumpable and its core size limit is 0. A
//! helper that dies of SIGSEGV or SIGABRT still ends its keeper by the same signal, so the core
//! reports the turn as killed, as it would without a keeper.
//!
//! macOS has no subreaper: there the helper's process group is killed and nothing more; a
//! program in a session of its own outlives the turn (a documented known gap).

use std::time::Duration;

/// The name the keeper shows (`/proc/<pid>/comm`, `ps`): at most 15 bytes.
pub const KEEPER_NAME: &str = "team-hub-keeper";

/// How long the core waits for the keeper to end the turn's processes before it kills the
/// keeper's group outright.
pub(crate) const KEEPER_WAIT: Duration = Duration::from_secs(5);

/// Ends a helper's turn and everything it started: the helper's process group at once and,
/// on Linux, every other process below its keeper. `keeper` is the process the core started,
/// `group` the helper's own process group (the same process where there is no keeper).
///
/// Only while the keeper is not yet collected: the core's turns go through `Ending`.
#[cfg(unix)]
pub(crate) fn end(keeper: u32, group: u32) {
    // The group first: the keeper collects the helper, whose pid names the group, only once
    // it has been asked to end the turn.
    crate::threads::kill_group(group);

    if keeper != group {
        // SAFETY: the caller has not collected the keeper, its own child, so the pid is still its.
        unsafe {
            libc::kill(keeper as i32, libc::SIGTERM);
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn end(keeper: u32, _group: u32) {
    crate::threads::kill_group(keeper);
}

/// A turn's processes, ended once: by `stop` once its grace is over, by the turn's own task
/// when the helper's output closes, or when that task is dropped with the turn under way. The
/// turn's task collects the keeper only after this, and the signals are sent under the lock,
/// so none of them reaches a pid that is free again, or another process's by then.
pub(crate) struct Ending {
    keeper: u32,
    group: u32,
    ended: std::sync::Mutex<bool>,
}

impl Ending {
    pub(crate) fn new(keeper: u32, group: u32) -> Self {
        Self { keeper, group, ended: std::sync::Mutex::new(false) }
    }

    /// Ends the turn's processes (`end`), unless that was done already.
    pub(crate) fn end(&self) {
        let mut ended = self.ended.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

        if !*ended {
            *ended = true;
            end(self.keeper, self.group);
        }
    }
}

/// The helper's process, as the keeper reports it once it has forked the helper.
#[cfg(target_os = "linux")]
pub(crate) struct Keeper {
    read: std::os::fd::OwnedFd,
    write: Option<std::os::fd::OwnedFd>,
}

/// Where there is no keeper.
#[cfg(not(target_os = "linux"))]
pub(crate) struct Keeper;

/// Makes the command start its program under a keeper. Call `Keeper::helper` once the command
/// has been spawned.
#[cfg(target_os = "linux")]
pub(crate) fn keep_the_tree(command: &mut tokio::process::Command) -> std::io::Result<Keeper> {
    // Read here, before the fork: inside the child `getppid` could already name another process.
    // SAFETY: getpid has no preconditions.
    keep_the_tree_for(command, unsafe { libc::getpid() })
}

/// `keep_the_tree`, with the keeper watching `core` as the process whose end ends the turn.
#[cfg(target_os = "linux")]
fn keep_the_tree_for(command: &mut tokio::process::Command, core: libc::pid_t) -> std::io::Result<Keeper> {
    use std::os::fd::FromRawFd;

    let mut ends = [0; 2];

    // SAFETY: `pipe2` fills both slots with new descriptors that nothing else owns.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }

    // SAFETY: as above, the two descriptors are new and owned here alone.
    let (read, write) = unsafe { (std::os::fd::OwnedFd::from_raw_fd(ends[0]), std::os::fd::OwnedFd::from_raw_fd(ends[1])) };
    let report = ends[1];

    // The keeper executes this binary again and relies on `KEEPER_ENTRY` there. Naming the entry
    // here links it into every binary that can start a keeper, whatever the linker drops.
    std::hint::black_box(&KEEPER_ENTRY);

    // The keeper's image is started by the same loader as the core's: a library path the core
    // was given (an AppImage, a packaged build) is handed on, made here, before the fork.
    let library_path = std::env::var_os("LD_LIBRARY_PATH").and_then(|path| {
        let mut entry = b"LD_LIBRARY_PATH=".to_vec();

        entry.extend_from_slice(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()));
        std::ffi::CString::new(entry).ok()
    });

    // SAFETY: `keeper::split` keeps to what may run after a fork of a multithreaded process.
    unsafe {
        command.pre_exec(move || keeper::split(core, report, library_path.as_deref()));
    }

    Ok(Keeper { read, write: Some(write) })
}

/// Run by the C runtime before `main` (and before the test harness's own `main`) in every
/// process image of a binary that can start a keeper: it returns at once, unless the image is
/// a keeper the core executed (`keeper::KEEPER_VARIABLE` set), which it never returns from.
#[cfg(target_os = "linux")]
#[used]
#[link_section = ".init_array"]
static KEEPER_ENTRY: extern "C" fn() = keeper::entry;

#[cfg(not(target_os = "linux"))]
pub(crate) fn keep_the_tree(_command: &mut tokio::process::Command) -> std::io::Result<Keeper> {
    Ok(Keeper)
}

impl Keeper {
    /// The helper's pid, which is also its process group, as the keeper reported it. None where
    /// there is no keeper (not Linux, or the system refused the subreaper): the process the core
    /// started is then the helper itself. Blocks until the keeper has written it, which it does
    /// right after the fork.
    #[cfg(target_os = "linux")]
    pub(crate) fn helper(mut self) -> Option<u32> {
        use std::io::Read;

        // The core's copy of the writing end: without it the read ends once the keeper's is closed.
        drop(self.write.take());

        let mut said = [0_u8; 4];
        let mut pipe = std::fs::File::from(self.read);

        pipe.read_exact(&mut said).ok().map(|()| u32::from_ne_bytes(said)).filter(|pid| *pid > 0)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn helper(self) -> Option<u32> {
        None
    }
}

#[cfg(target_os = "linux")]
mod keeper {
    use std::ptr::null_mut;

    use libc::{c_int, c_ulong, pid_t};

    /// The most children one round looks at; more are taken in the next round.
    const LISTED: usize = 512;
    /// How long the keeper sleeps when no signal comes: it then looks again (has the core gone?).
    const PAUSE_NANOS: libc::c_long = 50_000_000;
    const NAME: &[u8; 16] = b"team-hub-keeper\0";
    /// The one variable of a keeper's environment: `<core> <helper> <report>`, the pids of the
    /// core and of the helper, and the descriptor of the core's pipe for the helper's pid.
    pub(super) const KEEPER_VARIABLE: &[u8; 16] = b"TEAM_HUB_KEEPER\0";
    /// The program a keeper executes: the binary its process was forked from.
    const THIS_BINARY: &[u8; 15] = b"/proc/self/exe\0";

    fn errno() -> c_int {
        // SAFETY: the location of this thread's errno is always valid.
        unsafe { *libc::__errno_location() }
    }

    /// Runs in the child the core forked, right before it would execute the helper. Returns in
    /// the helper's process, which then executes the helper; never returns in the keeper.
    ///
    /// # Safety
    /// Only in a `pre_exec` closure: the process is a fresh fork. `report` is the writing end of
    /// the core's pipe for the helper's pid.
    pub(super) unsafe fn split(core: pid_t, report: c_int, library_path: Option<&std::ffi::CStr>) -> std::io::Result<()> {
        let mut waited: libc::sigset_t = std::mem::zeroed();
        let mut before: libc::sigset_t = std::mem::zeroed();

        libc::sigemptyset(&mut waited);
        libc::sigaddset(&mut waited, libc::SIGCHLD);
        libc::sigaddset(&mut waited, libc::SIGTERM);

        // Blocked before the fork, so that no SIGTERM of the core comes before the keeper waits for it.
        if libc::sigprocmask(libc::SIG_BLOCK, &waited, &mut before) != 0 {
            return Err(std::io::Error::last_os_error());
        }

        if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1 as c_ulong, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong) != 0 {
            // No subreaper on this system (a seccomp profile that refuses it): the helper runs as
            // the core's own child, leading the group it was given, as on systems without one.
            libc::sigprocmask(libc::SIG_SETMASK, &before, null_mut());

            return Ok(());
        }

        // Named before the fork, so the name is there by the time the core's spawn returns
        // (the helper's own name comes back with its exec).
        libc::prctl(libc::PR_SET_NAME, NAME.as_ptr() as c_ulong, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong);

        let helper = libc::fork();

        if helper < 0 {
            return Err(std::io::Error::last_os_error());
        }

        if helper == 0 {
            // The helper: the signal mask it would have had, and a process group of its own, so
            // that a helper that kills its own group (as the Claude Code helper does on stop)
            // does not kill its keeper.
            libc::sigprocmask(libc::SIG_SETMASK, &before, null_mut());
            libc::setpgid(0, 0);

            return Ok(());
        }

        // Every file but the report goes: the helper's standard input and output (the core
        // must see them close when the helper ends), the spawn's own pipe, and any descriptor of
        // the core's other work. The report stays open across the exec, to be written there.
        close_every_file_but(report);
        libc::fcntl(report, libc::F_SETFD, 0);
        become_a_keeper_of_its_own(core, helper, report, library_path);

        keep(core, helper, report)
    }

    /// Executes this binary again as a keeper only, whose `entry` calls `keep` with the same
    /// three numbers. Returns only if the exec failed; the process then still is the fork.
    unsafe fn become_a_keeper_of_its_own(core: pid_t, helper: pid_t, report: c_int, library_path: Option<&std::ffi::CStr>) {
        let variable = Path::new()
            .text(&KEEPER_VARIABLE[..KEEPER_VARIABLE.len() - 1])
            .text(b"=")
            .number(core)
            .text(b" ")
            .number(helper)
            .text(b" ")
            .number(report);
        // Nothing of the core's environment (its key, say): only what the keeper needs, and the
        // library path the loader may need to start the binary.
        let arguments: [*const libc::c_char; 2] = [NAME.as_ptr().cast(), std::ptr::null()];
        let environment: [*const libc::c_char; 3] = [variable.as_ptr(), library_path.map_or(std::ptr::null(), std::ffi::CStr::as_ptr), std::ptr::null()];

        libc::execve(THIS_BINARY.as_ptr().cast(), arguments.as_ptr(), environment.as_ptr());
    }

    /// Runs before `main` in every process image of a binary with the core (`KEEPER_ENTRY`).
    /// Returns at once where `KEEPER_VARIABLE` is not set; where it is, the image is a keeper and
    /// never reaches `main`.
    pub(super) extern "C" fn entry() {
        // SAFETY: before `main`, in the image's one thread; `getenv` reads the environment the
        // image was given, and everything else is a system call on memory of this stack.
        unsafe {
            let value = libc::getenv(KEEPER_VARIABLE.as_ptr().cast());

            if value.is_null() {
                return;
            }

            let mut numbers = [0 as pid_t; 3];
            let mut count = 0;
            let mut number: i64 = -1;
            let mut at = value;

            loop {
                let byte = *at as u8;

                if byte.is_ascii_digit() {
                    number = number.max(0).saturating_mul(10).saturating_add(i64::from(byte - b'0'));
                } else {
                    if number >= 0 {
                        if let Some(slot) = numbers.get_mut(count) {
                            *slot = number.min(i64::from(pid_t::MAX)) as pid_t;
                        }

                        count += 1;
                        number = -1;
                    }

                    if byte == 0 {
                        break;
                    }
                }

                at = at.add(1);
            }

            let [core, helper, report] = numbers;
            let mut info: libc::siginfo_t = std::mem::zeroed();

            // Only the keeper the core executed has the helper as its child and the report open:
            // any other process given the variable leaves without running its program.
            if count != 3
                || helper <= 0
                || libc::waitid(libc::P_PID, helper as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) != 0
                || libc::fcntl(report, libc::F_GETFD) < 0
            {
                libc::_exit(1);
            }

            keep(core, helper, report)
        }
    }

    /// The keeper gives no core dump, whatever ends it: a helper that dies of SIGSEGV or
    /// SIGABRT ends its keeper by the same signal (`exit_as`). Not dumpable stops a dump to a
    /// program as well (`core_pattern` of `|apport` or `|systemd-coredump`), which the size
    /// limit alone does not; the limit stays for a fork whose exec failed all the same.
    /// Only in the keeper, after the helper's fork: the helper and its commands keep theirs.
    unsafe fn stop_core_dumps() {
        let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };

        libc::setrlimit(libc::RLIMIT_CORE, &none);
        libc::prctl(libc::PR_SET_DUMPABLE, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong);
    }

    /// The keeper's life: reports the helper, then waits for the helper's end, the core's
    /// SIGTERM or the core's own end; from the first of these on it kills every child it has,
    /// round after round (a killed process's children become its children), and once the core
    /// asked or is gone and nothing is left, it exits as the helper did. `report` is the one
    /// file still open; the subreaper and the blocked SIGCHLD and SIGTERM come through an exec.
    unsafe fn keep(core: pid_t, helper: pid_t, report: c_int) -> ! {
        // An exec names the process after its file: the name comes back before the core,
        // reading the report, can look for it.
        libc::prctl(libc::PR_SET_NAME, NAME.as_ptr() as c_ulong, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong);
        stop_core_dumps();

        let mut waited: libc::sigset_t = std::mem::zeroed();

        libc::sigemptyset(&mut waited);
        libc::sigaddset(&mut waited, libc::SIGCHLD);
        libc::sigaddset(&mut waited, libc::SIGTERM);
        libc::sigprocmask(libc::SIG_BLOCK, &waited, null_mut());

        let said = (helper as u32).to_ne_bytes();

        libc::write(report, said.as_ptr().cast(), said.len());
        libc::close(report);

        // Signals a person or a terminal sends do not end the keeper: it would leave the turn's
        // processes to the system. (SIGCHLD and SIGTERM stay blocked, and are waited for.)
        for signal in [libc::SIGINT, libc::SIGHUP, libc::SIGQUIT, libc::SIGPIPE, libc::SIGUSR1, libc::SIGUSR2] {
            libc::signal(signal, libc::SIG_IGN);
        }

        let me = libc::getpid();
        let mut children: [pid_t; LISTED] = [0; LISTED];
        let mut helper_ended = false;
        // The helper never became the helper: its exec failed. The core's spawn then waits for
        // the keeper to exit, and does not ask it to.
        let mut never_ran = false;
        let mut helper_status: Option<c_int> = None;
        let mut ending = false;
        let pause = libc::timespec { tv_sec: 0, tv_nsec: PAUSE_NANOS };
        let short = libc::timespec { tv_sec: 0, tv_nsec: 1_000_000 };

        loop {
            if libc::getppid() != core {
                ending = true;
            }

            if !helper_ended && has_ended(helper) {
                helper_ended = true;
                // Until its exec, the helper bears the keeper's name, given before the fork.
                never_ran = bears_the_keepers_name(helper);
            }

            let released = ending || never_ran;

            match list_children(me, me, &mut children) {
                Some(count) => {
                    if released && helper_status.is_some() && count == 0 {
                        exit_as(helper_status);
                    }

                    for &child in children.iter().take(count) {
                        let mut status: c_int = 0;

                        // The helper is collected only at the end: until then its pid, which
                        // is also its group's, stays its own for the core's kill of that group.
                        if child == helper && helper_status.is_none() {
                            if released {
                                libc::kill(helper, libc::SIGKILL);

                                if libc::waitpid(helper, &mut status, libc::WNOHANG) == helper {
                                    helper_status = Some(status);
                                }
                            }

                            continue;
                        }

                        if released || helper_ended {
                            libc::kill(child, libc::SIGKILL);
                        }

                        libc::waitpid(child, &mut status, libc::WNOHANG);
                    }
                }
                None => {
                    // No /proc to list children with: the keeper can only kill the helper and
                    // collect what ends, and exits once nothing is left.
                    if ending && helper_status.is_none() {
                        libc::kill(helper, libc::SIGKILL);
                    }

                    loop {
                        let mut status: c_int = 0;
                        let collected = libc::waitpid(-1, &mut status, libc::WNOHANG);

                        if collected == helper {
                            helper_status = Some(status);
                        }

                        if collected > 0 || (collected < 0 && errno() == libc::EINTR) {
                            continue;
                        }

                        if collected < 0 && helper_status.is_some() {
                            exit_as(helper_status);
                        }

                        break;
                    }
                }
            }

            // Once released, each round is only as far apart as the killed take to die: the core
            // waits for the keeper's exit to say the turn is over.
            let wait = if released || ending { &short } else { &pause };

            if libc::sigtimedwait(&waited, null_mut(), wait) == libc::SIGTERM {
                ending = true;
            }
        }
    }

    /// Whether the process (alive, or ended and not collected) still bears the keeper's name.
    unsafe fn bears_the_keepers_name(pid: pid_t) -> bool {
        let path = Path::new().text(b"/proc/").number(pid).text(b"/comm");
        let file = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);

        if file < 0 {
            return false;
        }

        let mut name = [0_u8; 32];
        let read = libc::read(file, name.as_mut_ptr().cast(), name.len());

        libc::close(file);

        // `comm` is the name and a newline.
        read == NAME.len() as isize && name.get(..NAME.len() - 1) == NAME.get(..NAME.len() - 1) && name.get(NAME.len() - 1) == Some(&b'\n')
    }

    /// The helper has ended (it is not collected: it stays a zombie until the keeper ends).
    unsafe fn has_ended(helper: pid_t) -> bool {
        let mut info: libc::siginfo_t = std::mem::zeroed();

        libc::waitid(libc::P_PID, helper as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) == 0 && info.si_pid() == helper
    }

    /// Exits the way the helper did: with its exit code, or killed by its signal (without a
    /// core dump, `stop_core_dumps`).
    unsafe fn exit_as(status: Option<c_int>) -> ! {
        match status {
            Some(status) if libc::WIFEXITED(status) => libc::_exit(libc::WEXITSTATUS(status)),
            Some(status) if libc::WIFSIGNALED(status) => {
                let signal = libc::WTERMSIG(status);
                let mut only: libc::sigset_t = std::mem::zeroed();

                libc::signal(signal, libc::SIG_DFL);
                libc::sigemptyset(&mut only);
                libc::sigaddset(&mut only, signal);
                libc::sigprocmask(libc::SIG_UNBLOCK, &only, null_mut());
                libc::kill(libc::getpid(), signal);
                libc::_exit(128 + signal)
            }
            _ => libc::_exit(1),
        }
    }

    /// Lets go of every file the fork brought along but `kept`.
    unsafe fn close_every_file_but(kept: c_int) {
        let below = kept <= 0 || libc::syscall(libc::SYS_close_range, 0 as libc::c_uint, (kept - 1) as libc::c_uint, 0 as libc::c_uint) == 0;
        let above = libc::syscall(libc::SYS_close_range, (kept + 1) as libc::c_uint, libc::c_uint::MAX, 0 as libc::c_uint) == 0;

        if below && above {
            return;
        }

        let mut limit: libc::rlimit = std::mem::zeroed();
        let highest = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 { limit.rlim_cur.min(65_536) as c_int } else { 1024 };

        for descriptor in (0..highest).filter(|descriptor| *descriptor != kept) {
            libc::close(descriptor);
        }
    }

    /// A path (or the keeper's environment variable) built on the stack, ended by a NUL for the
    /// system calls.
    struct Path {
        bytes: [u8; 64],
        length: usize,
    }

    impl Path {
        fn new() -> Self {
            Self { bytes: [0; 64], length: 0 }
        }

        fn text(mut self, text: &[u8]) -> Self {
            for &byte in text {
                // One byte stays free for the final NUL.
                if self.length + 1 < self.bytes.len() {
                    self.bytes[self.length] = byte;
                    self.length += 1;
                }
            }

            self
        }

        fn number(self, number: pid_t) -> Self {
            let mut digits = [0_u8; 12];
            let mut count = 0;
            let mut left = number.unsigned_abs();

            while count < digits.len() {
                digits[digits.len() - 1 - count] = b'0' + (left % 10) as u8;
                count += 1;
                left /= 10;

                if left == 0 {
                    break;
                }
            }

            self.text(&digits[digits.len() - count..])
        }

        /// The path without its NUL.
        #[cfg(test)]
        fn shown(&self) -> &[u8] {
            &self.bytes[..self.length]
        }

        fn as_ptr(&self) -> *const libc::c_char {
            // The byte after the last one written is still the NUL it was made with.
            self.bytes.as_ptr().cast()
        }
    }

    /// Reads numbers separated by anything else from `descriptor`, into `into` from `count` on.
    unsafe fn read_numbers(descriptor: c_int, into: &mut [pid_t], mut count: usize) -> usize {
        let mut chunk = [0_u8; 1024];
        let mut number: i64 = -1;

        loop {
            let read = libc::read(descriptor, chunk.as_mut_ptr().cast(), chunk.len());

            if read < 0 && errno() == libc::EINTR {
                continue;
            }

            if read <= 0 {
                break;
            }

            for &byte in chunk.iter().take(read as usize) {
                if byte.is_ascii_digit() {
                    number = number.max(0).saturating_mul(10).saturating_add(i64::from(byte - b'0'));
                } else if number >= 0 {
                    if let Some(slot) = into.get_mut(count) {
                        *slot = number as pid_t;
                        count += 1;
                    }

                    number = -1;
                }
            }
        }

        if number >= 0 {
            if let Some(slot) = into.get_mut(count) {
                *slot = number as pid_t;
                count += 1;
            }
        }

        count
    }

    /// The children of task `task` of process `me`, living or ended and not collected: from the
    /// kernel's own list when it keeps one (each thread has its own; the keeper has one thread),
    /// else by reading every process's parent from /proc. None without /proc.
    unsafe fn list_children(me: pid_t, task: pid_t, children: &mut [pid_t; LISTED]) -> Option<usize> {
        let path = Path::new().text(b"/proc/").number(me).text(b"/task/").number(task).text(b"/children");
        let listed = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);

        if listed >= 0 {
            let count = read_numbers(listed, children, 0);

            libc::close(listed);

            return Some(count);
        }

        scan_for_children(me, children)
    }

    /// Every process of /proc whose parent is `me`.
    unsafe fn scan_for_children(me: pid_t, children: &mut [pid_t; LISTED]) -> Option<usize> {
        let folder = libc::open(b"/proc\0".as_ptr().cast(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC);

        if folder < 0 {
            return None;
        }

        let mut entries = [0_u8; 4096];
        let mut count = 0;

        loop {
            let read = libc::syscall(libc::SYS_getdents64, folder, entries.as_mut_ptr(), entries.len());

            if read <= 0 {
                break;
            }

            let mut at = 0_usize;

            // linux_dirent64: d_ino u64, d_off i64, d_reclen u16, d_type u8, d_name NUL-ended.
            while at + 19 < read as usize {
                let record = u16::from_ne_bytes([entries.get(at + 16).copied().unwrap_or(0), entries.get(at + 17).copied().unwrap_or(0)]) as usize;

                if record == 0 {
                    break;
                }

                let mut pid: pid_t = 0;
                let mut digits = 0;

                for &byte in entries.iter().skip(at + 19).take(record.saturating_sub(19)) {
                    if byte == 0 {
                        break;
                    }

                    if !byte.is_ascii_digit() {
                        digits = 0;
                        break;
                    }

                    pid = pid.saturating_mul(10).saturating_add(pid_t::from(byte - b'0'));
                    digits += 1;
                }

                if digits > 0 && parent_of(pid) == Some(me) {
                    if let Some(slot) = children.get_mut(count) {
                        *slot = pid;
                        count += 1;
                    }
                }

                at += record;
            }
        }

        libc::close(folder);

        Some(count)
    }

    /// The parent of `pid`, from `/proc/<pid>/stat`: `pid (name) state ppid …`, where the name
    /// may itself hold spaces and parentheses, so the last `)` ends it.
    unsafe fn parent_of(pid: pid_t) -> Option<pid_t> {
        let path = Path::new().text(b"/proc/").number(pid).text(b"/stat");
        let file = libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);

        if file < 0 {
            return None;
        }

        let mut stat = [0_u8; 512];
        let read = libc::read(file, stat.as_mut_ptr().cast(), stat.len());

        libc::close(file);

        if read <= 0 {
            return None;
        }

        let text = stat.get(..read as usize)?;
        let closing = text.iter().rposition(|byte| *byte == b')')?;
        // ") S 1234 …": skip the parenthesis, a space, the state and a space.
        let mut parent: pid_t = 0;
        let mut seen = false;

        for &byte in text.iter().skip(closing + 4) {
            if !byte.is_ascii_digit() {
                break;
            }

            parent = parent.saturating_mul(10).saturating_add(pid_t::from(byte - b'0'));
            seen = true;
        }

        seen.then_some(parent)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_path_is_built_with_its_numbers_and_ends_with_a_nul() {
            let path = Path::new().text(b"/proc/").number(40213).text(b"/task/").number(7).text(b"/children");

            assert_eq!(path.shown(), b"/proc/40213/task/7/children");
            assert_eq!(path.bytes[path.length], 0);
            assert_eq!(Path::new().number(0).shown(), b"0");
            assert_eq!(Path::new().text(&[b'x'; 100]).shown().len(), 63, "it stops short of its end, which stays a NUL");
        }

        #[test]
        fn numbers_are_read_whatever_separates_them_and_however_the_reads_cut_them() {
            let mut ends = [0; 2];

            // SAFETY: a new pipe, written and read here alone.
            unsafe {
                assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);

                let text = b"12 345 6\n7";

                libc::write(ends[1], text.as_ptr().cast(), text.len());
                libc::close(ends[1]);

                let mut found = [0; 8];
                let count = read_numbers(ends[0], &mut found, 0);

                libc::close(ends[0]);
                assert_eq!(&found[..count], &[12, 345, 6, 7]);
            }
        }

        #[test]
        fn a_keeper_is_not_dumpable_and_may_write_no_core() {
            // SAFETY: the child of the fork calls only system calls, then `_exit`.
            unsafe {
                let child = libc::fork();

                assert!(child >= 0);

                if child == 0 {
                    stop_core_dumps();

                    let mut limit: libc::rlimit = std::mem::zeroed();
                    let limited = libc::getrlimit(libc::RLIMIT_CORE, &mut limit) == 0 && limit.rlim_cur == 0 && limit.rlim_max == 0;
                    let dumpable = libc::prctl(libc::PR_GET_DUMPABLE, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong, 0 as c_ulong);

                    libc::_exit(if !limited { 2 } else if dumpable != 0 { 3 } else { 0 });
                }

                let mut status = 0;

                assert_eq!(libc::waitpid(child, &mut status, 0), child);
                // 2: the core size limit is not 0; 3: the process is still dumpable.
                assert!(libc::WIFEXITED(status));
                assert_eq!(libc::WEXITSTATUS(status), 0);
            }
        }

        #[test]
        fn the_parent_of_this_process_is_read_from_proc() {
            // SAFETY: getpid and getppid have no preconditions.
            let (me, parent) = unsafe { (libc::getpid(), libc::getppid()) };

            // SAFETY: reads this process's own /proc entry.
            assert_eq!(unsafe { parent_of(me) }, Some(parent));
        }

        #[test]
        fn the_kernels_list_and_the_scan_of_proc_name_the_same_children() {
            let mut started: Vec<std::process::Child> = (0..3).map(|_| std::process::Command::new("sleep").arg("30").spawn().unwrap()).collect();
            // The children were started by this thread, so they are on its task's list.
            // SAFETY: getpid and gettid have no preconditions; both listings read /proc only.
            let (me, task) = unsafe { (libc::getpid(), libc::gettid()) };
            let mut listed = [0; LISTED];
            let mut scanned = [0; LISTED];
            let listed_count = unsafe { list_children(me, task, &mut listed) }.unwrap();
            let scanned_count = unsafe { scan_for_children(me, &mut scanned) }.unwrap();
            let mut ours: Vec<pid_t> = started.iter().map(|child| child.id() as pid_t).collect();

            for child in &mut started {
                let _ = child.kill();
                let _ = child.wait();
            }

            ours.sort_unstable();

            // Other tests of this binary start children of their own at the same time.
            for found in [&listed[..listed_count], &scanned[..scanned_count]] {
                assert!(ours.iter().all(|pid| found.contains(pid)), "{ours:?} not all in {found:?}");
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::process::Stdio;
    use std::time::Instant;

    use tokio::io::AsyncReadExt;

    use super::*;

    /// A program in a session of its own, in the background, the way Claude Code's shell leaves
    /// one (TEAM-41): `setsid -f` forks, so it is not even the shell's child. The shell says the
    /// program's pid, and goes on only then: it reads the pid from a pipe, which closes once the
    /// program has said it and takes the shell's own output (3) instead. After a mere pause, a busy
    /// machine lets the shell say `ready` or end while the program has said nothing yet.
    const ESCAPED: &str = "exec 3>&1; echo \"$(setsid -f sh -c 'echo $$; exec sleep 300 >&3')\"";

    /// `(process group, session)` of a process.
    fn group_and_session(pid: u32) -> (u32, u32) {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let fields: Vec<&str> = stat.rsplit_once(") ").unwrap().1.split_whitespace().collect();

        (fields[2].parse().unwrap(), fields[3].parse().unwrap())
    }

    fn parent(pid: u32) -> u32 {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();

        stat.rsplit_once(") ").unwrap().1.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    fn running(pid: u32) -> bool {
        // A zombie has ended; only its parent's wait is missing.
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')))
    }

    async fn gone_within(pid: u32, limit: Duration) -> bool {
        wait_for_exit(|| running(pid), limit).await
    }

    async fn wait_for_exit(mut alive: impl FnMut() -> bool, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        // A transient /proc read failure can look like an exit. If the confirmation
        // still sees the process, keep waiting within the original deadline.
        loop {
            if !alive() && !alive() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn an_inconclusive_exit_check_retries_without_ignoring_the_deadline() {
        let mut observations = [false, true, true, false, false].into_iter();
        assert!(wait_for_exit(|| observations.next().unwrap(), Duration::from_secs(2)).await);
        assert!(observations.next().is_none());
        assert!(!wait_for_exit(|| true, Duration::ZERO).await);
    }

    struct Started {
        child: tokio::process::Child,
        keeper: u32,
        helper: u32,
        /// The pids the script said before `ready`.
        said: Vec<u32>,
        stdout: tokio::process::ChildStdout,
    }

    /// The soft and the hard limit of a process's core size, as `/proc/<pid>/limits` shows them.
    fn core_limits(pid: u32) -> (String, String) {
        let limits = std::fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
        let line = limits.lines().find_map(|line| line.strip_prefix("Max core file size")).unwrap();
        let mut fields = line.split_whitespace();

        (fields.next().unwrap().to_string(), fields.next().unwrap().to_string())
    }

    /// A helper (a shell running `script`) under a keeper, as `threads.rs` starts one, read
    /// until it says `ready`.
    async fn under_a_keeper(script: &str) -> Started {
        under_a_keeper_in(script, None).await
    }

    /// `under_a_keeper`, with the keeper and the helper working in `folder`.
    async fn under_a_keeper_in(script: &str, folder: Option<&std::path::Path>) -> Started {
        let mut command = tokio::process::Command::new("sh");

        command.args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true).process_group(0);

        if let Some(folder) = folder {
            command.current_dir(folder);
        }

        let keeper = keep_the_tree(&mut command).unwrap();
        let mut child = command.spawn().unwrap();
        let keeper_pid = child.id().unwrap();
        let helper = tokio::task::spawn_blocking(move || keeper.helper()).await.unwrap().expect("the keeper reports the helper");
        let mut stdout = child.stdout.take().unwrap();
        let mut said = String::new();
        let mut buffer = [0_u8; 256];

        while !said.contains("ready") {
            let read = stdout.read(&mut buffer).await.unwrap();

            assert!(read > 0, "the helper ended before it was ready: {said}");
            said.push_str(&String::from_utf8_lossy(&buffer[..read]));
        }

        let said = said.lines().filter_map(|line| line.trim().parse().ok()).collect();

        Started { child, keeper: keeper_pid, helper, said, stdout }
    }

    #[tokio::test]
    async fn the_keeper_names_itself_and_reports_the_helper_which_leads_a_group_of_its_own() {
        let mut started = under_a_keeper("echo ready; exec sleep 300").await;
        let comm = std::fs::read_to_string(format!("/proc/{}/comm", started.keeper)).unwrap();

        assert_eq!(comm.trim(), KEEPER_NAME);
        assert_eq!(parent(started.helper), started.keeper, "the helper is the keeper's child");
        assert_eq!(group_and_session(started.helper).0, started.helper, "the helper leads a process group of its own");
        assert_eq!(group_and_session(started.keeper).0, started.keeper, "and the keeper one of its own, apart from the helper's");

        end(started.keeper, started.helper);

        let status = tokio::time::timeout(KEEPER_WAIT, started.child.wait()).await.unwrap().unwrap();

        assert!(!running(started.helper));
        // The helper was killed with SIGKILL, and the keeper ends the way the helper did.
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGKILL));
    }

    #[tokio::test]
    async fn the_keeper_runs_as_a_program_of_its_own_and_not_as_a_copy_of_the_core() {
        let mut started = under_a_keeper("echo ready; exec sleep 300").await;
        // The arguments change only with an exec: a fork of the core would show the core's.
        let arguments = std::fs::read(format!("/proc/{}/cmdline", started.keeper)).unwrap();

        assert_eq!(arguments, format!("{KEEPER_NAME}\0").into_bytes(), "the keeper is still a copy of the core: {}", String::from_utf8_lossy(&arguments));
        // The exec names the process after its file: the keeper gives itself its name again
        // before it reports the helper.
        assert_eq!(std::fs::read_to_string(format!("/proc/{}/comm", started.keeper)).unwrap().trim(), KEEPER_NAME);
        assert_eq!(parent(started.helper), started.keeper);
        // Only the keeper gives up its core dumps: the helper keeps the core's limit.
        assert_eq!(core_limits(started.helper), core_limits(std::process::id()));

        end(started.keeper, started.helper);

        let status = tokio::time::timeout(KEEPER_WAIT, started.child.wait()).await.unwrap().unwrap();

        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGKILL));
    }

    #[tokio::test]
    async fn a_helper_that_dies_of_sigabrt_ends_its_keeper_by_that_signal_and_no_core_is_written() {
        let folder = std::env::temp_dir().join(format!("team-hub-keeper-core-{}", std::process::id()));

        std::fs::create_dir_all(&folder).unwrap();

        // The helper gives no core of its own (`ulimit -c 0`): what is checked is its keeper's.
        let mut started = under_a_keeper_in("ulimit -c 0; echo ready; read line; kill -ABRT $$", Some(&folder)).await;

        assert_eq!(core_limits(started.keeper), ("0".to_string(), "0".to_string()), "the keeper may still write a core");

        // The helper reads a line, then aborts.
        let mut stdin = started.child.stdin.take().unwrap();

        tokio::io::AsyncWriteExt::write_all(&mut stdin, b"go\n").await.unwrap();
        assert!(gone_within(started.helper, Duration::from_secs(5)).await, "the helper did not abort");

        end(started.keeper, started.helper);

        let status = tokio::time::timeout(KEEPER_WAIT, started.child.wait()).await.unwrap().unwrap();
        let cores: Vec<_> = std::fs::read_dir(&folder).unwrap().filter_map(Result::ok).map(|entry| entry.file_name()).collect();

        std::fs::remove_dir_all(&folder).unwrap();

        // The core sees the turn killed by the helper's own signal, as without a keeper.
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&status), Some(libc::SIGABRT));
        assert!(!std::os::unix::process::ExitStatusExt::core_dumped(&status), "the keeper dumped core");
        assert!(cores.is_empty(), "a core was written: {cores:?}");
    }

    #[test]
    fn a_process_given_the_keepers_variable_that_is_no_keeper_leaves_without_running_its_program() {
        // This test binary, listing its tests unless the entry before `main` stops it: pid 1 is
        // not its child, so it is not a keeper the core executed.
        let variable = std::str::from_utf8(&keeper::KEEPER_VARIABLE[..keeper::KEEPER_VARIABLE.len() - 1]).unwrap();
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .env(variable, "1 1 0")
            .stdin(Stdio::null())
            .output()
            .unwrap();

        assert_eq!(ran.status.code(), Some(1), "{}", String::from_utf8_lossy(&ran.stdout));
        assert!(ran.stdout.is_empty(), "the program ran: {}", String::from_utf8_lossy(&ran.stdout));
    }

    #[tokio::test]
    async fn ending_the_turn_ends_a_program_in_a_session_of_its_own() {
        let mut started = under_a_keeper(&format!("{ESCAPED}; echo ready; exec sleep 300")).await;
        let escaped = started.said[0];

        assert!(running(escaped));
        // Out of the helper's group and session: killing the group, all the core did before
        // the keeper, never reaches it.
        assert_ne!(group_and_session(escaped), group_and_session(started.helper));
        assert_eq!(parent(escaped), started.keeper, "the program its parent left is the keeper's, not the system's");

        end(started.keeper, started.helper);

        assert!(tokio::time::timeout(KEEPER_WAIT, started.child.wait()).await.is_ok(), "the keeper ends");
        assert!(gone_within(escaped, Duration::from_secs(2)).await, "the program in a session of its own outlived the turn");
    }

    #[tokio::test]
    async fn when_the_helper_ends_by_itself_what_it_left_running_ends_too_and_the_keeper_exits_as_it_did() {
        // The helper reports the program and exits 7 at once: an ordinary end of a turn.
        let mut started = under_a_keeper(&format!("{ESCAPED}; echo ready; exit 7")).await;
        let escaped = started.said[0];
        let mut rest = Vec::new();

        // The program holds the helper's output too: it closes only once that is gone as well.
        assert!(tokio::time::timeout(Duration::from_secs(5), started.stdout.read_to_end(&mut rest)).await.is_ok(), "the helper's output never closed");
        assert!(gone_within(escaped, Duration::from_secs(2)).await, "the program the helper left running outlived the turn");
        // The helper is kept, ended and not collected, until the core says the turn is over:
        // until then its pid, which is its group's too, is nobody else's.
        assert!(std::fs::read_to_string(format!("/proc/{}/stat", started.helper)).is_ok());

        end(started.keeper, started.helper);

        let status = tokio::time::timeout(KEEPER_WAIT, started.child.wait()).await.unwrap().unwrap();

        assert_eq!(status.code(), Some(7));
    }

    #[tokio::test]
    async fn the_keeper_ends_the_turn_on_sigterm_alone_while_the_helper_still_works() {
        let mut started = under_a_keeper(&format!("{ESCAPED}; echo ready; exec sleep 300")).await;
        let escaped = started.said[0];

        // SAFETY: the keeper is this test's child and not yet collected.
        unsafe {
            libc::kill(started.keeper as i32, libc::SIGTERM);
        }

        assert!(tokio::time::timeout(KEEPER_WAIT, started.child.wait()).await.is_ok(), "the keeper ends");
        assert!(!running(started.helper));
        assert!(gone_within(escaped, Duration::from_secs(2)).await);
    }

    #[test]
    fn a_turn_is_ended_once_and_no_signal_follows() {
        use std::os::unix::process::CommandExt;

        let spawn = || std::process::Command::new("sleep").arg("300").process_group(0).spawn().unwrap();
        let mut turn = spawn();
        let ending = Ending::new(turn.id(), turn.id());

        ending.end();

        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&turn.wait().unwrap()), Some(libc::SIGKILL));

        // The turn's task ended the turn and collected its process, whose pid is another's by
        // the time a `stop` whose grace ran out comes: that stop signals nothing.
        let mut another = spawn();
        let late = Ending::new(another.id(), another.id());

        *late.ended.lock().unwrap() = true;
        late.end();
        std::thread::sleep(Duration::from_millis(200));

        assert!(running(another.id()), "a turn that was ended already was signalled again");

        let _ = another.kill();
        let _ = another.wait();
    }

    #[tokio::test]
    async fn a_helper_that_cannot_be_executed_fails_the_spawn_and_leaves_no_keeper() {
        let spawned = tokio::task::spawn_blocking(|| {
            let mut command = tokio::process::Command::new("/nonexistent/team-hub-helper");

            command.stdout(Stdio::piped()).process_group(0);

            let _keeper = keep_the_tree(&mut command).unwrap();

            command.spawn().map(|_| ())
        });
        // The spawn waits for the keeper to exit: a keeper that waited for the core would hang it.
        let outcome = tokio::time::timeout(Duration::from_secs(10), spawned).await.expect("the spawn hung on the keeper").unwrap();

        assert_eq!(outcome.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    /// Set for the run of this test binary that plays a core which dies with its turn under way.
    const PLAY_A_DYING_CORE: &str = "TEAM_HUB_TEST_PLAY_A_DYING_CORE";

    /// Not a test on its own: the core of `a_keeper_whose_core_is_gone_ends_the_turn_without_being_asked`,
    /// run in a process of its own. It starts a turn that leaves a program running, says the
    /// pids, and exits without ending anything, as a core that crashes would.
    #[tokio::test]
    async fn play_a_core_that_dies_with_its_turn_under_way() {
        if std::env::var_os(PLAY_A_DYING_CORE).is_none() {
            return;
        }

        let started = under_a_keeper(&format!("{ESCAPED}; echo ready; exec sleep 300")).await;

        println!("keeper={} helper={} escaped={}", started.keeper, started.helper, started.said[0]);
        std::process::exit(0);
    }

    #[test]
    fn a_keeper_whose_core_is_gone_ends_the_turn_without_being_asked() {
        let played = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "process_tree::tests::play_a_core_that_dies_with_its_turn_under_way", "--nocapture", "--test-threads=1"])
            .env(PLAY_A_DYING_CORE, "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&played.stdout);
        // The test harness writes the test's name on the same line before it.
        let line = said.lines().find_map(|line| line.split_once("keeper=").map(|(_, rest)| rest)).unwrap_or_else(|| panic!("the core said nothing: {said}"));
        let pids: Vec<u32> = format!("keeper={line}").split_whitespace().filter_map(|field| field.split_once('=')?.1.parse().ok()).collect();
        let until = Instant::now() + Duration::from_secs(3);

        while pids.iter().any(|pid| running(*pid)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }

        for (what, pid) in ["the keeper", "the helper", "the program in a session of its own"].iter().zip(&pids) {
            assert!(!running(*pid), "{what} ({pid}) outlived the core");
        }
    }
}
