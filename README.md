<p align="center">
  <img src="docs/assets/logo.svg" width="128" alt="skreenshot logo">
</p>

<h1 align="center">skreenshot</h1>

<p align="center">
  <b>Take a screenshot or record the screen from one small menu.</b><br>
  A fast capture launcher for Wayland, written in Rust, with its own menu and region selector.
</p>

<p align="center">
  <a href="https://github.com/Better-Than-You/skreenshot/stargazers"><img src="https://img.shields.io/github/stars/Better-Than-You/skreenshot?style=for-the-badge&labelColor=101418&color=cba6f7&logo=github&logoColor=cdd6f4" alt="Stars"></a>
  <a href="https://github.com/Better-Than-You/skreenshot/commits/main"><img src="https://img.shields.io/github/last-commit/Better-Than-You/skreenshot?style=for-the-badge&labelColor=101418&color=89b4fa" alt="Last commit"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-a6e3a1?style=for-the-badge&labelColor=101418" alt="MIT license"></a>
  <br>
  <img src="https://img.shields.io/badge/Rust-2024-fab387?style=for-the-badge&labelColor=101418&logo=rust&logoColor=fab387" alt="Rust, 2024 edition">
  <img src="https://img.shields.io/badge/Wayland-native-f9e2af?style=for-the-badge&labelColor=101418&logo=wayland&logoColor=f9e2af" alt="Native Wayland">
  <img src="https://img.shields.io/badge/binary-1.3%20MB-cba6f7?style=for-the-badge&labelColor=101418" alt="1.3 MB binary">
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#compositor-support">Compositor support</a> ·
  <a href="#install">Install</a> ·
  <a href="#usage">Usage</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#credits">Credits</a>
</p>

<p align="center">
  <img src="docs/assets/hero.png" width="100%" alt="The skreenshot menu over a desktop: Screenshot and Screen Recording tabs above a grid of capture modes">
</p>

Press one key, pick what to capture, and the image is saved and on your
clipboard. While a recording runs, the menu shows its controls, and a key
bound to `skreenshot record region toggle` stops it.

## Features

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Six ways to take a screenshot</h3>
      A region, the focused output, a window, the last region again, every
      output, or one output by name. The image is saved and copied, or only
      copied with <code>--copy-only</code>.
    </td>
    <td width="50%" valign="top">
      <h3>A box that is ready to use</h3>
      The region selector opens with your last region already drawn. Press
      <kbd>Space</kbd> to capture it, or drag to draw a new one. Hold
      <kbd>Ctrl</kbd> to move or resize it.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h3>Screen recording</h3>
      Record a region, a window or an output through gpu-screen-recorder, as
      MP4, MKV or WebM. A dashed frame marks a recorded region and stays out
      of the video.
    </td>
    <td valign="top">
      <h3>Microphone and system audio</h3>
      Turn each one on or off and choose its device. If a chosen device is
      unplugged, skreenshot tells you instead of recording from another one.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <h3>Follows your shell's colours</h3>
      Picks up the wallpaper colours from Dux Shell or caelestia, or from a
      matugen template. Catppuccin Mocha, Nord and Gruvbox are bundled.
    </td>
    <td valign="top">
      <h3>Small and direct</h3>
      One 1.3 MB binary with no GUI toolkit. It draws its own pixels into
      Wayland shared memory, and stays sharp with fractional scaling.
    </td>
  </tr>
</table>

### Selecting

<p align="center">
  <img src="docs/assets/region-drag.png" width="49%" alt="Region selector while dragging: a clear box with a white border and its size below">
  <img src="docs/assets/window-pick.png" width="49%" alt="Window picker: the window under the pointer is highlighted, with its name and size">
</p>

The window picker on the right is for Hyprland and MangoWM. On niri, skreenshot
uses niri's own window picker.

### Recording

<p align="center">
  <img src="docs/assets/menu-recording.png" width="49%" alt="Screen Recording tab with region, fullscreen and window, and rows for microphone, audio and output format">
  <img src="docs/assets/recording-options.png" width="49%" alt="Screen Recording tab with the microphone on and the output format list open">
</p>

While a recording runs, the second tab reads "Recording..." and shows the
elapsed time, pause and resume, stop, and discard. Discard asks for a second
press and deletes the video. Screenshots still work from the other tab.

### Themes

