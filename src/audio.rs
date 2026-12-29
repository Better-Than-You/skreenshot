//! Audio devices for recording: lists what gpu-screen-recorder can use and builds its `-a` value.

use std::process::Command;

use crate::config::{Device, RecordOptions};
use crate::record::RECORDER;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub inputs: Vec<Device>,
    pub outputs: Vec<Device>,
}

/// Runs `gpu-screen-recorder --list-audio-devices`. Takes about 85 ms.
pub fn list() -> Result<Devices, String> {
    let out = Command::new(RECORDER).arg("--list-audio-devices").output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{RECORDER} was not found. Is it installed?"),
        _ => format!("cannot run {RECORDER}: {e}"),
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(match stderr.lines().rev().find(|l| !l.trim().is_empty()) {
            Some(line) => format!("{RECORDER} failed: {}", line.trim()),
            None => format!("{RECORDER} failed with {}", out.status),
        });
    }
    Ok(parse(&String::from_utf8_lossy(&out.stdout)))
}

/// Lines are `id|label`. Monitors (ids ending in `.monitor`) are outputs, the rest inputs.
fn parse(text: &str) -> Devices {
    let mut devices = Devices::default();
    for line in text.lines() {
        let Some((id, label)) = line.split_once('|') else { continue };
        let (id, label) = (id.trim(), label.trim());
        if id.is_empty() || id == "default_output" || id == "default_input" {
            continue;
        }
        let label = if label.is_empty() { id } else { label };
        let device = Device { id: id.to_string(), label: label.to_string() };
        if id.ends_with(".monitor") {
            devices.outputs.push(device);
        } else {
            devices.inputs.push(device);
        }
    }
    devices
}

fn side_value(device: Option<&Device>, default: &str) -> String {
    match device {
        Some(d) => format!("device:{}", d.id),
        None => default.to_string(),
    }
}

/// The value for gsr's `-a`: output first, then `|`, then the microphone. None when both are off.
pub fn source(options: &RecordOptions) -> Option<String> {
    let output = options.audio.then(|| side_value(options.audio_device.as_ref(), "default_output"));
    let mic = options.mic.then(|| side_value(options.mic_device.as_ref(), "default_input"));
    match (output, mic) {
        (Some(o), Some(m)) => Some(format!("{o}|{m}")),
        (o, m) => o.or(m),
    }
}

/// The label of a chosen device that is switched on but not in the list. The microphone is checked first.
pub fn missing(options: &RecordOptions, devices: &Devices) -> Option<String> {
    let check = |on: bool, chosen: &Option<Device>, list: &[Device]| -> Option<String> {
        if !on {
            return None;
        }
        let d = chosen.as_ref()?;
        // gpu-screen-recorder's own names for the system default are always there.
        let default = matches!(d.id.as_str(), "default_input" | "default_output");
        (!default && !list.iter().any(|x| x.id == d.id)).then(|| d.label.clone())
    };
    check(options.mic, &options.mic_device, &devices.inputs)
        .or_else(|| check(options.audio, &options.audio_device, &devices.outputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "default_output|Default output
default_input|Default input
alsa_input.usb-Generalplus_Usb_Audio_Device-00.mono-fallback|Usb Audio Device Mono
alsa_output.pci-0000_00_1f.3.analog-stereo.monitor|Monitor of Built-in Audio Analog Stereo
alsa_input.pci-0000_00_1f.3.analog-stereo|Built-in Audio Analog Stereo
";

    fn dev(id: &str, label: &str) -> Device {
        Device { id: id.into(), label: label.into() }
    }

    fn opts(
        mic: bool,
        audio: bool,
        mic_device: Option<Device>,
        audio_device: Option<Device>,
    ) -> RecordOptions {
        RecordOptions { mic, audio, mic_device, audio_device, ..RecordOptions::default() }
    }

    #[test]
    fn parse_splits_inputs_and_outputs() {
        let d = parse(SAMPLE);
        assert_eq!(
            d.inputs,
            vec![
                dev("alsa_input.usb-Generalplus_Usb_Audio_Device-00.mono-fallback", "Usb Audio Device Mono"),
                dev("alsa_input.pci-0000_00_1f.3.analog-stereo", "Built-in Audio Analog Stereo"),
            ]
        );
        assert_eq!(
            d.outputs,
            vec![dev(
                "alsa_output.pci-0000_00_1f.3.analog-stereo.monitor",
                "Monitor of Built-in Audio Analog Stereo"
            )]
        );
    }

    #[test]
    fn parse_skips_blank_and_malformed_lines() {
        let d = parse("\n  \nno bar here\n|orphan label\nalsa_input.a|\nalsa_output.b.monitor|  Mon  \n");
        assert_eq!(d.inputs, vec![dev("alsa_input.a", "alsa_input.a")]);
        assert_eq!(d.outputs, vec![dev("alsa_output.b.monitor", "Mon")]);
        assert_eq!(parse(""), Devices::default());
    }

    #[test]
    fn source_covers_every_on_off_and_default_combination() {
        let mic = dev("alsa_input.m", "Mic");
        let out = dev("alsa_output.o.monitor", "Out");
        assert_eq!(source(&opts(false, false, Some(mic.clone()), Some(out.clone()))), None);
        assert_eq!(source(&opts(false, false, None, None)), None);
        assert_eq!(source(&opts(false, true, None, None)).as_deref(), Some("default_output"));
        assert_eq!(
            source(&opts(false, true, Some(mic.clone()), Some(out.clone()))).as_deref(),
            Some("device:alsa_output.o.monitor")
        );
        assert_eq!(source(&opts(true, false, None, None)).as_deref(), Some("default_input"));
        assert_eq!(
            source(&opts(true, false, Some(mic.clone()), None)).as_deref(),
            Some("device:alsa_input.m")
        );
        assert_eq!(source(&opts(true, true, None, None)).as_deref(), Some("default_output|default_input"));
        assert_eq!(
            source(&opts(true, true, Some(mic.clone()), None)).as_deref(),
            Some("default_output|device:alsa_input.m")
        );
        assert_eq!(
            source(&opts(true, true, None, Some(out.clone()))).as_deref(),
            Some("device:alsa_output.o.monitor|default_input")
        );
        assert_eq!(
            source(&opts(true, true, Some(mic), Some(out))).as_deref(),
            Some("device:alsa_output.o.monitor|device:alsa_input.m")
        );
    }

    #[test]
    fn missing_reports_a_chosen_device_that_is_gone() {
        let devices = parse(SAMPLE);
        let gone_mic = dev("alsa_input.unplugged", "Old Headset");
        let gone_out = dev("alsa_output.gone.monitor", "Old Speakers");
        let live_mic = dev("alsa_input.pci-0000_00_1f.3.analog-stereo", "Built-in");

        let both = opts(true, true, Some(gone_mic.clone()), Some(gone_out.clone()));
        assert_eq!(missing(&both, &devices).as_deref(), Some("Old Headset"), "mic is checked first");

        let audio_only = opts(false, true, Some(gone_mic.clone()), Some(gone_out.clone()));
        assert_eq!(missing(&audio_only, &devices).as_deref(), Some("Old Speakers"));

        let mic_off = opts(false, true, Some(gone_mic.clone()), None);
        assert_eq!(missing(&mic_off, &devices), None, "a switched-off side is never missing");

        let defaults = opts(true, true, None, None);
        assert_eq!(missing(&defaults, &devices), None, "default devices are never missing");

        let present = opts(true, true, Some(live_mic), None);
        assert_eq!(missing(&present, &devices), None);
    }
}
