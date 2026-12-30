//! What `vulkaninfo` says about presentation, for a future frame pacer.
//!
//! Every value is a claim by the loader or driver that nothing has exercised. It
//! is kept out of the fingerprint and out of `graphics_hash`, so adding to it
//! invalidates no stored state.

use crate::hw::{ProbeFailure, ProbeStatus};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const EXTENSIONS: [&str; 9] = [
    "VK_KHR_present_id",
    "VK_KHR_present_id2",
    "VK_KHR_present_wait",
    "VK_KHR_present_wait2",
    "VK_KHR_swapchain",
    "VK_KHR_swapchain_maintenance1",
    "VK_EXT_swapchain_maintenance1",
    "VK_NV_low_latency2",
    "VK_AMD_anti_lag",
];
const FEATURES: [&str; 6] = [
    "presentId",
    "presentId2",
    "presentWait",
    "presentWait2",
    "swapchainMaintenance1",
    "antiLag",
];
/// Layers that change pacing. Listed means installed, not enabled.
const LAYERS: [&str; 2] = [
    "VK_LAYER_KORTHOS_low_latency",
    "VK_LAYER_FROG_gamescope_wsi",
];
const MAX_ENTRIES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    ReportedUnverified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Surface {
    pub surface_type: String,
    pub present_modes: Vec<String>,
    pub min_image_count: Option<u32>,
    /// Zero means the surface sets no limit.
    pub max_image_count: Option<u32>,
    pub present_id2: Option<bool>,
    pub present_wait2: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DevicePresentation {
    /// The report's `GPU<n>` index.
    pub gpu: u16,
    pub vendor_id: Option<u16>,
    pub device_id: Option<u16>,
    /// Watched extensions. `None` when the report lists no extensions.
    pub extensions: Option<BTreeSet<String>>,
    pub features: BTreeMap<String, bool>,
    pub surfaces: Vec<Surface>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Presentation {
    pub schema: u16,
    pub verification: Verification,
    pub status: ProbeStatus,
    pub layers: Vec<String>,
    pub devices: Vec<DevicePresentation>,
}

#[derive(Clone, Copy)]
enum Section {
    Other,
    Surface(u16),
    Device(u16),
}

impl Presentation {
    fn new(status: ProbeStatus) -> Self {
        Self {
            schema: 1,
            verification: Verification::ReportedUnverified,
            status,
            layers: Vec::new(),
            devices: Vec::new(),
        }
    }

    pub fn not_run() -> Self {
        Self::new(ProbeStatus::NotRun)
    }

    pub fn from_report(report: &Result<String, ProbeFailure>) -> Self {
        match report {
            Ok(text) => parse(text),
            Err(failure) => Self::new((*failure).into()),
        }
    }

    fn device(&mut self, gpu: u16) -> Option<&mut DevicePresentation> {
        if let Some(index) = self.devices.iter().position(|device| device.gpu == gpu) {
            return self.devices.get_mut(index);
        }
        if self.devices.len() == MAX_ENTRIES {
            return None;
        }
        self.devices.push(DevicePresentation {
            gpu,
            ..DevicePresentation::default()
        });
        self.devices.last_mut()
    }
}

fn parse(report: &str) -> Presentation {
    let mut found = Presentation::new(ProbeStatus::Unparsed);
    let mut layers = BTreeSet::new();
    let mut section = Section::Other;
    for line in report.lines() {
        let text = line.trim();
        let first = text.split_whitespace().next().unwrap_or_default();
        if LAYERS.iter().any(|layer| first.starts_with(layer)) && first.len() <= 128 {
            layers.insert(first.to_owned());
        }
        if let Some(gpu) = line
            .strip_prefix("GPU")
            .and_then(|rest| rest.strip_suffix(':'))
            .and_then(|index| index.parse().ok())
        {
            found.device(gpu);
            section = Section::Device(gpu);
        } else if let Some(rest) = line.strip_prefix("GPU id : ") {
            // Surface blocks open with `GPU id : N (name) [VK_KHR_x_surface]:`.
            let gpu = rest.split_whitespace().next().and_then(|n| n.parse().ok());
            let surface_type = rest
                .rsplit_once('[')
                .and_then(|(_, tail)| tail.split_once(']'))
                .map(|(name, _)| name);
            section = Section::Other;
            if let Some((gpu, surface_type)) = gpu.zip(surface_type) {
                if let Some(device) = found.device(gpu) {
                    if device.surfaces.len() < MAX_ENTRIES {
                        device.surfaces.push(Surface {
                            surface_type: surface_type.to_owned(),
                            present_modes: Vec::new(),
                            min_image_count: None,
                            max_image_count: None,
                            present_id2: None,
                            present_wait2: None,
                        });
                        section = Section::Surface(gpu);
                    }
                }
            }
        } else {
            match section {
                Section::Other => {}
                Section::Surface(gpu) => {
                    let surface = found
                        .device(gpu)
                        .and_then(|device| device.surfaces.last_mut());
                    if let Some(surface) = surface {
                        surface_line(surface, text);
                    }
                }
                Section::Device(gpu) => {
                    if let Some(device) = found.device(gpu) {
                        device_line(device, text, first);
                    }
                }
            }
        }
    }
    found.layers = layers.into_iter().take(MAX_ENTRIES).collect();
    found.devices.sort_by_key(|device| device.gpu);
    if !found.devices.is_empty() {
        found.status = ProbeStatus::Probed;
    }
    found
}

fn surface_line(surface: &mut Surface, text: &str) {
    // Bare names are the surface's modes; per-mode repeats end in a colon.
    if text.starts_with("PRESENT_MODE_") && text.ends_with("_KHR") {
        let mode = text.to_owned();
        if surface.present_modes.len() < MAX_ENTRIES && !surface.present_modes.contains(&mode) {
            surface.present_modes.push(mode);
        }
    } else if let Some((key, value)) = text.split_once('=') {
        let value = value.trim();
        let slot = match key.trim() {
            "minImageCount" => &mut surface.min_image_count,
            "maxImageCount" => &mut surface.max_image_count,
            "presentId2Supported" => {
                surface.present_id2 = value.parse().ok();
                return;
            }
            "presentWait2Supported" => {
                surface.present_wait2 = value.parse().ok();
                return;
            }
            _ => return,
        };
        // The first counts are the surface's; later ones are per present mode.
        *slot = slot.or_else(|| value.parse().ok());
    }
}

fn device_line(device: &mut DevicePresentation, text: &str, first: &str) {
    if text.starts_with("Device Extensions:") {
        device.extensions.get_or_insert_with(BTreeSet::new);
    } else if EXTENSIONS.contains(&first) && text.contains("extension revision") {
        if let Some(extensions) = &mut device.extensions {
            extensions.insert(first.to_owned());
        }
    } else if let Some((key, value)) = text.split_once('=') {
        let (key, value) = (key.trim(), value.trim());
        let id = || u16::from_str_radix(value.strip_prefix("0x")?, 16).ok();
        match key {
            "vendorID" => device.vendor_id = device.vendor_id.or_else(id),
            "deviceID" => device.device_id = device.device_id.or_else(id),
            _ if FEATURES.contains(&key) => {
                if let Ok(value) = value.parse() {
                    device.features.entry(key.to_owned()).or_insert(value);
                }
            }
            _ => {}
        }
    }
}
