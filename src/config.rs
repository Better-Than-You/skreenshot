//! config.json (written by the user) and state.json (written by us).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::ui::Rect;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub theme: String,
    pub screenshot_dir: PathBuf,
    pub recording_dir: PathBuf,
    /// strftime patterns for file names, without the extension.
    pub screenshot_name: String,
    pub recording_name: String,
    pub video: VideoDefaults,
}

pub const SCREENSHOT_NAME: &str = "screenshot_%Y-%m-%d_%H-%M-%S";
pub const RECORDING_NAME: &str = "recording_%Y-%m-%d_%H-%M-%S";

/// The `video` object of config.json. A key that is set wins over the last choice made in the menu.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoDefaults {
    pub container: Option<Container>,
    pub fps: Option<u32>,
    pub mic: Option<bool>,
    pub audio: Option<bool>,
    pub mic_device: Option<Device>,
    pub audio_device: Option<Device>,
}

impl VideoDefaults {
    pub fn apply(&self, options: &mut RecordOptions) {
        options.container = self.container.unwrap_or(options.container);
        options.fps = self.fps.unwrap_or(options.fps);
        options.mic = self.mic.unwrap_or(options.mic);
        options.audio = self.audio.unwrap_or(options.audio);
        if let Some(d) = &self.mic_device {
            options.mic_device = Some(d.clone());
        }
        if let Some(d) = &self.audio_device {
            options.audio_device = Some(d.clone());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mkv,
    Webm,
}

/// A PipeWire source or sink, as gpu-screen-recorder names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordOptions {
    pub mic: bool,
    pub audio: bool,
    /// None is the system default.
    pub mic_device: Option<Device>,
    /// None is the system default.
    pub audio_device: Option<Device>,
    pub container: Container,
    /// 30, 60 or 120.
    pub fps: u32,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            mic: false,
            audio: false,
            mic_device: None,
            audio_device: None,
            container: Container::Mp4,
            fps: 60,
        }
    }
}

impl RecordOptions {
    /// Takes over only what changed between `before` and `after`, so a value that came from
    /// config.json is not remembered as the user's own choice.
    pub fn remember(&mut self, before: &Self, after: &Self) {
        macro_rules! take {
            ($($field:ident),*) => {$(
                if before.$field != after.$field {
                    self.$field = after.$field.clone();
                }
            )*};
        }
        take!(mic, audio, mic_device, audio_device, container, fps);
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub record: RecordOptions,
    pub last_region: Option<Rect>,
}

/// `$HOME`, or `.` when it is unset.
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// An XDG base directory: the variable when it is an absolute path, else `~/<fallback>`.
pub fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(p) if p.is_absolute() => p,
        _ => home().join(fallback),
    }
}

/// `$XDG_CONFIG_HOME/skreenshot`.
pub fn app_config_dir() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config").join("skreenshot")
}

/// `$XDG_STATE_HOME/skreenshot`.
fn app_state_dir() -> PathBuf {
    xdg_dir("XDG_STATE_HOME", ".local/state").join("skreenshot")
}

/// A leading `~` or `$HOME` becomes the home directory. A relative path is taken from there too,
/// never from whatever folder the compositor started us in.
fn expand(path: &str, home: &Path) -> PathBuf {
    for prefix in ["~", "$HOME"] {
        match path.strip_prefix(prefix) {
            Some("") => return home.to_path_buf(),
            Some(rest) if rest.starts_with('/') => return home.join(rest.trim_start_matches('/')),
            _ => {}
        }
    }
    home.join(path)
}

/// Reads `KEY="value"` from user-dirs.dirs text, with `$HOME` replaced.
fn parse_user_dirs(text: &str, home: &Path, key: &str) -> Option<PathBuf> {
    let value = text.lines().find_map(|line| {
        let (name, value) = line.trim().split_once('=')?;
        (name.trim() == key).then_some(value)
    })?;
    let value = value.trim().trim_matches('"');
    let home_str = home.to_string_lossy();
    let value = value.replace("${HOME}", &home_str).replace("$HOME", &home_str);
    (!value.is_empty()).then(|| expand(&value, home))
}

