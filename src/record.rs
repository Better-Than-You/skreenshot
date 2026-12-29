//! Screen recording through a detached gpu-screen-recorder. One recording at a time.

use std::fs::{self, File};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::audio;
use crate::capture;
use crate::config::{Config, Container, Device, RecordOptions};
use crate::overlay;
use crate::theme::Theme;
use crate::ui::Rect;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Region(Rect),
    Output(String),
    /// The system share picker.
    Portal,
}

pub const RECORDER: &str = "gpu-screen-recorder";
const STATE_FILE: &str = "recording.json";
const LOG_FILE: &str = "recorder.log";
const SETTLE: Duration = Duration::from_millis(700);
const POLL: Duration = Duration::from_millis(50);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const WATCH_POLL: Duration = Duration::from_secs(1);

/// The recording we started. `start` is field 22 of /proc/PID/stat, so a reused PID never matches.
/// The times are CLOCK_MONOTONIC milliseconds, which every process reads the same way.
#[derive(Clone, Debug, PartialEq)]
struct State {
    pid: i32,
    start: u64,
    file: PathBuf,
    /// Set by `stop` before it signals the recorder, so the end counts as asked for.
    stopping: bool,
    started_ms: u64,
    /// Total length of the pauses that have ended.
    paused_ms: u64,
    /// When the current pause began, if the recording is paused.
    paused_at_ms: Option<u64>,
    area: String,
    mic: Option<String>,
    audio: Option<String>,
    container: Container,
    fps: u32,
}

/// What the menu shows about the running recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    /// Recorded time, pauses excluded.
    pub elapsed: Duration,
    pub paused: bool,
    /// "682 × 468" for a region, the output name, or "Window".
    pub area: String,
    /// None when the microphone is off.
    pub mic: Option<String>,
    /// None when system audio is off.
    pub audio: Option<String>,
    pub container: Container,
    pub fps: u32,
}

fn now_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime only writes into `ts`, which lives for the call.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

/// Recorded time: from the start to now (or to the current pause), less the pauses that ended.
fn elapsed_ms(started: u64, paused: u64, paused_at: Option<u64>, now: u64) -> u64 {
    paused_at.unwrap_or(now).saturating_sub(started).saturating_sub(paused)
}

/// The area the menu shows for a source.
fn describe(source: &Source) -> String {
    match source {
        Source::Region(rect) => format!("{} × {}", rect.w.round() as i64, rect.h.round() as i64),
        Source::Output(name) => name.clone(),
        Source::Portal => "Window".into(),
    }
}

fn device_name(device: Option<&Device>, default: &str) -> String {
    device.map_or_else(|| default.to_string(), |d| d.label.clone())
}

/// `$XDG_RUNTIME_DIR/skreenshot`, created on demand.
pub fn state_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .ok_or("XDG_RUNTIME_DIR is not set, so skreenshot cannot track recordings")?;
    let dir = PathBuf::from(base).join("skreenshot");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

pub fn is_running() -> bool {
    state_dir().map(|dir| current(&dir).is_some()).unwrap_or(false)
}

