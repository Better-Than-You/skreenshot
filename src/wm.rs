//! Everything that differs between niri, Hyprland and MangoWM.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::ui::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wm {
    Niri,
    Hyprland,
    Mango,
    /// Shared features work; window features do not.
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub title: String,
    pub app_id: String,
    /// Global logical pixels.
    pub rect: Rect,
}

const UNSUPPORTED: &str =
    "Window features need niri, Hyprland or MangoWM. This compositor is not supported for them.";

impl Wm {
    pub fn detect() -> Wm {
        choose_wm(
            env_set("NIRI_SOCKET"),
            env_set("HYPRLAND_INSTANCE_SIGNATURE"),
            env_set("MANGO_INSTANCE_SIGNATURE"),
            &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        )
    }

    fn desktop_name(self) -> &'static str {
        match self {
            Wm::Niri => "niri",
            Wm::Hyprland => "Hyprland",
            Wm::Mango => "mango",
            Wm::Other => "",
        }
    }

    pub fn focused_output(self) -> Result<String, String> {
        match self {
            Wm::Niri => parse_niri_focused_output(&run("niri", &["msg", "-j", "focused-output"])?),
            Wm::Hyprland => parse_hypr_focused_output(&run("hyprctl", &["-j", "monitors"])?),
            Wm::Mango => parse_mango_focused_output(&run("mmsg", &["get", "all-monitors"])?),
            Wm::Other => Err(UNSUPPORTED.to_string()),
        }
    }

    /// Visible windows, topmost first. An error on niri, which does not report positions.
    pub fn windows(self) -> Result<Vec<WindowInfo>, String> {
        match self {
            Wm::Niri => {
                Err("niri does not report window positions, so window rectangles are not available there."
                    .to_string())
            }
            Wm::Hyprland => parse_hypr_windows(
                &run("hyprctl", &["-j", "monitors"])?,
                &run("hyprctl", &["-j", "clients"])?,
            ),
            Wm::Mango => parse_mango_windows(&run("mmsg", &["get", "all-clients"])?),
            Wm::Other => Err(UNSUPPORTED.to_string()),
        }
    }
}

/// Picks the compositor from which IPC variables are set. A nested session can leak another
/// compositor's variable, so when several are set, the one named in `XDG_CURRENT_DESKTOP` wins.
fn choose_wm(niri: bool, hypr: bool, mango: bool, desktop: &str) -> Wm {
    let present: Vec<Wm> = [(niri, Wm::Niri), (hypr, Wm::Hyprland), (mango, Wm::Mango)]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, wm)| wm)
        .collect();
    match present.as_slice() {
        [] => Wm::Other,
        [only] => *only,
        many => many
            .iter()
            .copied()
            .find(|wm| desktop.split(':').any(|d| d.eq_ignore_ascii_case(wm.desktop_name())))
            .unwrap_or(many[0]),
    }
}

fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Runs a compositor tool and returns stdout. A missing tool gets a message that says so.
fn run(tool: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(tool).args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!("{tool} was not found. Is it installed?")
        } else {
            format!("Could not run {tool}: {e}")
        }
    })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("{tool} failed: {err}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse(json: &str) -> Result<Value, String> {
    serde_json::from_str(json).map_err(|e| format!("Could not read the window manager's reply: {e}"))
}

fn flag(v: &Value, key: &str) -> bool {
    v[key].as_bool().unwrap_or(false)
}

fn rect_from(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect::new(x as f32, y as f32, w as f32, h as f32)
}

/// Sorts topmost first. The sort is stable, so equal keys keep the compositor's order.
fn topmost_first(mut items: Vec<(u8, i64, WindowInfo)>) -> Vec<WindowInfo> {
    items.sort_by_key(|(tier, order, _)| (*tier, *order));
    items.into_iter().map(|(_, _, w)| w).collect()
}

/// niri only: lets the user click a window. `Ok(None)` means cancelled.
pub fn niri_pick_window() -> Result<Option<u64>, String> {
    parse_niri_pick(&run("niri", &["msg", "-j", "pick-window"])?)
}

