mod audio;
mod canvas;
mod capture;
mod config;
mod icons;
mod menu;
mod overlay;
mod record;
mod selector;
mod theme;
mod ui;
mod wm;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;

use config::{Config, RecordOptions, State};
use menu::{Menu, MenuAction};
use overlay::Scope;
use selector::{PickedWindow, Purpose, RegionSelector, WindowPicker};
use theme::Theme;
use ui::Rect;
use wm::Wm;

const ALREADY_RUNNING: &str = "A recording is already running. Stop it first.";

const HELP: &str = "\
skreenshot: screenshots and screen recordings for Hyprland, niri and MangoWM

Usage:
  skreenshot                          open the menu, or close it if it is open
  skreenshot region                   select a region
  skreenshot fullscreen               the focused output
  skreenshot window                   pick a window
  skreenshot last-region              the last region selected
  skreenshot all-outputs              every output
  skreenshot output <NAME>            one output, e.g. DP-1
  skreenshot record <region|window|fullscreen> <open|stop|toggle>

Options:
  --copy-only     copy without saving (screenshots only)
  --cursor        include the cursor (screenshots only)
  --verbose       print where the colours came from
  -h, --help      show this help
  -V, --version   show the version

Keybinds (the menu, and a direct region capture):
  niri:      Mod+Shift+S { spawn \"skreenshot\"; }
             Shift+Print { spawn \"skreenshot\" \"region\"; }
  Hyprland:  bind = SUPER SHIFT, S, exec, skreenshot
             bind = SHIFT, Print, exec, skreenshot region
  MangoWM:   bind=SUPER+SHIFT,S,spawn,skreenshot
             bind=SHIFT,Print,spawn,skreenshot region
";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub copy_only: bool,
    pub cursor: bool,
    pub verbose: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShotTarget {
    Region,
    Fullscreen,
    Window,
    LastRegion,
    AllOutputs,
    Output(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordTarget {
    Region,
    Window,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Stop,
    Toggle,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Help,
    Version,
    Menu(Options),
    Shot(ShotTarget, Options),
    Record(RecordTarget, Action, Options),
    /// Hidden: the detached watcher. It draws the frame for a region, and reports a recording that
    /// ends by itself.
    RecordWatch(i32, u64, Option<Rect>),
}

/// Turns the arguments (without the program name) into a command. Every error is a usage error.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut opts = Options::default();
    let mut words: Vec<&str> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--copy-only" => opts.copy_only = true,
            "--cursor" => opts.cursor = true,
            "--verbose" => opts.verbose = true,
            flag if flag.starts_with('-') => return Err(format!("unknown option '{flag}'")),
            word => words.push(word),
        }
    }
    match words.as_slice() {
        [] => Ok(Command::Menu(opts)),
        ["output"] => Err("output needs a monitor name, for example: skreenshot output DP-1".into()),
        ["output", name] => Ok(Command::Shot(ShotTarget::Output(name.to_string()), opts)),
        ["record", target, action] => parse_record(target, action, opts),
        ["record", ..] => {
            Err("record needs a target and an action, for example: skreenshot record region toggle".into())
        }
        ["record-watch", pid, start, rest @ ..] => {
            let area = match rest {
                [] => None,
                [region] => Some(
                    record::parse_region(region)
                        .ok_or("record-watch needs a region such as 300x200+10+21")?,
                ),
                _ => return Err(format!("unexpected arguments: {}", words.join(" "))),
            };
            match (pid.parse::<i32>(), start.parse::<u64>()) {
                (Ok(pid), Ok(start)) => Ok(Command::RecordWatch(pid, start, area)),
                _ => Err("record-watch needs a PID and a start time".into()),
            }
        }
        [word] => match shot_target(word) {
            Some(target) => Ok(Command::Shot(target, opts)),
            None => Err(format!("unknown command '{word}'")),
        },
        _ => Err(format!("unexpected arguments: {}", words.join(" "))),
    }
}

fn shot_target(word: &str) -> Option<ShotTarget> {
    match word {
        "region" => Some(ShotTarget::Region),
        "fullscreen" => Some(ShotTarget::Fullscreen),
        "window" => Some(ShotTarget::Window),
        "last-region" => Some(ShotTarget::LastRegion),
        "all-outputs" => Some(ShotTarget::AllOutputs),
        _ => None,
    }
}

fn parse_record(target: &str, action: &str, opts: Options) -> Result<Command, String> {
    if opts.copy_only {
        return Err("--copy-only applies to screenshots, not recordings".into());
    }
    if opts.cursor {
        return Err("--cursor applies to screenshots only".into());
    }
    let target = match target {
        "region" => RecordTarget::Region,
        "window" => RecordTarget::Window,
        "fullscreen" => RecordTarget::Fullscreen,
        other => return Err(format!("unknown recording target '{other}'; use region, window or fullscreen")),
    };
    let action = match action {
        "open" => Action::Open,
        "stop" => Action::Stop,
        "toggle" => Action::Toggle,
        other => return Err(format!("unknown action '{other}'; use open, stop or toggle")),
    };
    Ok(Command::Record(target, action, opts))
}

/// Something to do once the overlays are gone.
enum Job {
    Shoot {
        source: capture::Source,
        cursor: bool,
        copy_only: bool,
    },
    /// niri picks and captures a window itself; we only name the file.
    NiriWindow {
        id: u64,
        copy_only: bool,
        cursor: bool,
    },
    Record {
        source: record::Source,
        options: RecordOptions,
        cursor: bool,
    },
    StopRecording,
    DiscardRecording,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match parse(&args) {
        Ok(Command::Help) => {
            print!("{HELP}");
            0
        }
        Ok(Command::Version) => {
            println!("skreenshot {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Err(message) => {
            eprintln!("skreenshot: {message}");
            eprintln!("Run 'skreenshot --help' for usage.");
            2
        }
        Ok(Command::RecordWatch(pid, start, area)) => match record::watch(pid, start, area) {
            Ok(()) => 0,
            Err(message) => {
                eprintln!("skreenshot: {message}");
                1
            }
        },
        Ok(command) => match run(command) {
            Ok(()) => 0,
            Err(message) => {
                eprintln!("skreenshot: {message}");
                capture::notify("skreenshot", &message, None, None);
                1
            }
        },
    };
    std::process::exit(code);
}

fn run(command: Command) -> Result<(), String> {
    let recording = record::is_running();
    match &command {
        Command::Record(_, Action::Stop, _) => return record::stop(),
        Command::Record(_, Action::Toggle, _) if recording => return record::stop(),
        Command::Record(_, Action::Open, _) if recording => return Err(ALREADY_RUNNING.into()),
        _ => {}
    }
    let config = Config::load();
    if let Some(message) = config::broken() {
        eprintln!("skreenshot: {message}");
        capture::notify("skreenshot", &message, None, None);
    }
    config.create_files();
    let mut state = State::load();
    let Some(lock) = ui_lock(&command)? else { return Ok(()) };
    let job = plan(command, &config, &mut state);
    drop(lock);
    match job? {
        Some(job) => execute(&config, job),
        None => Ok(()),
    }
}

/// Non-blocking lock held while overlays are on screen. Its file holds the holder's PID, so a
/// plain `skreenshot` can close the menu that is open. The file is emptied before the lock is
/// released.
struct UiLock(File);

impl Drop for UiLock {
    fn drop(&mut self) {
        let _ = self.0.set_len(0);
    }
}

/// `None` means another overlay holds the lock: the menu closes it, and any other command leaves.
fn ui_lock(command: &Command) -> Result<Option<UiLock>, String> {
    let path = record::state_dir()?.join("ui.lock");
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    // SAFETY: flock only uses the descriptor, which `file` keeps open.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    if !locked {
        if matches!(command, Command::Menu(_)) {
            signal_holder(&path);
        }
        return Ok(None);
    }
    overlay::close_on_signal();
    file.set_len(0)
        .and_then(|()| write!(file, "{}", std::process::id()))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(Some(UiLock(file)))
}

/// Asks the overlay that holds the lock to close, with SIGUSR1.
fn signal_holder(path: &std::path::Path) {
    let pid: i32 = match std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse().ok()) {
        Some(pid) if pid > 1 => pid,
        _ => return,
    };
    // SAFETY: a plain kill; a PID that has already exited just fails.
    unsafe { libc::kill(pid, libc::SIGUSR1) };
}