/// Starts recording and returns once the recorder is confirmed to be running.
pub fn start(config: &Config, source: &Source, options: RecordOptions, cursor: bool) -> Result<(), String> {
    let dir = state_dir()?;
    if current(&dir).is_some() {
        return Err("A recording is already running. Stop it first.".into());
    }
    // Only a switched-on side with a chosen device can be missing, so only then is the list read.
    if (options.mic && options.mic_device.is_some()) || (options.audio && options.audio_device.is_some()) {
        let devices = audio::list()?;
        if let Some(label) = audio::missing(&options, &devices) {
            return Err(format!(
                "\"{label}\" is not connected. Choose another device in the Screen Recording menu, or change it in config.json."
            ));
        }
    }
    let webm = match options.container {
        Container::Webm => Some(webm_codec(&video_info()?)?),
        _ => None,
    };
    let file =
        capture::new_path(&config.recording_dir, &config.recording_name, extension(options.container))?;
    let args = gsr_args(source, options.clone(), cursor, &file, webm)?;

    let log = File::create(dir.join(LOG_FILE)).map_err(|e| format!("cannot write the recorder log: {e}"))?;
    let mut cmd = Command::new(RECORDER);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::from(log));
    // SAFETY: setsid is a plain libc call that runs in the child before exec.
    unsafe {
        cmd.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => format!("{RECORDER} is not installed or not in PATH"),
        _ => format!("cannot start {RECORDER}: {e}"),
    })?;

    let pid = child.id() as i32;
    let Some((_, start)) = proc_stat(pid) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{RECORDER} exited before it could be tracked"));
    };
    let state = State {
        pid,
        start,
        file,
        stopping: false,
        started_ms: now_ms(),
        paused_ms: 0,
        paused_at_ms: None,
        area: describe(source),
        mic: options.mic.then(|| device_name(options.mic_device.as_ref(), "Default Microphone")),
        audio: options.audio.then(|| device_name(options.audio_device.as_ref(), "Default Output")),
        container: options.container,
        fps: options.fps,
    };
    if let Err(e) = write_state(&dir, &state) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }

    let began = Instant::now();
    loop {
        if child.try_wait().ok().flatten().is_some() {
            let quiet = stopped_on_purpose(read_state(&dir).as_ref());
            remove_state_if(&dir, pid, start);
            // A second toggle can stop the recorder inside this check. That is not a failure.
            return if quiet { Ok(()) } else { Err(exit_message(&dir)) };
        }
        if began.elapsed() >= SETTLE {
            let area = match source {
                Source::Region(rect) => Some(*rect),
                _ => None,
            };
            spawn_watcher(pid, start, area);
            return Ok(());
        }
        thread::sleep(POLL);
    }
}

/// Starts `skreenshot record-watch` detached, so a recording that ends by itself is reported. For
/// a region it also draws the frame around that region. Without the watcher the recording still
/// works, so a failure is only a warning.
fn spawn_watcher(pid: i32, start: u64, area: Option<Rect>) {
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut cmd = Command::new(exe);
        cmd.args(["record-watch", &pid.to_string(), &start.to_string()]);
        if let Some(rect) = area {
            cmd.arg(region_arg(rect));
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: setsid is a plain libc call that runs in the child before exec.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        cmd.spawn().map(|_| ())
    });
    if let Err(e) = spawned {
        eprintln!("skreenshot: cannot watch the recording, so a recorder crash will not be reported: {e}");
    }
}

/// Runs as `skreenshot record-watch PID START [REGION]`. Draws the frame for a region, if one is
/// given, until the recorder ends. Then waits for that recorder to end and reports the end unless
/// `stop` asked for it.
pub fn watch(pid: i32, start: u64, area: Option<Rect>) -> Result<(), String> {
    let dir = state_dir()?;
    if let Some(area) = area {
        let theme = Theme::load(&Config::load().theme);
        if let Err(e) = overlay::show_frame(area, theme.primary, || alive(pid, start)) {
            eprintln!("skreenshot: cannot draw the recording frame: {e}");
        }
    }
    while alive(pid, start) {
        thread::sleep(WATCH_POLL);
    }
    let state = read_state(&dir);
    let Some(file) = ended_by_itself(state.as_ref(), pid, start) else {
        return Ok(());
    };
    remove_state_if(&dir, pid, start);
    report_ended(&dir, &file);
    Ok(())
}

fn report_ended(dir: &Path, file: &Path) {
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let line = last_log_line(dir);
    let saved = fs::metadata(file).map(|m| m.len() > 0).unwrap_or(false);
    if saved {
        let body = match line {
            Some(line) => format!("{name}\n{line}"),
            None => name,
        };
        capture::notify("Recording stopped", &body, None, Some(file));
    } else {
        let body = match line {
            Some(line) => format!("Nothing was recorded. {line}"),
            None => "Nothing was recorded.".into(),
        };
        capture::notify("Recording stopped", &body, None, None);
    }
}

/// True when a recorder that is gone was stopped on purpose, or its state is missing.
fn stopped_on_purpose(state: Option<&State>) -> bool {
    match state {
        None => true,
        Some(s) => s.stopping,
    }
}

/// The video file of a recording that ended by itself: the state still names this recorder and
/// `stop` did not run.
fn ended_by_itself(state: Option<&State>, pid: i32, start: u64) -> Option<PathBuf> {
    let s = state?;
    (s.pid == pid && s.start == start && !s.stopping).then(|| s.file.clone())
}

