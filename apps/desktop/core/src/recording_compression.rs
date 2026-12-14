//! A headless runner sends a lighter copy of each WebM recording (docs/cloud-runner.md →
//! "Recordings"). e2e records VP9 at a fixed rate, about 0.6–0.9 Mbit/s, and most of a test's
//! frames repeat the one before: ffmpeg drops the repeated frames and encodes the rest at a
//! constant quality, which measured SSIM 0.992–0.996 against the original at about a tenth of its
//! size, text still readable. The copy goes under the report's path for the original, so the
//! server and the report never tell the two apart.
//!
//! Nothing here can fail a test: when ffmpeg is missing, fails, runs too long, writes nothing or
//! nothing smaller, the original goes as it is and the job's log says why. The desktop app keeps
//! its originals on the desktop and sends the same lighter copy of each (TEAM-161,
//! `recording_upload.rs`); a copy still past what one file may take is made again, harder
//! (`compress_harder`).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The variable naming the ffmpeg to run, for an image that keeps it elsewhere and for tests;
/// `ffmpeg` on the `PATH` without it.
pub const FFMPEG_VAR: &str = "TEAM_HUB_FFMPEG";

/// What a recording may take to compress: a minute, and three seconds more for each megabyte of
/// it, at most five minutes. The server fails a job it has not heard from for ten minutes
/// (`RUNNER_QUIET_MINUTES`), and nothing is sent while ffmpeg runs; each upload is heard.
fn budget(size: u64) -> Duration {
    Duration::from_secs((60 + 3 * size / (1024 * 1024)).min(5 * 60))
}