/// Shows whatever overlays the command needs and returns the job, or `None` when cancelled.
fn plan(command: Command, config: &Config, state: &mut State) -> Result<Option<Job>, String> {
    match command {
        Command::Help | Command::Version | Command::RecordWatch(..) => Ok(None),
        Command::Menu(opts) => menu(config, state, opts),
        Command::Shot(target, opts) => {
            if let Some(tool) = shot_tool(&target, Wm::detect()) {
                check_tool(tool)?;
            }
            shot(config, state, target, opts)
        }
        Command::Record(target, _, opts) => {
            check_tool(record::RECORDER)?;
            record_job(config, state, target, opts)
        }
    }
}

/// The external tool a screenshot target needs. niri captures a window itself.
fn shot_tool(target: &ShotTarget, wm: Wm) -> Option<&'static str> {
    match target {
        ShotTarget::Window if wm == Wm::Niri => None,
        _ => Some("grim"),
    }
}

/// The external tool a menu action needs, checked before its overlay opens.
fn menu_tool(action: &MenuAction, wm: Wm) -> Option<&'static str> {
    match action {
        MenuAction::ShotWindow if wm == Wm::Niri => None,
        MenuAction::StopRecording | MenuAction::DiscardRecording => None,
        MenuAction::ShotRegion
        | MenuAction::ShotFullscreen(_)
        | MenuAction::ShotWindow
        | MenuAction::ShotLastRegion
        | MenuAction::ShotAllOutputs
        | MenuAction::ShotOutput(_) => Some("grim"),
        MenuAction::RecordRegion | MenuAction::RecordFullscreen(_) | MenuAction::RecordWindow => {
            Some(record::RECORDER)
        }
    }
}