/// Pictures or Videos: the env variable, else user-dirs.dirs, else `~/<fallback>`.
fn user_dir(var: &str, key: &str, home: &Path, fallback: &str) -> PathBuf {
    if let Some(p) = std::env::var(var).ok().filter(|v| !v.is_empty()) {
        return expand(&p, home);
    }
    let dirs_file = xdg_dir("XDG_CONFIG_HOME", ".config").join("user-dirs.dirs");
    std::fs::read_to_string(dirs_file)
        .ok()
        .and_then(|text| parse_user_dirs(&text, home, key))
        .unwrap_or_else(|| home.join(fallback))
}

/// Reads a JSON file. Missing gives `Null` silently; broken gives `Null` with a warning.
fn read_json_file(path: &Path) -> Value {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("skreenshot: {} is not valid JSON, using defaults: {e}", path.display());
            Value::Null
        }),
        Err(_) => Value::Null,
    }
}

fn from_json(json: &Value, home: &Path, pictures: &Path, videos: &Path) -> Config {
    let text = |key: &str| json[key].as_str().map(str::trim).filter(|s| !s.is_empty());
    Config {
        theme: text("theme").unwrap_or("auto").to_string(),
        screenshot_dir: text("screenshot_dir")
            .map(|p| expand(p, home))
            .unwrap_or_else(|| pictures.join("Screenshots")),
        recording_dir: text("recording_dir")
            .map(|p| expand(p, home))
            .unwrap_or_else(|| videos.join("Recordings")),
        screenshot_name: text("screenshot_name").unwrap_or(SCREENSHOT_NAME).to_string(),
        recording_name: text("recording_name").unwrap_or(RECORDING_NAME).to_string(),
        video: video_from_json(&json["video"]),
    }
}

fn video_from_json(json: &Value) -> VideoDefaults {
    let container = match json["format"].as_str() {
        Some("mp4") => Some(Container::Mp4),
        Some("mkv") => Some(Container::Mkv),
        Some("webm") => Some(Container::Webm),
        _ => None,
    };
    let fps = match json["fps"].as_u64() {
        Some(f @ (30 | 60 | 120)) => Some(f as u32),
        _ => None,
    };
    let video = VideoDefaults {
        container,
        fps,
        mic: json["mic"].as_bool(),
        audio: json["audio"].as_bool(),
        mic_device: device_id(&json["mic_device"]),
        audio_device: device_id(&json["audio_device"]),
    };
    for (key, understood) in [
        ("format", video.container.is_some()),
        ("fps", video.fps.is_some()),
        ("mic", video.mic.is_some()),
        ("audio", video.audio.is_some()),
        ("mic_device", video.mic_device.is_some()),
        ("audio_device", video.audio_device.is_some()),
    ] {
        if !json[key].is_null() && !understood {
            eprintln!("skreenshot: config.json: ignoring video.{key} = {}", json[key]);
        }
    }
    video
}

/// A device written by hand in config.json: its id, as gpu-screen-recorder lists it.
fn device_id(json: &Value) -> Option<Device> {
    let id = json.as_str().map(str::trim).filter(|s| !s.is_empty())?;
    Some(Device { id: id.to_string(), label: id.to_string() })
}

