//! Colours from custom.json, DMS, caelestia, bundled palettes or the built-in default.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config::{app_config_dir, xdg_dir};

/// Straight (not premultiplied) 8-bit colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const WHITE: Color = Color::hex(0xffffff);

    pub const fn hex(rgb: u32) -> Self {
        Self { r: (rgb >> 16) as u8, g: (rgb >> 8) as u8, b: rgb as u8, a: 255 }
    }

    pub const fn alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// `self` moved `t` of the way towards `to`.
    fn towards(self, to: Color, t: f32) -> Color {
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Color { r: mix(self.r, to.r), g: mix(self.g, to.g), b: mix(self.b, to.b), a: self.a }
    }
}

/// The dim over the desktop: black at 55 %.
pub const DIM: Color = Color { r: 0, g: 0, b: 0, a: 140 };

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Where the colours came from, for `--verbose`.
    pub source: String,
    pub surface: Color,
    pub container_high: Color,
    pub container_highest: Color,
    pub text: Color,
    pub text_variant: Color,
    pub primary: Color,
    pub on_primary: Color,
    pub secondary_container: Color,
    pub on_secondary_container: Color,
    pub error: Color,
    pub on_error: Color,
    pub error_container: Color,
}

impl Theme {
    /// `name` is the `theme` key of config.json.
    pub fn load(name: &str) -> Theme {
        let name = name.trim();
        match name {
            "" | "auto" => auto(),
            "default" => build("default", None),
            "custom" => {
                let scheme = read_scheme(&custom_path());
                if scheme.is_none() {
                    eprintln!("skreenshot: theme \"custom\" needs a usable custom.json, using default");
                }
                build("custom", scheme)
            }
            _ => palette(name),
        }
    }
}

/// Bundled palettes, looked up by name when the user has no file of that name.
const BUNDLED: [(&str, &str); 3] = [
    ("catppuccin-mocha", include_str!("../assets/themes/catppuccin-mocha.json")),
    ("gruvbox-dark", include_str!("../assets/themes/gruvbox-dark.json")),
    ("nord", include_str!("../assets/themes/nord.json")),
];

/// WCAG 2.x contrast needed for secondary text.
const MIN_CONTRAST: f32 = 4.6;

/// Roles read from a scheme file, keyed in camelCase.
struct Scheme {
    light: bool,
    colours: HashMap<String, Color>,
}

/// Parses a scheme file. Accepts `{"mode","colours":{camelCase}}` and
/// `{"mode","colors":{"dark"|"light":{snake_case}}}`. Returns None when no colour is usable.
fn parse(json: &str) -> Option<Scheme> {
    let value: Value = serde_json::from_str(json).ok()?;
    let light = value["mode"] == "light";
    let map = value["colours"]
        .as_object()
        .filter(|m| !m.is_empty())
        .or_else(|| value["colors"][if light { "light" } else { "dark" }].as_object())?;
    let colours: HashMap<String, Color> =
        map.iter().filter_map(|(key, v)| Some((camel_case(key), parse_hex(v.as_str()?)?))).collect();
    (!colours.is_empty()).then_some(Scheme { light, colours })
}