/// Fails with the usual "not installed" message when `tool` is not an executable on PATH.
/// Only looks; nothing is spawned.
fn check_tool(tool: &str) -> Result<(), String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if find_in(&path, tool) { Ok(()) } else { Err(format!("{tool} was not found. Is it installed?")) }
}

fn find_in(path: &std::ffi::OsStr, tool: &str) -> bool {
    std::env::split_paths(path).any(|dir| {
        std::fs::metadata(dir.join(tool)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

fn load_theme(config: &Config, opts: Options) -> Theme {
    let theme = Theme::load(&config.theme);
    if opts.verbose {
        eprintln!("skreenshot: theme source: {}", theme.source);
    }
    theme
}

fn menu(config: &Config, state: &mut State, opts: Options) -> Result<Option<Job>, String> {
    let theme = load_theme(config, opts);
    let mut start = state.record.clone();
    config.video.apply(&mut start);
    let mut screen = Menu::new(theme.clone(), start.clone(), state.last_region.is_some());
    let picked = overlay::run(&mut screen, Scope::Focused);
    if screen.options != start {
        state.record.remember(&start, &screen.options);
        state.save();
    }
    let record = screen.options.clone();
    let Some(action) = picked? else { return Ok(None) };
    if let Some(tool) = menu_tool(&action, Wm::detect()) {
        check_tool(tool)?;
    }
    match action {
        MenuAction::ShotRegion => region_screenshot(theme, state, opts),
        MenuAction::ShotFullscreen(name) => Ok(Some(output_shot(name, opts))),
        MenuAction::ShotWindow => window_screenshot(theme, opts),
        MenuAction::ShotLastRegion => last_region(state, opts).map(Some),
        MenuAction::ShotAllOutputs => Ok(Some(shot_job(capture::Source::AllOutputs, opts))),
        MenuAction::ShotOutput(name) => Ok(Some(output_shot(name, opts))),
        MenuAction::RecordRegion => region_recording(theme, record, state.last_region),
        MenuAction::RecordFullscreen(name) => Ok(Some(output_recording(name, record))),
        MenuAction::RecordWindow => window_recording(theme, record),
        MenuAction::StopRecording => Ok(Some(Job::StopRecording)),
        MenuAction::DiscardRecording => Ok(Some(Job::DiscardRecording)),
    }
}

fn shot(
    config: &Config,
    state: &mut State,
    target: ShotTarget,
    opts: Options,
) -> Result<Option<Job>, String> {
    match target {
        ShotTarget::Region => region_screenshot(load_theme(config, opts), state, opts),
        ShotTarget::Fullscreen => Ok(Some(output_shot(Wm::detect().focused_output()?, opts))),
        ShotTarget::Window => window_screenshot(load_theme(config, opts), opts),
        ShotTarget::LastRegion => last_region(state, opts).map(Some),
        ShotTarget::AllOutputs => Ok(Some(shot_job(capture::Source::AllOutputs, opts))),
        ShotTarget::Output(name) => Ok(Some(output_shot(name, opts))),
    }
}

fn record_job(
    config: &Config,
    state: &State,
    target: RecordTarget,
    opts: Options,
) -> Result<Option<Job>, String> {
    let theme = || load_theme(config, opts);
    let mut options = state.record.clone();
    config.video.apply(&mut options);
    match target {
        RecordTarget::Region => region_recording(theme(), options, state.last_region),
        RecordTarget::Window => window_recording(theme(), options),
        RecordTarget::Fullscreen => Ok(Some(output_recording(Wm::detect().focused_output()?, options))),
    }
}

fn shot_job(source: capture::Source, opts: Options) -> Job {
    Job::Shoot { source, cursor: opts.cursor, copy_only: opts.copy_only }
}

fn output_shot(name: String, opts: Options) -> Job {
    shot_job(capture::Source::Output(name), opts)
}

fn output_recording(name: String, options: RecordOptions) -> Job {
    Job::Record { source: record::Source::Output(name), options, cursor: true }
}

fn region_screenshot(theme: Theme, state: &mut State, opts: Options) -> Result<Option<Job>, String> {
    let mut selector = RegionSelector::new(theme, Purpose::Screenshot, state.last_region);
    let Some(selection) = overlay::run(&mut selector, Scope::All)? else {
        return Ok(None);
    };
    state.last_region = Some(selection.rect);
    state.save();
    Ok(Some(Job::Shoot {
        source: capture::Source::Region(selection.rect),
        cursor: selection.cursor || opts.cursor,
        copy_only: selection.copy_only || opts.copy_only,
    }))
}

fn last_region(state: &State, opts: Options) -> Result<Job, String> {
    let rect: Rect =
        state.last_region.ok_or("No region has been selected yet. Take a region screenshot first.")?;
    Ok(shot_job(capture::Source::Region(rect), opts))
}

fn window_screenshot(theme: Theme, opts: Options) -> Result<Option<Job>, String> {
    let wm = Wm::detect();
    if wm == Wm::Niri {
        let job = wm::niri_pick_window()?.map(|id| Job::NiriWindow {
            id,
            copy_only: opts.copy_only,
            cursor: opts.cursor,
        });
        return Ok(job);
    }
    let Some(picked) = pick_window(theme, Purpose::Screenshot, wm)? else { return Ok(None) };
    Ok(Some(Job::Shoot {
        source: capture::Source::Region(picked.window.rect),
        cursor: picked.cursor || opts.cursor,
        copy_only: opts.copy_only,
    }))
}

/// Recording never saves the region it returns: Last Region is a screenshot feature.
fn region_recording(
    theme: Theme,
    options: RecordOptions,
    initial: Option<Rect>,
) -> Result<Option<Job>, String> {
    let mut selector = RegionSelector::new(theme, Purpose::Recording, initial);
    let Some(selection) = overlay::run(&mut selector, Scope::All)? else {
        return Ok(None);
    };
    Ok(Some(Job::Record {
        source: record::Source::Region(selection.rect),
        options,
        cursor: selection.cursor,
    }))
}

fn window_recording(theme: Theme, options: RecordOptions) -> Result<Option<Job>, String> {
    let wm = Wm::detect();
    if wm == Wm::Niri {
        return Ok(Some(Job::Record { source: record::Source::Portal, options, cursor: true }));
    }
    let Some(picked) = pick_window(theme, Purpose::Recording, wm)? else { return Ok(None) };
    Ok(Some(Job::Record {
        source: record::Source::Region(picked.window.rect),
        options,
        cursor: picked.cursor,
    }))
}

fn pick_window(theme: Theme, purpose: Purpose, wm: Wm) -> Result<Option<PickedWindow>, String> {
    let windows = wm.windows()?;
    if windows.is_empty() {
        return Err("No windows are open.".into());
    }
    overlay::run(&mut WindowPicker::new(theme, purpose, windows), Scope::All)
}

fn execute(config: &Config, job: Job) -> Result<(), String> {
    match job {
        Job::Shoot { source, cursor, copy_only } => capture::shoot(config, &source, cursor, copy_only),
        Job::NiriWindow { id, copy_only, cursor } => {
            if copy_only {
                return wm::niri_shoot_window(id, None, cursor);
            }
            let path: PathBuf = capture::new_path(&config.screenshot_dir, &config.screenshot_name, "png")?;
            wm::niri_shoot_window(id, Some(&path), cursor)
        }
        Job::Record { source, options, cursor } => record::start(config, &source, options, cursor),
        Job::StopRecording => record::stop(),
        Job::DiscardRecording => record::discard(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn ok(list: &[&str]) -> Command {
        parse(&args(list)).unwrap()
    }

    fn err(list: &[&str]) -> String {
        parse(&args(list)).unwrap_err()
    }

    const NONE: Options = Options { copy_only: false, cursor: false, verbose: false };

    #[test]
    fn no_arguments_opens_the_menu() {
        assert_eq!(ok(&[]), Command::Menu(NONE));
    }

    #[test]
    fn every_screenshot_command() {
        assert_eq!(ok(&["region"]), Command::Shot(ShotTarget::Region, NONE));
        assert_eq!(ok(&["fullscreen"]), Command::Shot(ShotTarget::Fullscreen, NONE));
        assert_eq!(ok(&["window"]), Command::Shot(ShotTarget::Window, NONE));
        assert_eq!(ok(&["last-region"]), Command::Shot(ShotTarget::LastRegion, NONE));
        assert_eq!(ok(&["all-outputs"]), Command::Shot(ShotTarget::AllOutputs, NONE));
        assert_eq!(ok(&["output", "DP-1"]), Command::Shot(ShotTarget::Output("DP-1".into()), NONE));
    }

    #[test]
    fn options_apply_in_any_position() {
        let all = Options { copy_only: true, cursor: true, verbose: true };
        assert_eq!(
            ok(&["--copy-only", "region", "--cursor", "--verbose"]),
            Command::Shot(ShotTarget::Region, all)
        );
        assert_eq!(ok(&["--verbose"]), Command::Menu(Options { verbose: true, ..NONE }));
    }

    #[test]
    fn every_record_combination() {
        for (name, target) in [
            ("region", RecordTarget::Region),
            ("window", RecordTarget::Window),
            ("fullscreen", RecordTarget::Fullscreen),
        ] {
            for (word, action) in [("open", Action::Open), ("stop", Action::Stop), ("toggle", Action::Toggle)]
            {
                assert_eq!(ok(&["record", name, word]), Command::Record(target, action, NONE));
            }
        }
    }

    #[test]
    fn help_and_version_win() {
        assert_eq!(ok(&["-h"]), Command::Help);
        assert_eq!(ok(&["region", "--help"]), Command::Help);
        assert_eq!(ok(&["--version"]), Command::Version);
        assert_eq!(ok(&["-V"]), Command::Version);
    }

    #[test]
    fn errors() {
        assert!(err(&["sideways"]).contains("unknown command 'sideways'"));
        assert!(err(&["--frobnicate"]).contains("unknown option"));
        assert!(err(&["output"]).contains("monitor name"));
        assert!(err(&["record"]).contains("target and an action"));
        assert!(err(&["record", "region"]).contains("target and an action"));
        assert!(err(&["record", "last-region", "open"]).contains("unknown recording target"));
        assert!(err(&["record", "region", "pause"]).contains("unknown action"));
        assert!(err(&["region", "extra"]).contains("unexpected arguments"));
        assert!(err(&["record", "region", "open", "--copy-only"]).contains("--copy-only"));
        assert!(err(&["record", "window", "stop", "--cursor"]).contains("--cursor"));
    }

    #[test]
    fn shot_target_names() {
        assert_eq!(shot_target("region"), Some(ShotTarget::Region));
        assert_eq!(shot_target("record"), None);
    }

    #[test]
    fn record_watch_is_parsed_but_needs_numbers() {
        assert_eq!(ok(&["record-watch", "4242", "987"]), Command::RecordWatch(4242, 987, None));
        assert!(err(&["record-watch", "4242"]).contains("unexpected arguments"));
        assert!(err(&["record-watch", "x", "1"]).contains("PID and a start time"));
    }

    #[test]
    fn record_watch_takes_an_optional_region() {
        let region = Rect::new(10.0, 21.0, 300.0, 200.0);
        assert_eq!(
            ok(&["record-watch", "4242", "987", "300x200+10+21"]),
            Command::RecordWatch(4242, 987, Some(region))
        );
        assert_eq!(
            ok(&["record-watch", "1", "2", "1x10+-1920+-3"]),
            Command::RecordWatch(1, 2, Some(Rect::new(-1920.0, -3.0, 1.0, 10.0)))
        );
        assert!(err(&["record-watch", "1", "2", "0x10+1+1"]).contains("region"));
        assert!(err(&["record-watch", "1", "2", "bogus"]).contains("region"));
        assert!(err(&["record-watch", "1", "2", "10x10+1+1", "extra"]).contains("unexpected arguments"));
    }

    #[test]
    fn niri_window_and_menu_window_need_no_grim() {
        assert_eq!(shot_tool(&ShotTarget::Window, Wm::Niri), None);
        assert_eq!(shot_tool(&ShotTarget::Window, Wm::Hyprland), Some("grim"));
        assert_eq!(shot_tool(&ShotTarget::Region, Wm::Niri), Some("grim"));
        assert_eq!(menu_tool(&MenuAction::ShotWindow, Wm::Niri), None);
        assert_eq!(menu_tool(&MenuAction::ShotWindow, Wm::Mango), Some("grim"));
        assert_eq!(menu_tool(&MenuAction::RecordWindow, Wm::Niri), Some(record::RECORDER));
    }

    #[test]
    fn tools_are_looked_up_on_path_without_spawning() {
        let dir = std::env::temp_dir().join(format!("skreenshot-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("tool-ok");
        std::fs::write(&tool, "").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let data = dir.join("tool-data");
        std::fs::write(&data, "").unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o644)).unwrap();

        let path = std::env::join_paths([PathBuf::from("/no/such/dir"), dir.clone()]).unwrap();
        assert!(find_in(&path, "tool-ok"));
        assert!(!find_in(&path, "tool-data"), "not executable");
        assert!(!find_in(&path, "missing"));
        assert!(!find_in(std::ffi::OsStr::new(""), "tool-ok"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