/// The ffmpeg the runner uses: `TEAM_HUB_FFMPEG` when it is set, otherwise `ffmpeg` on the `PATH`.
pub fn ffmpeg_from_env() -> PathBuf {
    std::env::var_os(FFMPEG_VAR).filter(|value| !value.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

/// Whether a file the report names is a recording this compresses: WebM, by its extension.
pub fn is_webm(path: &str) -> bool {
    Path::new(path).extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("webm"))
}

/// A lighter copy of a recording, in a file of the runner's own that goes when this is dropped.
#[derive(Debug)]
pub struct Compressed {
    path: PathBuf,
    pub size: u64,
}

impl Compressed {
    pub fn open(&self) -> std::io::Result<File> {
        File::open(&self.path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Compressed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A file of the runner's own for ffmpeg to write, made new under a random name in the system's
/// temporary folder. Not beside the recording: the results folder is the job's, and a link the
/// job's code left at a name ffmpeg is told to write would make the runner write through it.
fn scratch_file() -> std::io::Result<(PathBuf, File)> {
    let mut random = [0u8; 12];
    getrandom::fill(&mut random).map_err(|error| std::io::Error::other(format!("no random numbers: {error}")))?;
    let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = std::env::temp_dir().join(format!("team-hub-recording-{name}.webm"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;

    Ok((path, file))
}

/// Compresses the recording read from `input` (a file already opened and checked to be inside
/// the results folder), `size` bytes long, with the ffmpeg at `ffmpeg`. Answers the copy when it
/// is smaller than the original, otherwise why there is none, for the job's log.
///
/// ffmpeg reads the recording from its standard input, the file opened here, and is told it is
/// Matroska (WebM): it never opens a path the job's code could have swapped for a link meanwhile,
/// and a file that is something else (a playlist that names other files, say) is refused, not
/// followed. Its output goes to a file of the runner's own (`scratch_file`).
pub fn compress(ffmpeg: &Path, input: File, size: u64) -> Result<Compressed, String> {
    compress_within(ffmpeg, input, size, budget(size), Strength::Light)
}

/// A copy lighter still, for a recording whose `compress` copy is past what one file may take
/// (TEAM-161): at most 10 frames a second, at half the width and height, at a lower quality. It
/// has a budget of its own, like `compress`.
pub fn compress_harder(ffmpeg: &Path, input: File, size: u64) -> Result<Compressed, String> {
    compress_within(ffmpeg, input, size, budget(size), Strength::Hard)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Strength {
    Light,
    Hard,
}

impl Strength {
    /// The video filter and the constant quality of the copy.
    fn settings(self) -> (&'static str, &'static str) {
        match self {
            Strength::Light => ("mpdecimate=max=25", "30"),
            Strength::Hard => ("fps=10,scale=trunc(iw/4)*2:trunc(ih/4)*2,mpdecimate=max=25", "40"),
        }
    }
}

fn compress_within(ffmpeg: &Path, input: File, size: u64, budget: Duration, strength: Strength) -> Result<Compressed, String> {
    let (path, output) = scratch_file().map_err(|error| format!("no temporary file for ffmpeg ({error})"))?;
    drop(output);
    // From here the scratch file goes with `copy` whatever happens.
    let mut copy = Compressed { path, size: 0 };
    let (filter, quality) = strength.settings();
    let threads = std::thread::available_parallelism().map(|count| count.get() / 2).unwrap_or(1).max(1);

    let mut child = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-y", "-f", "matroska", "-i", "pipe:0"])
        .args(["-vf", filter, "-fps_mode", "vfr"])
        .args(["-c:v", "libvpx-vp9", "-crf", quality, "-b:v", "0", "-deadline", "good", "-cpu-used", "4", "-row-mt", "1"])
        // A key frame at least every two seconds, so a seek in the player lands close.
        .args(["-force_key_frames", "expr:gte(t,n_forced*2)", "-c:a", "copy"])
        .args(["-threads", &threads.to_string(), "-f", "webm"])
        .arg(copy.path())
        .stdin(Stdio::from(input))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| if error.kind() == std::io::ErrorKind::NotFound { "ffmpeg is not installed".to_string() } else { format!("ffmpeg did not start ({error})") })?;

    let started = Instant::now();

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > budget => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("ffmpeg took longer than {} s", budget.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("ffmpeg could not be watched ({error})"));
            }
        }
    };

    if !status.success() {
        return Err(match status.code() {
            Some(code) => format!("ffmpeg ended with exit code {code}"),
            None => "ffmpeg was stopped by a signal".to_string(),
        });
    }

    copy.size = std::fs::metadata(copy.path()).map(|metadata| metadata.len()).unwrap_or(0);

    if copy.size == 0 {
        return Err("ffmpeg wrote nothing".to_string());
    }

    if copy.size >= size {
        return Err(format!("the compressed copy is not smaller ({} KB against {} KB)", copy.size / 1024, size / 1024));
    }

    Ok(copy)
}

/// Megabytes to one decimal, for the job's log.
pub fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("hub-desktop-compress-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();

        folder
    }

    fn input(folder: &Path, bytes: &[u8]) -> (File, u64) {
        let path = folder.join("video.webm");
        std::fs::write(&path, bytes).unwrap();

        (File::open(&path).unwrap(), bytes.len() as u64)
    }

    #[test]
    fn webm_recordings_are_compressed_and_nothing_else() {
        assert!(is_webm("a/attempt-1/video/video.webm"));
        assert!(is_webm("a/VIDEO.WEBM"));
        assert!(!is_webm("a/clip.mp4"));
        assert!(!is_webm("a/failure.png"));
        assert!(!is_webm("webm"));
        assert_eq!(budget(0), Duration::from_secs(60));
        assert_eq!(budget(10 * 1024 * 1024), Duration::from_secs(90));
        assert_eq!(budget(2000 * 1024 * 1024), Duration::from_secs(300));
    }

    #[test]
    fn without_ffmpeg_the_original_goes() {
        let folder = folder("missing");
        let (file, size) = input(&folder, b"not really a video");

        let refused = compress(&folder.join("no-such-ffmpeg"), file, size).unwrap_err();

        assert_eq!(refused, "ffmpeg is not installed");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A stand-in for ffmpeg: a script that writes `bytes` bytes to its last argument and exits
    /// with `code`, after `sleep` seconds.
    #[cfg(unix)]
    fn fake_ffmpeg(folder: &Path, bytes: usize, code: i32, sleep: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script = folder.join("ffmpeg");
        let body = format!(
            "#!/bin/sh\nsleep {sleep}\nfor last in \"$@\"; do :; done\nhead -c {bytes} /dev/zero > \"$last\"\nexit {code}\n"
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        script
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_is_not_smaller_empty_or_failed_is_not_sent() {
        let folder = folder("fallback");

        let (file, size) = input(&folder, &[1u8; 100]);
        let refused = compress(&fake_ffmpeg(&folder, 100, 0, 0), file, size).unwrap_err();
        assert_eq!(refused, "the compressed copy is not smaller (0 KB against 0 KB)");

        let (file, size) = input(&folder, &[1u8; 100]);
        assert_eq!(compress(&fake_ffmpeg(&folder, 0, 0, 0), file, size).unwrap_err(), "ffmpeg wrote nothing");

        let (file, size) = input(&folder, &[1u8; 100]);
        assert_eq!(compress(&fake_ffmpeg(&folder, 10, 3, 0), file, size).unwrap_err(), "ffmpeg ended with exit code 3");

        let (file, size) = input(&folder, &[1u8; 100]);
        let refused = compress_within(&fake_ffmpeg(&folder, 10, 0, 5), file, size, Duration::from_millis(300), Strength::Light).unwrap_err();
        assert_eq!(refused, "ffmpeg took longer than 0 s");

        // A smaller copy is taken, and its file goes with it.
        let (file, size) = input(&folder, &[1u8; 100]);
        let copy = compress(&fake_ffmpeg(&folder, 10, 0, 0), file, size).unwrap();
        assert_eq!(copy.size, 10);
        let place = copy.path().to_path_buf();
        assert!(place.starts_with(std::env::temp_dir()) && place.exists());
        drop(copy);
        assert!(!place.exists());

        let _ = std::fs::remove_dir_all(&folder);
    }

    fn on_path(program: &str) -> bool {
        Command::new(program).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
    }

    /// With a real ffmpeg (skipped without one): a recording much like e2e's (VP9, 1280x720,
    /// 25 fps, most of it a still page) comes out smaller, still WebM, with a key frame at least
    /// every two seconds.
    #[test]
    fn a_real_recording_comes_out_smaller_and_still_seekable() {
        if !on_path("ffmpeg") || !on_path("ffprobe") {
            eprintln!("ffmpeg or ffprobe is not on the PATH; skipped");
            return;
        }

        let folder = folder("real");
        let original = folder.join("video.webm");
        let made = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=25:duration=4"])
            .args(["-f", "lavfi", "-i", "color=c=white:size=1280x720:rate=25:duration=4"])
            .args(["-filter_complex", "[0][1]concat=n=2:v=1[v]", "-map", "[v]", "-c:v", "libvpx-vp9", "-b:v", "800k", "-deadline", "realtime", "-cpu-used", "8"])
            .arg(&original)
            .status()
            .unwrap();
        assert!(made.success());
        let size = std::fs::metadata(&original).unwrap().len();

        let copy = compress(Path::new("ffmpeg"), File::open(&original).unwrap(), size).unwrap();
        assert!(copy.size < size, "{} is not smaller than {size}", copy.size);

        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v", "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0"])
            .arg(copy.path())
            .output()
            .unwrap();
        let keys: Vec<f64> = String::from_utf8_lossy(&probe.stdout)
            .lines()
            .filter(|line| line.contains('K'))
            .filter_map(|line| line.split(',').next()?.parse().ok())
            .collect();
        assert!(keys.len() >= 3, "key frames at {keys:?}");
        assert!(keys.windows(2).all(|pair| pair[1] - pair[0] < 2.5), "key frames at {keys:?}");

        let _ = std::fs::remove_dir_all(&folder);
    }

    /// With a real ffmpeg (skipped without one): the harder copy is half the width and height and
    /// smaller than the light one.
    #[test]
    fn a_harder_copy_is_smaller_still_at_half_the_size() {
        if !on_path("ffmpeg") || !on_path("ffprobe") {
            eprintln!("ffmpeg or ffprobe is not on the PATH; skipped");
            return;
        }

        let folder = folder("harder");
        let original = folder.join("video.webm");
        let made = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=25:duration=4"])
            .args(["-c:v", "libvpx-vp9", "-b:v", "800k", "-deadline", "realtime", "-cpu-used", "8"])
            .arg(&original)
            .status()
            .unwrap();
        assert!(made.success());
        let size = std::fs::metadata(&original).unwrap().len();

        let light = compress(Path::new("ffmpeg"), File::open(&original).unwrap(), size).unwrap();
        let hard = compress_harder(Path::new("ffmpeg"), File::open(&original).unwrap(), size).unwrap();
        assert!(hard.size < light.size, "{} is not smaller than {}", hard.size, light.size);

        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v", "-show_entries", "stream=width,height", "-of", "csv=p=0"])
            .arg(hard.path())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "640,360");

        let _ = std::fs::remove_dir_all(&folder);
    }

}