/// Marks the stop, sends SIGINT and waits until the recorder has exited and its state is removed.
fn end_recorder(dir: &Path, state: &State) -> Result<(), String> {
    // Mark the stop first, so the watcher does not report it as a crash.
    write_state(dir, &State { stopping: true, ..state.clone() })?;
    // SAFETY: `current` checked the start time just before, so this PID is still our recorder.
    unsafe { libc::kill(state.pid, libc::SIGINT) };

    let deadline = Instant::now() + STOP_TIMEOUT;
    while alive(state.pid, state.start) {
        if Instant::now() >= deadline {
            return Err(format!(
                "{RECORDER} did not stop within 10 seconds, so the recording is still running."
            ));
        }
        thread::sleep(POLL);
    }
    // SAFETY: reaps our own child if it is a zombie; for any other PID this fails harmlessly.
    unsafe { libc::waitpid(state.pid, std::ptr::null_mut(), libc::WNOHANG) };
    remove_state_if(dir, state.pid, state.start);
    Ok(())
}

/// Stops the running recording, waits for the file to be finished, and notifies.
pub fn stop() -> Result<(), String> {
    let dir = state_dir()?;
    let state = current(&dir).ok_or("No recording is running.")?;
    end_recorder(&dir, &state)?;

    let saved = fs::metadata(&state.file).map(|m| m.len() > 0).unwrap_or(false);
    if saved {
        let name = state.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        capture::notify("Recording saved", &name, None, Some(&state.file));
        Ok(())
    } else {
        Err(match last_log_line(&dir) {
            Some(line) => format!("nothing was recorded. The recorder said: {line}"),
            None => "nothing was recorded.".into(),
        })
    }
}

/// Stops the running recording and deletes its video. Nothing is saved, so no "saved" notice.
pub fn discard() -> Result<(), String> {
    let dir = state_dir()?;
    let state = current(&dir).ok_or("No recording is running.")?;
    end_recorder(&dir, &state)?;
    match fs::remove_file(&state.file) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot delete {}: {e}", state.file.display())),
    }
    let name = state.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    capture::notify("Recording discarded", &name, None, None);
    Ok(())
}

/// Pauses the running recording, or resumes it. The recorder toggles pause on SIGUSR2.
pub fn toggle_pause() -> Result<(), String> {
    let dir = state_dir()?;
    let state = current(&dir).ok_or("No recording is running.")?;
    let mut next = state.clone();
    match state.paused_at_ms {
        Some(at) => {
            next.paused_ms += now_ms().saturating_sub(at);
            next.paused_at_ms = None;
        }
        None => next.paused_at_ms = Some(now_ms()),
    }
    write_state(&dir, &next)?;
    // SAFETY: `current` checked the start time just before, so this PID is still our recorder.
    if unsafe { libc::kill(state.pid, libc::SIGUSR2) } != 0 {
        let _ = write_state(&dir, &state);
        return Err(format!("cannot pause the recording: {}", io::Error::last_os_error()));
    }
    Ok(())
}

/// The running recording as the menu shows it, or `None` when nothing is recording.
pub fn status() -> Option<Status> {
    let dir = state_dir().ok()?;
    let s = current(&dir)?;
    let elapsed = elapsed_ms(s.started_ms, s.paused_ms, s.paused_at_ms, now_ms());
    Some(Status {
        elapsed: Duration::from_millis(elapsed),
        paused: s.paused_at_ms.is_some(),
        area: s.area,
        mic: s.mic,
        audio: s.audio,
        container: s.container,
        fps: s.fps,
    })
}

fn extension(container: Container) -> &'static str {
    match container {
        Container::Mp4 => "mp4",
        Container::Mkv => "mkv",
        Container::Webm => "webm",
    }
}