/// niri only: captures a window. niri always copies it to the clipboard; with `path` it also
/// writes the file there and waits for it. `None` is copy-only.
pub fn niri_shoot_window(id: u64, path: Option<&Path>, cursor: bool) -> Result<(), String> {
    let id = id.to_string();
    let show_pointer = if cursor { "true" } else { "false" };
    let mut args: Vec<&str> =
        vec!["msg", "action", "screenshot-window", "--id", &id, "--show-pointer", show_pointer];
    let path_text = path.map(|p| p.to_string_lossy().into_owned());
    match &path_text {
        Some(text) => args.extend(["--write-to-disk", "true", "--path", text.as_str()]),
        None => args.extend(["--write-to-disk", "false"]),
    }
    run("niri", &args)?;
    match path {
        Some(path) => wait_until_written(path),
        None => Ok(()),
    }
}

/// niri writes the file asynchronously. Done when it exists with the same non-zero size on two polls.
fn wait_until_written(path: &Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut last = None;
    loop {
        let size = std::fs::metadata(path).map(|m| m.len()).ok().filter(|&n| n > 0);
        if size.is_some() && size == last {
            return Ok(());
        }
        last = size;
        if Instant::now() >= deadline {
            return Err(format!("niri did not write the screenshot to {}.", path.display()));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Follows niri's `msg -j focused-output` (niri 26.04 on this machine, real output).
fn parse_niri_focused_output(json: &str) -> Result<String, String> {
    parse(json)?["name"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "niri did not report the focused output.".to_string())
}

/// Follows niri's `msg -j pick-window`: an object with `id`, or `null` when cancelled.
fn parse_niri_pick(json: &str) -> Result<Option<u64>, String> {
    let v = parse(json)?;
    if v.is_null() {
        return Ok(None);
    }
    v["id"].as_u64().map(Some).ok_or_else(|| "niri returned a window without an id.".to_string())
}

/// Follows Hyprland `monitorsRequest` and `getMonitorData` in src/ipc/s1/Commands.cpp at commit
/// 70901dc8 (2026-12-29). Not run here: there is no Hyprland to test on.
fn parse_hypr_focused_output(json: &str) -> Result<String, String> {
    parse(json)?
        .as_array()
        .and_then(|list| list.iter().find(|m| flag(m, "focused")))
        .and_then(|m| m["name"].as_str())
        .map(str::to_string)
        .ok_or_else(|| "Hyprland did not report a focused monitor.".to_string())
}

/// Follows Hyprland `getWindowData` and `clientsRequest` in src/ipc/s1/Commands.cpp at commit
/// 70901dc8 (2026-12-29). Not run here: there is no Hyprland to test on.
///
/// Visible: mapped, not hidden, and on a workspace shown on some monitor. The shown special
/// workspace counts only when its id is not 0. Order: special workspace, floating, then the
/// most recent focus first (`focusHistoryID` 0 is the newest).
fn parse_hypr_windows(monitors_json: &str, clients_json: &str) -> Result<Vec<WindowInfo>, String> {
    let monitors = parse(monitors_json)?;
    let shown: Vec<i64> = monitors
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|m| {
            [m["activeWorkspace"]["id"].as_i64(), m["specialWorkspace"]["id"].as_i64().filter(|&id| id != 0)]
        })
        .flatten()
        .collect();

    let clients = parse(clients_json)?;
    let items = clients
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| flag(c, "mapped") && !flag(c, "hidden"))
        .filter(|c| c["workspace"]["id"].as_i64().is_some_and(|id| shown.contains(&id)))
        .map(|c| {
            let tier = if c["workspace"]["type"] == "special" {
                0
            } else if flag(c, "floating") {
                1
            } else {
                2
            };
            let order = c["focusHistoryID"].as_i64().unwrap_or(i64::MAX);
            let (x, y) = (c["at"][0].as_f64().unwrap_or(0.0), c["at"][1].as_f64().unwrap_or(0.0));
            let (w, h) = (c["size"][0].as_f64().unwrap_or(0.0), c["size"][1].as_f64().unwrap_or(0.0));
            let info = WindowInfo {
                title: c["title"].as_str().unwrap_or_default().to_string(),
                app_id: c["class"].as_str().unwrap_or_default().to_string(),
                rect: rect_from(x, y, w, h),
            };
            (tier, order, info)
        })
        .collect();
    Ok(topmost_first(items))
}

/// Follows MangoWM `build_monitor_json` in src/ipc/ipc.c at commit c2dfcc4 (0.19.23), and the
/// `get all-monitors` reply. Not run here: no MangoWM to test on.
fn parse_mango_focused_output(json: &str) -> Result<String, String> {
    parse(json)?["monitors"]
        .as_array()
        .and_then(|list| list.iter().find(|m| flag(m, "active")))
        .and_then(|m| m["name"].as_str())
        .map(str::to_string)
        .ok_or_else(|| "MangoWM did not report a focused monitor.".to_string())
}

/// Follows MangoWM `build_client_json` in src/ipc/ipc.c at commit c2dfcc4 (0.19.23). Not run
/// here. Visible: `is_visible` and not `is_minimized`. Order: overlay, floating, focused, rest.
fn parse_mango_windows(json: &str) -> Result<Vec<WindowInfo>, String> {
    let v = parse(json)?;
    let items = v["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| flag(c, "is_visible") && !flag(c, "is_minimized"))
        .map(|c| {
            let tier = if flag(c, "is_overlay") {
                0
            } else if flag(c, "is_floating") {
                1
            } else if flag(c, "is_focused") {
                2
            } else {
                3
            };
            let info = WindowInfo {
                title: c["title"].as_str().unwrap_or_default().to_string(),
                app_id: c["appid"].as_str().unwrap_or_default().to_string(),
                rect: rect_from(
                    c["x"].as_f64().unwrap_or(0.0),
                    c["y"].as_f64().unwrap_or(0.0),
                    c["width"].as_f64().unwrap_or(0.0),
                    c["height"].as_f64().unwrap_or(0.0),
                ),
            };
            (tier, 0, info)
        })
        .collect();
    Ok(topmost_first(items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_variable_wins() {
        assert_eq!(choose_wm(true, false, false, ""), Wm::Niri);
        assert_eq!(choose_wm(false, true, false, ""), Wm::Hyprland);
        assert_eq!(choose_wm(false, false, true, ""), Wm::Mango);
    }

    #[test]
    fn no_variable_is_other() {
        assert_eq!(choose_wm(false, false, false, "niri"), Wm::Other);
    }

    #[test]
    fn desktop_breaks_ties_case_insensitively() {
        assert_eq!(choose_wm(true, true, false, "Hyprland"), Wm::Hyprland);
        assert_eq!(choose_wm(true, true, false, "HYPRLAND"), Wm::Hyprland);
        assert_eq!(choose_wm(true, false, true, "mango"), Wm::Mango);
        assert_eq!(choose_wm(true, true, true, "ubuntu:niri"), Wm::Niri);
    }

    #[test]
    fn unknown_desktop_falls_back_to_first_listed() {
        assert_eq!(choose_wm(true, true, false, "GNOME"), Wm::Niri);
        assert_eq!(choose_wm(false, true, true, ""), Wm::Hyprland);
    }

    #[test]
    fn niri_focused_output_name() {
        let json = r#"{"name":"DP-1","make":"Example","model":"0x0000","serial":null,"physical_size":[600,340],
            "modes":[],"current_mode":0,"is_custom_mode":false,"vrr_supported":false,"vrr_enabled":false,
            "logical":{"x":0,"y":0,"width":1920,"height":1080,"scale":1.0,"transform":"Normal"}}"#;
        assert_eq!(parse_niri_focused_output(json), Ok("DP-1".to_string()));
        assert!(parse_niri_focused_output("{}").is_err());
        assert!(parse_niri_focused_output("not json").is_err());
    }

    #[test]
    fn niri_pick_null_is_cancel() {
        assert_eq!(parse_niri_pick("null"), Ok(None));
        assert_eq!(parse_niri_pick(r#"{"id":42,"title":"Example window","app_id":"demo"}"#), Ok(Some(42)));
        assert!(parse_niri_pick(r#"{"title":"no id"}"#).is_err());
    }

    #[test]
    fn hypr_focused_output() {
        let json = r#"[{"name":"HDMI-A-1","focused":false,"activeWorkspace":{"id":3}},
            {"name":"eDP-1","focused":true,"activeWorkspace":{"id":1}}]"#;
        assert_eq!(parse_hypr_focused_output(json), Ok("eDP-1".to_string()));
        assert!(parse_hypr_focused_output("[]").is_err());
    }

    #[test]
    fn hypr_windows_filter_and_order() {
        let monitors = r#"[
            {"name":"eDP-1","focused":true,"activeWorkspace":{"id":1},"specialWorkspace":{"id":-99,"type":"special"}},
            {"name":"HDMI-A-1","focused":false,"activeWorkspace":{"id":3},"specialWorkspace":{"id":0}}]"#;
        let clients = r#"[
            {"mapped":true,"hidden":false,"at":[10,20],"size":[300,200],"workspace":{"id":1,"type":"normal"},
             "floating":false,"class":"tiled","title":"Tiled","focusHistoryID":1},
            {"mapped":true,"hidden":false,"at":[5,6],"size":[70,80],"workspace":{"id":1,"type":"normal"},
             "floating":true,"class":"float","title":"Float","focusHistoryID":2},
            {"mapped":true,"hidden":false,"at":[1,2],"size":[30,40],"workspace":{"id":-99,"type":"special"},
             "floating":false,"class":"scratch","title":"Scratch","focusHistoryID":3},
            {"mapped":true,"hidden":false,"at":[0,0],"size":[10,10],"workspace":{"id":7,"type":"normal"},
             "floating":false,"class":"hidden-ws","title":"Other","focusHistoryID":0},
            {"mapped":false,"hidden":false,"at":[0,0],"size":[10,10],"workspace":{"id":1,"type":"normal"},
             "floating":false,"class":"unmapped","title":"Unmapped","focusHistoryID":0},
            {"mapped":true,"hidden":true,"at":[0,0],"size":[10,10],"workspace":{"id":3,"type":"normal"},
             "floating":false,"class":"hid","title":"Hidden","focusHistoryID":0},
            {"mapped":true,"hidden":false,"at":[400,0],"size":[500,500],"workspace":{"id":3,"type":"normal"},
             "floating":false,"class":"second","title":"Second","focusHistoryID":0}]"#;
        let got = parse_hypr_windows(monitors, clients).unwrap();
        let titles: Vec<&str> = got.iter().map(|w| w.title.as_str()).collect();
        assert_eq!(titles, ["Scratch", "Float", "Second", "Tiled"]);
        assert_eq!(got[0].rect, Rect::new(1.0, 2.0, 30.0, 40.0));
        assert_eq!(got[3].app_id, "tiled");
    }

    #[test]
    fn mango_focused_output() {
        let json =
            r#"{"monitors":[{"name":"DP-2","active":false,"x":0},{"name":"DP-3","active":true,"x":1920}]}"#;
        assert_eq!(parse_mango_focused_output(json), Ok("DP-3".to_string()));
        assert!(parse_mango_focused_output(r#"{"monitors":[]}"#).is_err());
    }

    #[test]
    fn mango_windows_filter_and_order() {
        let json = r#"{"clients":[
            {"title":"Tiled","appid":"t","is_visible":true,"is_minimized":false,"is_floating":false,"is_focused":false,
             "is_overlay":false,"x":0,"y":0,"width":100,"height":50},
            {"title":"Focused","appid":"f","is_visible":true,"is_minimized":false,"is_floating":false,"is_focused":true,
             "is_overlay":false,"x":1,"y":2,"width":3,"height":4},
            {"title":"Floating","appid":"fl","is_visible":true,"is_minimized":false,"is_floating":true,"is_focused":false,
             "is_overlay":false,"x":5,"y":6,"width":7,"height":8},
            {"title":"Overlay","appid":"ov","is_visible":true,"is_minimized":false,"is_floating":false,"is_focused":false,
             "is_overlay":true,"x":9,"y":9,"width":9,"height":9},
            {"title":"Minimized","appid":"m","is_visible":true,"is_minimized":true,"is_floating":false,"is_focused":false,
             "is_overlay":false,"x":0,"y":0,"width":1,"height":1},
            {"title":"Elsewhere","appid":"e","is_visible":false,"is_minimized":false,"is_floating":false,"is_focused":false,
             "is_overlay":false,"x":0,"y":0,"width":1,"height":1}]}"#;
        let got = parse_mango_windows(json).unwrap();
        let titles: Vec<&str> = got.iter().map(|w| w.title.as_str()).collect();
        assert_eq!(titles, ["Overlay", "Floating", "Focused", "Tiled"]);
        assert_eq!(got[2].rect, Rect::new(1.0, 2.0, 3.0, 4.0));
    }

    #[test]
    fn wait_gives_up_on_missing_file() {
        let path =
            std::env::temp_dir().join(format!("skreenshot-wm-test-{}-missing.png", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(wait_until_written(&path).is_err());
    }
}
