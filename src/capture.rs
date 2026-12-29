//! Screenshots through grim, then clipboard and notification.

use std::ffi::{CString, OsString};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::config::Config;
use crate::ui::Rect;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Region(Rect),
    Output(String),
    AllOutputs,
}

/// `<dir>/<name>.<ext>`, creating `dir`. `name` is a strftime pattern filled with the local time.
/// Adds `_2`, `_3`… rather than reusing a name.
pub fn new_path(dir: &Path, name: &str, ext: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    Ok(unique_in(dir, &local_name(name)?, ext))
}

fn unique_in(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{base}.{ext}"));
    if !first.exists() {
        return first;
    }
    let mut n = 2;
    loop {
        let candidate = dir.join(format!("{base}_{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

fn local_name(pattern: &str) -> Result<String, String> {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() {
        return Err("Could not read the local time.".to_string());
    }
    format_name(pattern, &tm)
}

/// strftime, with `/` replaced so a pattern such as `%D` cannot leave the folder.
fn format_name(pattern: &str, tm: &libc::tm) -> Result<String, String> {
    let bad = || format!("The file name pattern '{pattern}' in config.json cannot be used.");
    let format = CString::new(pattern).map_err(|_| bad())?;
    let mut buf = [0u8; 200];
    // SAFETY: the buffer length is passed, and both pointers are valid for the call.
    let len = unsafe { libc::strftime(buf.as_mut_ptr().cast(), buf.len(), format.as_ptr(), tm) };
    if len == 0 {
        return Err(bad());
    }
    Ok(String::from_utf8_lossy(&buf[..len]).replace('/', "_"))
}

/// grim arguments. Fast PNG (`-l 1`), region geometry in whole pixels, cursor if asked, then the path.
fn grim_args(source: &Source, cursor: bool, path: &Path) -> Vec<String> {
    let mut args = vec!["-l".to_string(), "1".to_string()];
    match source {
        Source::Region(r) => {
            let geometry = format!(
                "{},{} {}x{}",
                r.x.round() as i32,
                r.y.round() as i32,
                r.w.round() as i32,
                r.h.round() as i32
            );
            args.extend(["-g".to_string(), geometry]);
        }
        Source::Output(name) => args.extend(["-o".to_string(), name.clone()]),
        Source::AllOutputs => {}
    }
    if cursor {
        args.push("-c".to_string());
    }
    args.push(path.to_string_lossy().into_owned());
    args
}

/// Captures, copies to the clipboard, saves unless `copy_only`, and notifies.
pub fn shoot(config: &Config, source: &Source, cursor: bool, copy_only: bool) -> Result<(), String> {
    let dir = if copy_only { runtime_dir()? } else { config.screenshot_dir.clone() };
    let path = new_path(&dir, &config.screenshot_name, "png")?;
    if let Err(e) = run_grim(source, cursor, &path) {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    let copied = copy_to_clipboard(&path);

    if copy_only {
        let _ = fs::remove_file(&path);
        copied?;
        notify("Screenshot captured", "Copied to clipboard", None, None);
        return Ok(());
    }

    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let status = match &copied {
        Ok(()) => "Copied to clipboard".to_string(),
        Err(reason) => format!("Not copied: {reason}"),
    };
    notify("Screenshot captured", &format!("{name}\n{status}"), Some(&path), Some(&path));
    Ok(())
}

/// The private runtime folder for copy-only captures. Never falls back to a shared temp folder.
fn runtime_dir() -> Result<PathBuf, String> {
    runtime_dir_from(std::env::var_os("XDG_RUNTIME_DIR"))
}

fn runtime_dir_from(value: Option<OsString>) -> Result<PathBuf, String> {
    match value.filter(|v| !v.is_empty()) {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => Err("XDG_RUNTIME_DIR is not set, so skreenshot cannot copy without saving".to_string()),
    }
}

fn run_grim(source: &Source, cursor: bool, path: &Path) -> Result<(), String> {
    let out = Command::new("grim").args(grim_args(source, cursor, path)).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "grim was not found. Is it installed?".to_string()
        } else {
            format!("Could not run grim: {e}")
        }
    })?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(format!("grim failed to capture the screen: {err}"))
}

/// Pipes the PNG into wl-copy. wl-copy forks into the background, so waiting for the parent
/// returns once the clipboard is set.
fn copy_to_clipboard(path: &Path) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let status = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "wl-copy was not found. Is it installed?".to_string()
            } else {
                format!("Could not run wl-copy: {e}")
            }
        })?;
    if status.success() {
        Ok(())
    } else {
        Err("wl-copy could not copy the screenshot to the clipboard.".to_string())
    }
}