/// Arguments for gpu-screen-recorder. `webm_codec` is the video codec to use for WebM; other
/// containers ignore it.
pub fn gsr_args(
    source: &Source,
    options: RecordOptions,
    cursor: bool,
    file: &Path,
    webm_codec: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = Vec::new();
    match source {
        Source::Region(rect) => {
            args.extend(["-w".into(), "region".into(), "-region".into(), region_arg(*rect)])
        }
        Source::Output(name) => args.extend(["-w".into(), name.clone()]),
        Source::Portal => args.extend(["-w".into(), "portal".into()]),
    }
    args.extend([
        "-f".into(),
        options.fps.to_string(),
        "-c".into(),
        extension(options.container).into(),
        "-cursor".into(),
        if cursor { "yes" } else { "no" }.into(),
        "-fallback-cpu-encoding".into(),
        "yes".into(),
        "-o".into(),
        file.to_string_lossy().into_owned(),
    ]);
    if options.container == Container::Webm {
        let codec = webm_codec
            .ok_or("WebM needs a VP8 or VP9 encoder, which this GPU does not have. Choose MP4 or MKV in the menu or in config.json.")?;
        args.extend(["-k".into(), codec.into()]);
    }
    if let Some(source) = audio::source(&options) {
        args.extend(["-a".to_string(), source]);
        if options.container == Container::Webm {
            args.extend(["-ac".into(), "opus".into()]);
        }
    }
    Ok(args)
}

/// `WxH+X+Y` in logical pixels. gsr converts these to monitor pixels itself, so fractional
/// scaling needs no adjustment here. A negative X or Y is written as `+-X`, which gsr accepts.
fn region_arg(rect: Rect) -> String {
    format!(
        "{}x{}+{}+{}",
        rect.w.round().max(1.0) as i64,
        rect.h.round().max(1.0) as i64,
        rect.x.round() as i64,
        rect.y.round() as i64
    )
}

/// The inverse of `region_arg`: `WxH+X+Y`, where X and Y may be negative (`+-1920`). Zero or
/// negative sizes and anything malformed give `None`.
pub fn parse_region(text: &str) -> Option<Rect> {
    let (size, pos) = text.split_once('+')?;
    let (w, h) = size.split_once('x')?;
    let (x, y) = pos.split_once('+')?;
    let (w, h): (i64, i64) = (w.parse().ok()?, h.parse().ok()?);
    let (x, y): (i64, i64) = (x.parse().ok()?, y.parse().ok()?);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(Rect::new(x as f32, y as f32, w as f32, h as f32))
}

/// The first video codec WebM can hold that the GPU encodes, from `gpu-screen-recorder --info`.
fn webm_codec(info: &str) -> Result<&'static str, String> {
    let codecs = info_section(info, "video_codecs");
    ["vp9", "vp8"].into_iter().find(|c| codecs.contains(c)).ok_or_else(|| {
        "WebM needs a VP8 or VP9 encoder, which this GPU does not have. Choose MP4 or MKV in the menu or in config.json.".into()
    })
}

fn info_section<'a>(info: &'a str, name: &str) -> Vec<&'a str> {
    let header = format!("section={name}");
    info.lines()
        .skip_while(|line| *line != header)
        .skip(1)
        .take_while(|line| !line.starts_with("section="))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

fn video_info() -> Result<String, String> {
    let out = Command::new(RECORDER)
        .arg("--info")
        .output()
        .map_err(|_| format!("{RECORDER} is not installed or not in PATH"))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Reads /proc/PID/stat. The command name may contain spaces and ')', so parsing starts after the
/// last ')'. Returns the state letter and the start time.
fn parse_stat(stat: &str) -> Option<(char, u64)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // `rest` begins at field 3 (state), so field 22 (starttime) is index 19.
    let state = fields.first()?.chars().next()?;
    let start = fields.get(19)?.parse().ok()?;
    Some((state, start))
}