/// `on_surface` becomes `onSurface`; camelCase keys pass through.
fn camel_case(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for c in key.chars() {
        if c == '_' {
            upper = true;
        } else if std::mem::take(&mut upper) {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Six hex digits, with or without `#`.
fn parse_hex(s: &str) -> Option<Color> {
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        u32::from_str_radix(s, 16).ok().map(Color::hex)
    } else {
        None
    }
}

fn read_scheme(path: &Path) -> Option<Scheme> {
    parse(&std::fs::read_to_string(path).ok()?)
}

fn custom_path() -> PathBuf {
    app_config_dir().join("custom.json")
}

fn on_niri() -> bool {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    desktop.split(':').any(|d| d.eq_ignore_ascii_case("niri"))
}

fn auto() -> Theme {
    let dms = xdg_dir("XDG_CACHE_HOME", ".cache").join("dms/dms-colors.json");
    let caelestia = xdg_dir("XDG_STATE_HOME", ".local/state").join("caelestia/scheme.json");
    let mut candidates = vec![("custom", custom_path())];
    if on_niri() {
        candidates.extend([("dms", dms), ("caelestia", caelestia)]);
    } else {
        candidates.extend([("caelestia", caelestia), ("dms", dms)]);
    }
    candidates
        .into_iter()
        .find_map(|(source, path)| Some(build(source, Some(read_scheme(&path)?))))
        .unwrap_or_else(|| build("default", None))
}

fn palette(name: &str) -> Theme {
    if name.contains('/') || name.starts_with('.') {
        eprintln!("skreenshot: theme name \"{name}\" is not allowed, using default");
        return build("default", None);
    }
    let user = app_config_dir().join("themes").join(format!("{name}.json"));
    let scheme = read_scheme(&user).or_else(|| {
        let (_, text) = BUNDLED.iter().find(|(bundled, _)| *bundled == name)?;
        parse(text)
    });
    match scheme {
        Some(scheme) => build(&format!("palette:{name}"), Some(scheme)),
        None => {
            eprintln!("skreenshot: theme \"{name}\" not found, using default");
            build("default", None)
        }
    }
}

/// WCAG relative luminance.
fn luminance(c: Color) -> f32 {
    let linear = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `variant` moved towards `text` in 10 % steps until it reads on `on`.
fn legible(variant: Color, text: Color, on: Color) -> Color {
    (0..=10)
        .map(|i| variant.towards(text, i as f32 / 10.0))
        .find(|c| contrast(*c, on) >= MIN_CONTRAST)
        .unwrap_or(text)
}

/// Fills missing roles from the default for the scheme's mode. `None` is the built-in dark default.
fn build(source: &str, scheme: Option<Scheme>) -> Theme {
    let (source, scheme) = match scheme {
        Some(s) => (source.to_string(), s),
        None => ("default".to_string(), Scheme { light: false, colours: HashMap::new() }),
    };
    let light = scheme.light;
    let pick = |role: &str, dark: u32, light_default: u32| {
        scheme.colours.get(role).copied().unwrap_or(Color::hex(if light { light_default } else { dark }))
    };
    let text = pick("onSurface", 0xe7e9ee, 0x1a1d23);
    let container_highest = pick("surfaceContainerHighest", 0x2f3544, 0xd8dde8);
    let variant = pick("onSurfaceVariant", 0xc0c4d0, 0x444854);
    // Optional roles: a scheme without them uses the same colours in both modes.
    let optional =
        |role: &str, fallback: u32| scheme.colours.get(role).copied().unwrap_or(Color::hex(fallback));
    Theme {
        source,
        surface: pick("surface", 0x151820, 0xf7f8fa),
        container_high: pick("surfaceContainerHigh", 0x242935, 0xe6e9f0),
        container_highest,
        text,
        text_variant: legible(variant, text, container_highest),
        primary: pick("primary", 0xb6c6ee, 0x4f5f81),
        on_primary: pick("onPrimary", 0x1f2f54, 0xffffff),
        secondary_container: pick("secondaryContainer", 0x3e4a66, 0xc9d5f2),
        on_secondary_container: pick("onSecondaryContainer", 0xdbe4ff, 0x1f2f54),
        error: optional("error", 0xff9ba6),
        on_error: optional("onError", 0x5e001c),
        error_container: optional("errorContainer", 0xd73357),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scheme_theme(json: &str) -> Theme {
        build("test", parse(json))
    }

    #[test]
    fn both_json_shapes() {
        let camel =
            parse(r##"{"mode":"dark","colours":{"onSurface":"#ffffff","surface":"000000"}}"##).unwrap();
        assert!(!camel.light);
        assert_eq!(camel.colours["onSurface"], Color::hex(0xffffff));
        assert_eq!(camel.colours["surface"], Color::hex(0));

        let dms =
            parse(r#"{"mode":"light","colors":{"light":{"on_surface":"010203","primary":"zz"}}}"#).unwrap();
        assert!(dms.light);
        assert_eq!(dms.colours["onSurface"], Color::hex(0x010203));
        assert!(!dms.colours.contains_key("primary"));

        let dark_only = parse(r#"{"colors":{"dark":{"surface_container_high":"112233"}}}"#).unwrap();
        assert_eq!(dark_only.colours["surfaceContainerHigh"], Color::hex(0x112233));

        assert!(parse(r#"{"mode":"dark","colours":{}}"#).is_none());
        assert!(parse(r#"{"mode":"dark","colours":{"surface":"nothex"}}"#).is_none());
        assert!(parse("{ not json").is_none());
        assert!(parse(r#"{"mode":"dark"}"#).is_none());
    }

    #[test]
    fn light_mode_defaults() {
        let t = scheme_theme(r#"{"mode":"light","colours":{"primary":"000000"}}"#);
        assert_eq!(t.primary, Color::hex(0));
        assert_eq!(t.surface, Color::hex(0xf7f8fa));
        assert_eq!(t.container_high, Color::hex(0xe6e9f0));
        assert_eq!(t.container_highest, Color::hex(0xd8dde8));
        assert_eq!(t.text, Color::hex(0x1a1d23));
        assert_eq!(t.text_variant, Color::hex(0x444854));
        assert_eq!(t.on_primary, Color::WHITE);
        assert_eq!(t.secondary_container, Color::hex(0xc9d5f2));
        assert_eq!(t.on_secondary_container, Color::hex(0x1f2f54));
        assert_eq!(t.error, Color::hex(0xff9ba6));
        assert_eq!(t.on_error, Color::hex(0x5e001c));
        assert_eq!(t.error_container, Color::hex(0xd73357));
    }

    #[test]
    fn dark_defaults_without_scheme() {
        let t = build("ignored", None);
        assert_eq!(t.source, "default");
        assert_eq!(t.surface, Color::hex(0x151820));
        assert_eq!(t.text, Color::hex(0xe7e9ee));
        assert_eq!(t.on_primary, Color::hex(0x1f2f54));
        assert_eq!(t.on_secondary_container, Color::hex(0xdbe4ff));
        assert_eq!(t.error, Color::hex(0xff9ba6));
        assert_eq!(t.on_error, Color::hex(0x5e001c));
        assert_eq!(t.error_container, Color::hex(0xd73357));
    }

    #[test]
    fn error_roles_are_read_in_both_shapes() {
        let camel = scheme_theme(
            r##"{"mode":"dark","colours":{"error":"#111111","onError":"222222","errorContainer":"333333"}}"##,
        );
        assert_eq!(camel.error, Color::hex(0x111111));
        assert_eq!(camel.on_error, Color::hex(0x222222));
        assert_eq!(camel.error_container, Color::hex(0x333333));

        let dms = scheme_theme(
            r#"{"mode":"dark","colors":{"dark":{"error":"444444","on_error":"555555","error_container":"666666"}}}"#,
        );
        assert_eq!(dms.error, Color::hex(0x444444));
        assert_eq!(dms.on_error, Color::hex(0x555555));
        assert_eq!(dms.error_container, Color::hex(0x666666));
    }

    #[test]
    fn bundled_palettes_meet_contrast() {
        for (name, text) in BUNDLED {
            let t = build(name, parse(text));
            assert_eq!(t.source, name);
            assert!(contrast(t.text_variant, t.container_highest) >= MIN_CONTRAST, "{name}");
        }
    }

    #[test]
    fn gruvbox_dark_needs_the_contrast_rule() {
        let text = BUNDLED[1].1;
        let scheme = parse(text).unwrap();
        let raw = scheme.colours["onSurfaceVariant"];
        let highest = scheme.colours["surfaceContainerHighest"];
        assert!(contrast(raw, highest) < MIN_CONTRAST);
        let t = build("gruvbox-dark", Some(scheme));
        assert_ne!(t.text_variant, raw);
        assert!(contrast(t.text_variant, t.container_highest) >= MIN_CONTRAST);
    }

    #[test]
    fn bad_names_are_rejected_without_touching_files() {
        for name in ["../etc/passwd", "a/b", ".hidden", "/abs"] {
            assert_eq!(Theme::load(name).source, "default", "{name}");
        }
    }

    #[test]
    fn camel_case_keys() {
        assert_eq!(camel_case("surface_container_highest"), "surfaceContainerHighest");
        assert_eq!(camel_case("onPrimary"), "onPrimary");
    }
}
