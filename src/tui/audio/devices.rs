use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait};

use crate::tui::InputCaps;

/// Rates offered on the record screen, where the device supports them.
const STANDARD_RATES: [u32; 11] = [
    8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000,
];

pub(crate) fn available_output_devices() -> Result<(Vec<String>, Option<String>)> {
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|device| device_name(&device));
    let mut names = host
        .output_devices()?
        .filter_map(|device| device_name(&device))
        .collect::<Vec<_>>();
    move_default_to_front(&mut names, default_name.as_deref());
    Ok((names, default_name))
}

pub(crate) fn available_input_devices() -> Result<(Vec<String>, Option<String>)> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|device| device_name(&device));
    let mut names = host
        .input_devices()?
        .filter_map(|device| device_name(&device))
        .collect::<Vec<_>>();
    move_default_to_front(&mut names, default_name.as_deref());
    Ok((names, default_name))
}

/// Sample rates the input device can record at its usual channel count.
pub(crate) fn input_caps(preferred_name: Option<&str>) -> Result<InputCaps> {
    let device = resolve_input_device(preferred_name)?;
    let default = device.default_input_config()?;
    let channels = default.channels();
    let default_rate = default.sample_rate();

    let ranges = device
        .supported_input_configs()?
        .filter(|range| range.channels() == channels)
        .collect::<Vec<_>>();
    let mut rates = STANDARD_RATES
        .into_iter()
        .filter(|rate| {
            ranges
                .iter()
                .any(|range| (range.min_sample_rate()..=range.max_sample_rate()).contains(rate))
        })
        .collect::<Vec<_>>();
    if !rates.contains(&default_rate) {
        rates.push(default_rate);
        rates.sort_unstable();
    }

    Ok(InputCaps {
        rates,
        default_rate,
        channels: channels as usize,
    })
}

/// The input config for recording at `sample_rate`, in the device's usual
/// channel count and, where it can, its usual sample format.
pub(super) fn input_config_at(
    device: &cpal::Device,
    sample_rate: u32,
) -> Result<cpal::SupportedStreamConfig> {
    let default = device.default_input_config()?;
    if default.sample_rate() == sample_rate {
        return Ok(default);
    }
    let mut ranges = device
        .supported_input_configs()?
        .filter(|range| {
            range.channels() == default.channels()
                && (range.min_sample_rate()..=range.max_sample_rate()).contains(&sample_rate)
        })
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| range.sample_format() != default.sample_format());
    ranges
        .into_iter()
        .next()
        .map(|range| range.with_sample_rate(sample_rate))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "The input device cannot record at {}",
                crate::tui::format_sample_rate(sample_rate as f64)
            )
        })
}

/// The human-readable name shown in Settings and used to pick a device.
pub(super) fn device_name(device: &cpal::Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_string())
}

pub(super) fn resolve_output_device(preferred_name: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = preferred_name {
        if let Some(device) = host
            .output_devices()?
            .find(|device| device_name(device).as_deref() == Some(name))
        {
            return Ok(device);
        }
    }

    host.default_output_device()
        .ok_or_else(|| anyhow::anyhow!("No output device available"))
}

pub(super) fn resolve_input_device(preferred_name: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = preferred_name {
        if let Some(device) = host
            .input_devices()?
            .find(|device| device_name(device).as_deref() == Some(name))
        {
            return Ok(device);
        }
    }

    host.default_input_device()
        .ok_or_else(|| anyhow::anyhow!("No input device available"))
}

fn move_default_to_front(devices: &mut Vec<String>, default_name: Option<&str>) {
    let Some(default_name) = default_name else {
        return;
    };

    if let Some(index) = devices.iter().position(|device| device == default_name) {
        if index != 0 {
            let default_device = devices.remove(index);
            devices.insert(0, default_device);
        }
    }
}