fn proc_stat(pid: i32) -> Option<(char, u64)> {
    parse_stat(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// True while the recorder with this PID and start time is running. A zombie has exited.
fn alive(pid: i32, start: u64) -> bool {
    matches!(proc_stat(pid), Some((c, s)) if s == start && c != 'Z')
}

/// The running recording, if any. Stale state files are kept: the watcher reads them.
fn current(dir: &Path) -> Option<State> {
    let state = read_state(dir)?;
    alive(state.pid, state.start).then_some(state)
}

/// Writes through a temporary file, so a reader never sees half a state file.
fn write_state(dir: &Path, state: &State) -> Result<(), String> {
    let json = serde_json::json!({
        "pid": state.pid,
        "start": state.start,
        "file": state.file.display().to_string(),
        "stopping": state.stopping,
        "started_ms": state.started_ms,
        "paused_ms": state.paused_ms,
        "paused_at_ms": state.paused_at_ms,
        "area": state.area,
        "mic": state.mic,
        "audio": state.audio,
        "container": extension(state.container),
        "fps": state.fps,
    });
    let tmp = dir.join(format!("{STATE_FILE}.tmp"));
    fs::write(&tmp, json.to_string())
        .and_then(|()| fs::rename(&tmp, dir.join(STATE_FILE)))
        .map_err(|e| format!("cannot write the recording state: {e}"))
}

/// Removes the state file only while it still belongs to this recorder, so a newer recording's
/// state is never deleted.
fn remove_state_if(dir: &Path, pid: i32, start: u64) {
    if read_state(dir).is_some_and(|s| s.pid == pid && s.start == start) {
        let _ = fs::remove_file(dir.join(STATE_FILE));
    }
}

fn read_state(dir: &Path) -> Option<State> {
    let text = fs::read_to_string(dir.join(STATE_FILE)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(State {
        pid: i32::try_from(v["pid"].as_i64()?).ok()?,
        start: v["start"].as_u64()?,
        file: PathBuf::from(v["file"].as_str()?),
        stopping: v["stopping"].as_bool().unwrap_or(false),
        started_ms: v["started_ms"].as_u64().unwrap_or(0),
        paused_ms: v["paused_ms"].as_u64().unwrap_or(0),
        paused_at_ms: v["paused_at_ms"].as_u64(),
        area: v["area"].as_str().unwrap_or_default().to_string(),
        mic: v["mic"].as_str().map(String::from),
        audio: v["audio"].as_str().map(String::from),
        container: match v["container"].as_str() {
            Some("mkv") => Container::Mkv,
            Some("webm") => Container::Webm,
            _ => Container::Mp4,
        },
        fps: v["fps"].as_u64().unwrap_or(0) as u32,
    })
}

fn last_log_line(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join(LOG_FILE)).ok()?;
    text.lines().map(str::trim).rfind(|l| !l.is_empty()).map(String::from)
}

fn exit_message(dir: &Path) -> String {
    match last_log_line(dir) {
        Some(line) => format!("{RECORDER} exited: {line}"),
        None => format!("{RECORDER} exited right after starting."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RecordOptions;

    fn opts(container: Container, mic: bool, audio: bool) -> RecordOptions {
        RecordOptions { mic, audio, container, fps: 60, ..RecordOptions::default() }
    }

    fn args(
        source: &Source,
        o: RecordOptions,
        cursor: bool,
        codec: Option<&str>,
    ) -> Result<Vec<String>, String> {
        gsr_args(source, o, cursor, Path::new("/v/a.mp4"), codec)
    }

    fn s(list: &[&str]) -> Vec<String> {
        list.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn region_mp4_no_audio() {
        let src = Source::Region(Rect::new(10.4, 20.6, 300.0, 200.2));
        let got = args(&src, opts(Container::Mp4, false, false), true, None).unwrap();
        assert_eq!(
            got,
            s(&[
                "-w",
                "region",
                "-region",
                "300x200+10+21",
                "-f",
                "60",
                "-c",
                "mp4",
                "-cursor",
                "yes",
                "-fallback-cpu-encoding",
                "yes",
                "-o",
                "/v/a.mp4"
            ])
        );
    }

    #[test]
    fn output_mkv_mic_and_audio_merged() {
        let src = Source::Output("DP-1".into());
        let got = args(&src, opts(Container::Mkv, true, true), false, None).unwrap();
        assert_eq!(
            got,
            s(&[
                "-w",
                "DP-1",
                "-f",
                "60",
                "-c",
                "mkv",
                "-cursor",
                "no",
                "-fallback-cpu-encoding",
                "yes",
                "-o",
                "/v/a.mp4",
                "-a",
                "default_output|default_input"
            ])
        );
    }

    #[test]
    fn portal_with_only_mic() {
        let got = args(&Source::Portal, opts(Container::Mp4, true, false), true, None).unwrap();
        assert_eq!(&got[..2], &s(&["-w", "portal"])[..]);
        assert_eq!(&got[got.len() - 2..], &s(&["-a", "default_input"])[..]);
    }

    #[test]
    fn output_with_only_system_audio() {
        let got =
            args(&Source::Output("eDP-1".into()), opts(Container::Mp4, false, true), true, None).unwrap();
        assert_eq!(&got[got.len() - 2..], &s(&["-a", "default_output"])[..]);
    }

    #[test]
    fn webm_uses_codec_and_opus() {
        let got = args(&Source::Portal, opts(Container::Webm, true, true), true, Some("vp9")).unwrap();
        assert!(got.windows(2).any(|w| w == s(&["-k", "vp9"])));
        assert!(got.windows(2).any(|w| w == s(&["-ac", "opus"])));
        assert!(got.windows(2).any(|w| w == s(&["-c", "webm"])));
    }

    #[test]
    fn webm_without_video_codec_is_an_error() {
        let err = args(&Source::Portal, opts(Container::Webm, false, false), true, None).unwrap_err();
        assert!(err.contains("MP4 or MKV"), "{err}");
    }

    #[test]
    fn webm_codec_prefers_vp9_then_vp8() {
        let info = "section=video_codecs\nh264\nvp8\nvp9\nsection=containers\nwebm\n";
        assert_eq!(webm_codec(info), Ok("vp9"));
        let only_vp8 = "section=video_codecs\nh264\nvp8\nsection=containers\nwebm\n";
        assert_eq!(webm_codec(only_vp8), Ok("vp8"));
    }

    #[test]
    fn webm_codec_reports_missing_encoder() {
        let info = "section=video_codecs\nh264\nhevc\nsection=containers\nwebm\n";
        let err = webm_codec(info).unwrap_err();
        assert!(err.contains("MP4 or MKV"));
        assert!(webm_codec("").is_err());
    }

    #[test]
    fn region_rounds_and_keeps_negative_offsets() {
        assert_eq!(region_arg(Rect::new(-1920.0, -3.0, 0.2, 9.9)), "1x10+-1920+-3");
    }

    #[test]
    fn region_arg_round_trips_through_parse_region() {
        let rect = Rect::new(10.4, 20.6, 300.0, 200.2);
        assert_eq!(region_arg(rect), "300x200+10+21");
        assert_eq!(parse_region("300x200+10+21"), Some(Rect::new(10.0, 21.0, 300.0, 200.0)));
        assert_eq!(parse_region("1x10+-1920+-3"), Some(Rect::new(-1920.0, -3.0, 1.0, 10.0)));
        let back = parse_region(&region_arg(Rect::new(-1920.0, -3.0, 1.0, 10.0)));
        assert_eq!(back, Some(Rect::new(-1920.0, -3.0, 1.0, 10.0)));
    }

    #[test]
    fn parse_region_rejects_bad_input() {
        for bad in [
            "",
            "300x200",
            "300x200+10",
            "300x200+10+21+5",
            "0x200+1+1",
            "300x-2+1+1",
            "axb+1+1",
            "300x200+a+1",
        ] {
            assert_eq!(parse_region(bad), None, "{bad}");
        }
    }

    #[test]
    fn chosen_device_is_passed_to_gsr() {
        let device = crate::config::Device { id: "mic-1".into(), label: "Desk mic".into() };
        let o = RecordOptions {
            mic: true,
            mic_device: Some(device),
            container: Container::Mp4,
            ..RecordOptions::default()
        };
        let got = args(&Source::Portal, o.clone(), true, None).unwrap();
        let source = audio::source(&o).expect("a mic is on");
        assert_eq!(&got[got.len() - 2..], &[String::from("-a"), source][..]);
    }

    #[test]
    fn stat_parsing_handles_spaces_and_parentheses_in_name() {
        let stat = "4242 (my ) app (x)) S 1 1 1 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 987654 0 0";
        assert_eq!(parse_stat(stat), Some(('S', 987654)));
        assert_eq!(parse_stat("12 (sleep) Z 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 55 0 0"), Some(('Z', 55)));
        assert_eq!(parse_stat("no parens here"), None);
        assert_eq!(parse_stat("1 (short) S 1 2"), None);
    }

    #[test]
    fn own_process_has_a_start_time() {
        let (state, start) = proc_stat(std::process::id() as i32).unwrap();
        assert_ne!(state, 'Z');
        assert!(start > 0);
    }

    fn sample(pid: i32, start: u64, file: PathBuf, stopping: bool) -> State {
        State {
            pid,
            start,
            file,
            stopping,
            started_ms: 0,
            paused_ms: 0,
            paused_at_ms: None,
            area: String::new(),
            mic: None,
            audio: None,
            container: Container::Mp4,
            fps: 60,
        }
    }

    #[test]
    fn elapsed_counts_running_paused_and_resumed_time() {
        assert_eq!(elapsed_ms(1000, 0, None, 4000), 3000, "running");
        assert_eq!(elapsed_ms(1000, 500, Some(2000), 9000), 500, "paused: time stops at the pause");
        assert_eq!(elapsed_ms(1000, 1000, None, 5000), 3000, "resumed: the pause is left out");
        assert_eq!(elapsed_ms(5000, 0, None, 1000), 0, "a clock that went back");
    }

    #[test]
    fn menu_fields_round_trip() {
        let dir = temp_dir("menu-fields");
        let state = State {
            started_ms: 10,
            paused_ms: 20,
            paused_at_ms: Some(30),
            area: "682 × 468".into(),
            mic: Some("Desk mic".into()),
            audio: None,
            container: Container::Webm,
            fps: 30,
            ..sample(1, 2, dir.join("g.webm"), false)
        };
        write_state(&dir, &state).unwrap();
        assert_eq!(read_state(&dir), Some(state));
        let _ = fs::remove_dir_all(&dir);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("skreenshot-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stale_state_is_not_running_and_is_kept_for_the_watcher() {
        let dir = temp_dir("stale");
        let me = std::process::id() as i32;
        let (_, real_start) = proc_stat(me).unwrap();
        let file = dir.join("a.mp4");
        // Our PID with a different start time looks like a reused PID, so it must not count.
        write_state(&dir, &sample(me, real_start + 1, file, false)).unwrap();
        assert!(current(&dir).is_none());
        assert!(dir.join(STATE_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn matching_state_is_running() {
        let dir = temp_dir("match");
        let me = std::process::id() as i32;
        let (_, start) = proc_stat(me).unwrap();
        let file = dir.join("b.mp4");
        write_state(&dir, &sample(me, start, file.clone(), false)).unwrap();
        assert_eq!(current(&dir), Some(sample(me, start, file, false)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_flag_round_trips() {
        let dir = temp_dir("flag");
        let file = dir.join("c.mp4");
        write_state(&dir, &sample(5, 6, file, true)).unwrap();
        assert!(read_state(&dir).unwrap().stopping);
        assert!(!dir.join(format!("{STATE_FILE}.tmp")).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_never_deletes_a_newer_recording() {
        let dir = temp_dir("newer");
        let file = dir.join("d.mp4");
        write_state(&dir, &sample(7, 70, file, false)).unwrap();
        remove_state_if(&dir, 7, 71);
        assert!(dir.join(STATE_FILE).exists(), "a different start time keeps the file");
        remove_state_if(&dir, 7, 70);
        assert!(!dir.join(STATE_FILE).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_reports_only_recordings_that_ended_by_themselves() {
        let file = PathBuf::from("/v/e.mp4");
        let state = |pid, start, stopping| sample(pid, start, file.clone(), stopping);
        assert_eq!(ended_by_itself(None, 1, 2), None);
        assert_eq!(ended_by_itself(Some(&state(1, 2, false)), 1, 2), Some(file.clone()));
        assert_eq!(ended_by_itself(Some(&state(1, 2, true)), 1, 2), None, "stop asked for it");
        assert_eq!(ended_by_itself(Some(&state(9, 2, false)), 1, 2), None, "another recorder");
        assert_eq!(ended_by_itself(Some(&state(1, 3, false)), 1, 2), None, "a reused PID");
    }

    #[test]
    fn start_check_is_quiet_when_missing_or_stopping() {
        let file = PathBuf::from("/v/f.mp4");
        let state = |stopping| sample(1, 2, file.clone(), stopping);
        assert!(stopped_on_purpose(None));
        assert!(stopped_on_purpose(Some(&state(true))));
        assert!(!stopped_on_purpose(Some(&state(false))));
    }

    #[test]
    fn missing_or_broken_state_is_not_running() {
        let dir = temp_dir("broken");
        assert!(current(&dir).is_none());
        fs::write(dir.join(STATE_FILE), "{not json").unwrap();
        assert!(current(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_log_line_skips_blank_lines() {
        let dir = temp_dir("log");
        assert_eq!(last_log_line(&dir), None);
        fs::write(dir.join(LOG_FILE), "first\nsecond error\n\n  \n").unwrap();
        assert_eq!(last_log_line(&dir), Some("second error".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }
}