/// `path` with the home folder written as `~`.
fn shorten(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Creates `dir`, `dir/themes` and a config.json listing every key. Never overwrites a file.
fn write_default(dir: &Path, config: &Config, home: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.join("themes"))?;
    let json = json!({
        "theme": config.theme,
        "screenshot_dir": shorten(&config.screenshot_dir, home),
        "recording_dir": shorten(&config.recording_dir, home),
        "screenshot_name": config.screenshot_name,
        "recording_name": config.recording_name,
        "video": {
            "format": null, "fps": null, "mic": null, "audio": null,
            "mic_device": null, "audio_device": null,
        },
    });
    match std::fs::File::create_new(dir.join("config.json")) {
        Ok(mut file) => writeln!(file, "{json:#}"),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// What to tell the user when config.json exists but is not valid JSON.
pub fn broken() -> Option<String> {
    let text = std::fs::read_to_string(app_config_dir().join("config.json")).ok()?;
    let error = serde_json::from_str::<Value>(&text).err()?;
    Some(format!("config.json has a mistake, so the default settings are used: {error}"))
}

impl Config {
    /// Never fails: a missing or broken file gives defaults, with a warning on stderr if broken.
    pub fn load() -> Config {
        let home = home();
        let pictures = user_dir("XDG_PICTURES_DIR", "XDG_PICTURES_DIR", &home, "Pictures");
        let videos = user_dir("XDG_VIDEOS_DIR", "XDG_VIDEOS_DIR", &home, "Videos");
        let json = read_json_file(&app_config_dir().join("config.json"));
        from_json(&json, &home, &pictures, &videos)
    }

    /// Writes the config folder on first run, so there is something to edit.
    pub fn create_files(&self) {
        let dir = app_config_dir();
        if !dir.join("config.json").exists()
            && let Err(e) = write_default(&dir, self, &home())
        {
            eprintln!("skreenshot: cannot create {}: {e}", dir.display());
        }
    }
}

fn container_name(c: Container) -> &'static str {
    match c {
        Container::Mp4 => "mp4",
        Container::Mkv => "mkv",
        Container::Webm => "webm",
    }
}

/// A saved device. Missing, malformed or empty-id values read as None; an empty label is the id.
fn device_from_json(json: &Value) -> Option<Device> {
    let id = json["id"].as_str().filter(|s| !s.trim().is_empty())?;
    let label = json["label"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
    Some(Device { id: id.to_string(), label: label.to_string() })
}

fn device_to_json(device: &Option<Device>) -> Value {
    match device {
        Some(d) => json!({"id": d.id, "label": d.label}),
        None => Value::Null,
    }
}

fn state_from_json(json: &Value) -> State {
    let defaults = RecordOptions::default();
    let container = match json["container"].as_str() {
        Some("mkv") => Container::Mkv,
        Some("webm") => Container::Webm,
        Some("mp4") => Container::Mp4,
        _ => defaults.container,
    };
    let fps = match json["fps"].as_u64() {
        Some(f @ (30 | 60 | 120)) => f as u32,
        _ => defaults.fps,
    };
    let last_region = json["last_region"].as_array().and_then(|a| {
        let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
        match n[..] {
            [x, y, w, h] if w > 0.0 && h > 0.0 => Some(Rect::new(x as f32, y as f32, w as f32, h as f32)),
            _ => None,
        }
    });
    State {
        record: RecordOptions {
            mic: json["mic"].as_bool().unwrap_or(defaults.mic),
            audio: json["audio"].as_bool().unwrap_or(defaults.audio),
            mic_device: device_from_json(&json["mic_device"]),
            audio_device: device_from_json(&json["audio_device"]),
            container,
            fps,
        },
        last_region,
    }
}

fn state_to_json(state: &State) -> Value {
    let r = &state.record;
    let region = state.last_region.map(|r| json!([r.x, r.y, r.w, r.h]));
    json!({
        "mic": r.mic,
        "audio": r.audio,
        "mic_device": device_to_json(&r.mic_device),
        "audio_device": device_to_json(&r.audio_device),
        "container": container_name(r.container),
        "fps": r.fps,
        "last_region": region,
    })
}

fn load_from(path: &Path) -> State {
    state_from_json(&read_json_file(path))
}

/// Writes to a temp file beside `path` and renames it over, so a crash never leaves half a file.
fn save_to(state: &State, path: &Path) -> Result<(), String> {
    let dir = path.parent().ok_or("state path has no directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = state_to_json(state).to_string();
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot save {}: {e}", path.display())
    })
}

impl State {
    pub fn load() -> State {
        load_from(&app_state_dir().join("state.json"))
    }

    pub fn save(&self) {
        if let Err(e) = save_to(self, &app_state_dir().join("state.json")) {
            eprintln!("skreenshot: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("skreenshot-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn config_defaults_and_expansion() {
        let home = Path::new("/home/u");
        let (pics, vids) = (Path::new("/home/u/Pics"), Path::new("/home/u/Vids"));
        let c = from_json(&json!({}), home, pics, vids);
        assert_eq!(c.theme, "auto");
        assert_eq!(c.screenshot_dir, PathBuf::from("/home/u/Pics/Screenshots"));
        assert_eq!(c.recording_dir, PathBuf::from("/home/u/Vids/Recordings"));

        let json = json!({"theme": " nord ", "screenshot_dir": "~/Shots", "recording_dir": 5});
        let c = from_json(&json, home, pics, vids);
        assert_eq!(c.theme, "nord");
        assert_eq!(c.screenshot_dir, PathBuf::from("/home/u/Shots"));
        assert_eq!(c.recording_dir, PathBuf::from("/home/u/Vids/Recordings"));
        assert_eq!(from_json(&json!({"theme": "  "}), home, pics, vids).theme, "auto");
    }

    #[test]
    fn names_and_video_defaults() {
        let home = Path::new("/home/u");
        let c = from_json(&json!({}), home, home, home);
        assert_eq!(c.screenshot_name, SCREENSHOT_NAME);
        assert_eq!(c.video, VideoDefaults::default());

        let json = json!({"recording_name": "clip_%s", "video": {"format": "mkv", "fps": 45, "audio": true}});
        let c = from_json(&json, home, home, home);
        assert_eq!(c.recording_name, "clip_%s");
        let mut options = RecordOptions { mic: true, fps: 30, ..RecordOptions::default() };
        c.video.apply(&mut options);
        let expected = RecordOptions {
            mic: true,
            audio: true,
            fps: 30,
            container: Container::Mkv,
            ..Default::default()
        };
        assert_eq!(options, expected);
    }

    #[test]
    fn default_config_is_written_once_and_reads_back() {
        let dir = temp_dir("config");
        let home = Path::new("/home/u");
        let config = from_json(&json!({}), home, Path::new("/home/u/Pics"), Path::new("/mnt/v"));
        write_default(&dir, &config, home).unwrap();
        assert!(dir.join("themes").is_dir());
        let json = read_json_file(&dir.join("config.json"));
        assert_eq!(json["screenshot_dir"], "~/Pics/Screenshots");
        assert_eq!(from_json(&json, home, home, home), config);

        std::fs::write(dir.join("config.json"), "mine").unwrap();
        write_default(&dir, &config, home).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("config.json")).unwrap(), "mine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_menu_changes_are_remembered() {
        let mut saved = RecordOptions::default();
        let start = RecordOptions { mic: true, container: Container::Mkv, ..RecordOptions::default() };
        let after = RecordOptions { fps: 30, ..start.clone() };
        saved.remember(&start, &after);
        assert_eq!(saved, RecordOptions { fps: 30, ..RecordOptions::default() });
    }

    #[test]
    fn paths_never_depend_on_the_working_folder() {
        let home = Path::new("/home/u");
        for (given, wanted) in [
            ("~", "/home/u"),
            ("$HOME/Shots", "/home/u/Shots"),
            ("Shots", "/home/u/Shots"),
            ("/mnt/x", "/mnt/x"),
        ] {
            assert_eq!(expand(given, home), PathBuf::from(wanted), "{given}");
        }
    }

    #[test]
    fn user_dirs_parsing() {
        let home = Path::new("/home/u");
        let text = "# comment\nXDG_PICTURES_DIR=\"$HOME/Pictures\"\nXDG_VIDEOS_DIR=\"${HOME}/Clips\"\nXDG_DESKTOP_DIR=\"$HOME\"\n";
        assert_eq!(parse_user_dirs(text, home, "XDG_PICTURES_DIR"), Some(PathBuf::from("/home/u/Pictures")));
        assert_eq!(parse_user_dirs(text, home, "XDG_VIDEOS_DIR"), Some(PathBuf::from("/home/u/Clips")));
        assert_eq!(parse_user_dirs(text, home, "XDG_DOCUMENTS_DIR"), None);
        assert_eq!(parse_user_dirs("XDG_PICTURES_DIR=\"\"", home, "XDG_PICTURES_DIR"), None);
    }

    #[test]
    fn state_round_trip() {
        let state = State {
            record: RecordOptions {
                mic: true,
                audio: false,
                mic_device: None,
                audio_device: None,
                container: Container::Webm,
                fps: 120,
            },
            last_region: Some(Rect::new(10.0, 20.5, 300.0, 200.0)),
        };
        assert_eq!(state_from_json(&state_to_json(&state)), state);
        let none = State::default();
        assert_eq!(state_from_json(&state_to_json(&none)), none);
    }

    #[test]
    fn state_round_trip_with_devices() {
        let mic = Device { id: "alsa_input.usb-x.mono".into(), label: "Usb Audio Device".into() };
        let audio = Device { id: "alsa_output.pci.monitor".into(), label: "Monitor of Built-in".into() };
        let state = State {
            record: RecordOptions {
                mic: true,
                audio: true,
                mic_device: Some(mic.clone()),
                audio_device: Some(audio.clone()),
                container: Container::Mp4,
                fps: 60,
            },
            last_region: None,
        };
        let json = state_to_json(&state);
        assert_eq!(json["mic_device"], json!({"id": mic.id, "label": mic.label}));
        assert_eq!(state_from_json(&json), state);
        let only_audio = State {
            record: RecordOptions { audio_device: Some(audio), ..State::default().record },
            last_region: None,
        };
        assert_eq!(state_from_json(&state_to_json(&only_audio)), only_audio);
    }

    #[test]
    fn saved_devices_with_bad_fields_read_as_none_or_fall_back() {
        let json = json!({"mic_device": "usb", "audio_device": {"id": "  ", "label": "x"}});
        let s = state_from_json(&json);
        assert_eq!(s.record.mic_device, None);
        assert_eq!(s.record.audio_device, None);
        let json = json!({"mic_device": {"id": "abc"}, "audio_device": {"id": "def", "label": "  "}});
        let s = state_from_json(&json);
        assert_eq!(s.record.mic_device, Some(Device { id: "abc".into(), label: "abc".into() }));
        assert_eq!(s.record.audio_device, Some(Device { id: "def".into(), label: "def".into() }));
        assert_eq!(state_from_json(&json!({})).record.mic_device, None);
    }

    #[test]
    fn bad_state_fields_default_one_by_one() {
        let json =
            json!({"mic": "yes", "audio": true, "container": "avi", "fps": 45, "last_region": [1, 2, 3]});
        let s = state_from_json(&json);
        assert_eq!(s.record, RecordOptions { audio: true, ..RecordOptions::default() });
        assert_eq!(s.last_region, None);
        let s = state_from_json(&json!({"last_region": [1, 2, 0, 5]}));
        assert_eq!(s.last_region, None);
    }

    #[test]
    fn state_saves_and_loads_from_a_temp_dir() {
        let dir = temp_dir("state");
        let path = dir.join("nested").join("state.json");
        let state = State {
            record: RecordOptions {
                mic: false,
                audio: true,
                mic_device: None,
                audio_device: Some(Device { id: "alsa_output.x.monitor".into(), label: "Speakers".into() }),
                container: Container::Mkv,
                fps: 30,
            },
            last_region: Some(Rect::new(0.0, 0.0, 64.0, 48.0)),
        };
        save_to(&state, &path).unwrap();
        assert_eq!(load_from(&path), state);
        assert!(
            !dir.join("nested").read_dir().unwrap().any(|e| e
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "tmp"))
        );
        assert_eq!(load_from(&dir.join("missing.json")), State::default());
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(load_from(&path), State::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