<table>
  <tr>
    <td align="center"><img src="docs/assets/theme-catppuccin-mocha.png" alt="Catppuccin Mocha theme"><br><code>catppuccin-mocha</code></td>
    <td align="center"><img src="docs/assets/theme-nord.png" alt="Nord theme"><br><code>nord</code></td>
    <td align="center"><img src="docs/assets/theme-gruvbox-dark.png" alt="Gruvbox Dark theme"><br><code>gruvbox-dark</code></td>
  </tr>
  <tr>
    <td align="center"><img src="docs/assets/theme-default.png" alt="Built-in dark theme"><br><code>default</code></td>
    <td align="center"><img src="docs/assets/theme-default-light.png" alt="Built-in light colours"><br>built-in light colours</td>
    <td align="center"><img src="docs/assets/theme-matugen.png" alt="Colours generated from a wallpaper"><br>from a wallpaper</td>
  </tr>
</table>

Text uses your system's `sans-serif` font, as fontconfig reports it (`fc-match sans-serif`).

## Compositor support

| Compositor | Status |
|---|---|
| niri | Developed and tested here |
| Hyprland | Tested, including screen recording with gpu-screen-recorder |
| MangoWM | Written from its source code, **not tested yet** |

GNOME, KDE and X11 are not supported. Reports from Hyprland and MangoWM users
are welcome in the [issues](https://github.com/Better-Than-You/skreenshot/issues).

## Install

Both ways need these at run time. On Arch:

```sh
sudo pacman -S --needed libxkbcommon fontconfig grim wl-clipboard libnotify xdg-utils
```

### Prebuilt binary (x86_64)

Download the archive and its checksum from the
[latest release](https://github.com/Better-Than-You/skreenshot/releases/latest),
then, in the folder you saved them to:

```sh
sha256sum -c skreenshot-0.2.0-x86_64-linux.tar.gz.sha256
tar -xzf skreenshot-0.2.0-x86_64-linux.tar.gz
cd skreenshot-0.2.0-x86_64-linux
make install
```

`make install` only copies the files; nothing is compiled. It needs `make`
(`sudo pacman -S --needed make`). Check that `~/.local/bin` is in your `PATH`.
The binary needs glibc 2.34 or newer.

### Build from source

```sh
sudo pacman -S --needed base-devel git rust
git clone https://github.com/Better-Than-You/skreenshot.git
cd skreenshot
make && make install
```

### Where it goes

This installs to `~/.local`. To install somewhere else, use
`sudo make PREFIX=/usr/local install`. `make uninstall`, with the same `PREFIX`,
removes the files.

To record the screen, also install `gpu-screen-recorder`:

```sh
sudo pacman -S --needed gpu-screen-recorder
```

| Tool | Used for |
|---|---|
| `fontconfig` | finding your system font |
| `grim` | taking the screenshot |
| `wl-clipboard` | copying it |
| `libnotify`, `xdg-utils` | the notification and its Open button |
| `gpu-screen-recorder` | recording (optional) |

### Bind it to a key

The first line of each pair opens the menu, the second goes straight to
selecting a region.

niri (`~/.config/niri/config.kdl`, inside `binds`):

```kdl
Mod+Shift+S { spawn "skreenshot"; }
Shift+Print { spawn "skreenshot" "region"; }
```

Hyprland:

```ini
bind = SUPER SHIFT, S, exec, skreenshot
bind = SHIFT, Print, exec, skreenshot region
```

MangoWM:

```ini
bind=SUPER+SHIFT,S,spawn,skreenshot
bind=SHIFT,Print,spawn,skreenshot region
```

## Usage

In the region selector:

| Key | Action |
|---|---|
| <kbd>Space</kbd> / <kbd>Enter</kbd> | capture the box |
| mouse drag | draw a new box and capture it on release |
| <kbd>Ctrl</kbd> + drag inside the box | move it |
| <kbd>Ctrl</kbd> + drag an edge or corner | resize it |
| <kbd>Ctrl</kbd> + <kbd>C</kbd> | copy without saving |
| <kbd>P</kbd> | show or hide the cursor |
| <kbd>Esc</kbd> | cancel |

In the menu, use the mouse, or <kbd>Tab</kbd> and the arrow keys with
<kbd>Enter</kbd>. <kbd>Esc</kbd> closes it.

### Stopping a recording

Recordings run in the background, one at a time. Stop one from the menu's
Recording tab, or bind a key to toggle it. Plain `skreenshot` only opens or
closes the menu, so it never stops a recording.

niri:

```kdl
Mod+Shift+R { spawn "skreenshot" "record" "region" "toggle"; }
```

Hyprland:

```ini
bind = SUPER SHIFT, R, exec, skreenshot record region toggle
```

MangoWM:

```ini
bind=SUPER+SHIFT,R,spawn,skreenshot record region toggle
```

`stop` and `toggle` act on whichever recording is running.

### Command line

```sh
skreenshot                          # open the menu, or close it if it is open
skreenshot region                   # select a region
skreenshot fullscreen               # the focused output
skreenshot window                   # pick a window
skreenshot last-region              # the last region selected
skreenshot all-outputs              # every output
skreenshot output DP-1              # one output by name
skreenshot record <region|window|fullscreen> <open|stop|toggle>
```

| Option | Meaning |
|---|---|
| `--copy-only` | copy without saving (screenshots only) |
| `--cursor` | include the cursor (screenshots only) |
| `--verbose` | print where the colours came from |

## Configuration

Settings live in `~/.config/skreenshot/config.json` (or
`$XDG_CONFIG_HOME/skreenshot/`). skreenshot creates the folder, with this file
and an empty `themes/` folder, the first time it runs. It never overwrites an
existing `config.json`, and every key is optional. A folder that does not start
with `/` is taken from your home folder:

```json
{
    "theme": "auto",
    "screenshot_dir": "~/Pictures/Screenshots",
    "recording_dir": "~/Videos/Recordings",
    "screenshot_name": "screenshot_%Y-%m-%d_%H-%M-%S",
    "recording_name": "recording_%Y-%m-%d_%H-%M-%S",
    "video": {
        "format": null,
        "fps": null,
        "mic": null,
        "audio": null,
        "mic_device": null,
        "audio_device": null
    }
}
```

| Key | Meaning |
|---|---|
| `theme` | `"auto"` follows your shell. `"default"` uses the built-in colours and `"custom"` uses `custom.json`. Any other value is a palette name: `catppuccin-mocha`, `gruvbox-dark` and `nord` are bundled, and `~/.config/skreenshot/themes/<name>.json` can add or override palettes. |
| `screenshot_dir` | Where screenshots are saved. Defaults to `Screenshots` in your Pictures folder. |
| `recording_dir` | Where recordings are saved. Defaults to `Recordings` in your Videos folder. |
| `screenshot_name`, `recording_name` | File name without the extension. Takes `strftime` codes such as `%Y` and `%H`. A `/` becomes `_`, and a name that is taken gets `_2`, `_3` and so on. |
| `video.format` | `"mp4"`, `"mkv"` or `"webm"`. |
| `video.fps` | `30`, `60` or `120`. |
| `video.mic`, `video.audio` | `true` or `false`: record the microphone or system audio. |
| `video.mic_device`, `video.audio_device` | A device name as `gpu-screen-recorder --list-audio-devices` prints it, the part before `\|`. |

A `video` key set to `null` keeps your last choice from the menu. A key with a
value is what every new recording starts with; a change in the menu then
applies to that recording only.

<details>
<summary><b>Where <code>auto</code> finds its colours</b></summary>

The first source that exists wins:

1. `~/.config/skreenshot/custom.json`
2. Dux Shell (`~/.cache/dms/dms-colors.json`) or caelestia
   (`~/.local/state/caelestia/scheme.json`). On niri, Dux Shell is tried first;
   elsewhere, caelestia is.
3. The built-in blue-grey palette

</details>

<details>
<summary><b><code>custom.json</code></b>: your own colours</summary>

```json
{"mode": "dark", "colours": {"surface": "130d0b", "primary": "ffb4a2"}}
```

The `colours` keys are Material role names in camelCase. The Dux Shell shape
(`"colors": {"dark": {...}}`, with snake_case keys) also works.

</details>

<details>
<summary><b>matugen</b>: colours from your wallpaper</summary>

Copy the template from the install prefix:

```sh
mkdir -p ~/.config/matugen/templates
cp ~/.local/share/skreenshot/matugen/skreenshot.json ~/.config/matugen/templates/
```

Then add this to `~/.config/matugen/config.toml`:

```toml
[templates.skreenshot]
input_path = "~/.config/matugen/templates/skreenshot.json"
output_path = "~/.config/skreenshot/custom.json"
```

</details>

## Limits

- Scrolling capture is not built yet, so its tile in the menu is disabled.
- On niri, recording a window opens the system share picker.

## Credits

- The look and the capture menu are inspired by the
  [Quick Capture](https://github.com/hthienloc/dms-plugins/tree/main/quickCapture)
  plugin by Loc Huynh for [Dux Shell](https://github.com/duxlabs-dev/dux-shell).
  If you use Dux Shell, try it: it also has annotation, text recognition and
  scrolling capture. skreenshot is a separate program that works without a
  shell.
- [grim](https://gitlab.freedesktop.org/emersion/grim) and
  [gpu-screen-recorder](https://git.dec05eba.com/gpu-screen-recorder/about/) do the
  capturing.

## License

skreenshot is released under the [MIT License](LICENSE).

---

<p align="center">
  <sub>Made for niri, Hyprland and MangoWM on Arch Linux.</sub>
</p>