/// Shows a notification. With `open`, offers an Open action and blocks until it is dismissed.
pub fn notify(title: &str, body: &str, image: Option<&Path>, open: Option<&Path>) {
    let output = Command::new("notify-send").args(notify_args(title, body, image, open.is_some())).output();
    match output {
        Ok(out) => {
            if let (Some(path), true) = (open, is_open_choice(&out.stdout)) {
                let _ = Command::new("xdg-open")
                    .arg(path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
        Err(_) => eprintln!("{title}\n{body}"),
    }
}

fn notify_args(title: &str, body: &str, image: Option<&Path>, open: bool) -> Vec<String> {
    let mut args = vec!["-a".to_string(), "skreenshot".to_string()];
    if let Some(image) = image {
        args.extend(["-i".to_string(), image.to_string_lossy().into_owned()]);
    }
    if open {
        args.extend(["-A".to_string(), "open=Open".to_string()]);
    }
    args.push(title.to_string());
    args.push(body.to_string());
    args
}

fn is_open_choice(stdout: &[u8]) -> bool {
    String::from_utf8_lossy(stdout).trim() == "open"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("skreenshot-capture-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn name_patterns_fill_the_time_and_stay_in_the_folder() {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        (tm.tm_year, tm.tm_mon, tm.tm_mday) = (126, 0, 5);
        assert_eq!(format_name("shot_%Y-%m-%d", &tm).unwrap(), "shot_2026-01-05");
        assert_eq!(format_name("../%Y/x", &tm).unwrap(), ".._2026_x");
        assert!(format_name("a\0b", &tm).is_err());
        assert!(format_name(&"x".repeat(300), &tm).is_err());
    }

    #[test]
    fn grim_region_rounds_to_whole_pixels() {
        let source = Source::Region(Rect::new(10.4, 19.6, 299.2, 200.4));
        let args = grim_args(&source, false, Path::new("/x/a.png"));
        assert_eq!(args, ["-l", "1", "-g", "10,20 299x200", "/x/a.png"]);
    }

    #[test]
    fn grim_output_with_cursor() {
        let args = grim_args(&Source::Output("DP-1".into()), true, Path::new("/x/a.png"));
        assert_eq!(args, ["-l", "1", "-o", "DP-1", "-c", "/x/a.png"]);
    }

    #[test]
    fn grim_all_outputs_has_no_geometry() {
        let args = grim_args(&Source::AllOutputs, false, Path::new("/x/a.png"));
        assert_eq!(args, ["-l", "1", "/x/a.png"]);
    }

    #[test]
    fn unique_name_skips_taken_names() {
        let dir = temp_dir("collide");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("shot.png"), b"x").unwrap();
        fs::write(dir.join("shot_2.png"), b"x").unwrap();
        assert_eq!(unique_in(&dir, "shot", "png"), dir.join("shot_3.png"));
        assert_eq!(unique_in(&dir, "fresh", "png"), dir.join("fresh.png"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn new_path_names_and_never_reuses_a_file() {
        let dir = temp_dir("newpath");
        let first = new_path(&dir, crate::config::SCREENSHOT_NAME, "png").unwrap();
        assert_eq!(first.parent(), Some(dir.as_path()));
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("screenshot_20") && name.ends_with(".png"), "{name}");
        assert_eq!(name.len(), "screenshot_YYYY-MM-DD_HH-MM-SS.png".len());
        fs::write(&first, b"x").unwrap();
        let second = new_path(&dir, crate::config::SCREENSHOT_NAME, "png").unwrap();
        assert_ne!(first, second);
        assert!(!second.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn notify_args_with_and_without_open() {
        let image = Path::new("/x/a.png");
        let with = notify_args("Screenshot captured", "a.png", Some(image), true);
        assert_eq!(
            with,
            ["-a", "skreenshot", "-i", "/x/a.png", "-A", "open=Open", "Screenshot captured", "a.png"]
        );
        let without = notify_args("Screenshot captured", "Copied to clipboard", None, false);
        assert_eq!(without, ["-a", "skreenshot", "Screenshot captured", "Copied to clipboard"]);
    }

    #[test]
    fn runtime_dir_needs_a_private_value() {
        assert!(runtime_dir_from(None).unwrap_err().contains("XDG_RUNTIME_DIR is not set"));
        assert!(runtime_dir_from(Some(OsString::new())).is_err());
        assert_eq!(runtime_dir_from(Some("/run/user/1000".into())).unwrap(), PathBuf::from("/run/user/1000"));
    }

    #[test]
    fn only_open_counts_as_open_choice() {
        assert!(is_open_choice(b"open\n"));
        assert!(!is_open_choice(b""));
        assert!(!is_open_choice(b"closed\n"));
    }
}
