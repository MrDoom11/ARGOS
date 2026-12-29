use std::collections::HashSet;
use std::rc::Rc;

use crate::adlx::{self, Adlx};
use crate::cli::GpuIndex;
use crate::intel;
use crate::nvml::{self, Nvml};

mod native;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Vendor {
    Nvidia,
    Radeon,
    Intel,
}

impl Vendor {
    pub(crate) const ALL: [Self; 3] = [Self::Nvidia, Self::Radeon, Self::Intel];
}

impl GpuIndex {
    pub(crate) fn vendor(self) -> Vendor {
        match self {
            Self::Nvidia(_) => Vendor::Nvidia,
            Self::Radeon(_) => Vendor::Radeon,
            Self::Intel(_) => Vendor::Intel,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Selection {
    #[default]
    Auto,
    Index(GpuIndex),
    Device(String),
}

impl Selection {
    pub(crate) fn vendor(&self) -> Option<Vendor> {
        match self {
            Self::Index(index) => Some(index.vendor()),
            Self::Device(id) if id.starts_with("nvidia:") => Some(Vendor::Nvidia),
            Self::Device(id) if id.starts_with("radeon:") => Some(Vendor::Radeon),
            Self::Device(id) if id.starts_with("intel:") => Some(Vendor::Intel),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct GpuInfo {
    pub(crate) index: GpuIndex,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) short_name: String,
    pub(crate) persistent: bool,
    reported_id: Option<String>,
    // A menu selection may predate the first driver query and use the PnP ID.
    pub(crate) system_id: Option<String>,
    pub(crate) video_support: [bool; 3],
}

impl GpuInfo {
    fn new(index: GpuIndex, name: String, reported_id: Option<String>) -> Self {
        let reported_id = reported_id.filter(|id| !id.trim().is_empty());
        let persistent = reported_id.is_some();
        let id = match reported_id.as_deref() {
            Some(id) => device_id(index, id),
            None => session_id(index),
        };
        Self {
            index,
            id,
            name,
            short_name: index_label(index),
            persistent,
            reported_id,
            system_id: None,
            video_support: [false; 3],
        }
    }

    pub(crate) fn label(&self) -> String {
        format!("{} · {}", self.short_name, self.name)
    }

    pub(crate) fn selection(&self) -> Selection {
        if self.persistent {
            Selection::Device(self.id.clone())
        } else {
            Selection::Index(self.index)
        }
    }

    pub(crate) fn matches_selection(&self, selection: &Selection) -> bool {
        match selection {
            Selection::Auto => false,
            Selection::Index(index) => *index == self.index,
            Selection::Device(id) => self.matches_id(id),
        }
    }

    pub(crate) fn matches_id(&self, id: &str) -> bool {
        self.id == id || self.system_id.as_deref() == Some(id)
    }

    fn verify_identity(&self, current_id: Option<&str>) -> Result<(), String> {
        if self
            .reported_id
            .as_deref()
            .is_some_and(|expected_id| current_id != Some(expected_id))
        {
            return Err(format!(
                "a identidade da GPU {} mudou após a detecção",
                index_label(self.index)
            ));
        }
        Ok(())
    }
}

fn device_id(index: GpuIndex, id: &str) -> String {
    match index {
        GpuIndex::Nvidia(_) => format!("nvidia:{id}"),
        GpuIndex::Radeon(_) => format!("radeon:{id}"),
        GpuIndex::Intel(_) => format!("intel:{id}"),
    }
}

fn index_label(index: GpuIndex) -> String {
    match index {
        GpuIndex::Nvidia(index) => format!("NVIDIA {index}"),
        GpuIndex::Radeon(index) => format!("Radeon {index}"),
        GpuIndex::Intel(index) => format!("Intel {index}"),
    }
}

fn session_id(index: GpuIndex) -> String {
    match index {
        GpuIndex::Nvidia(index) => format!("nvidia-session:{index}"),
        GpuIndex::Radeon(index) => format!("radeon-session:{index}"),
        GpuIndex::Intel(index) => format!("intel-session:{index}"),
    }
}

fn disambiguate_ids(devices: &mut [GpuInfo]) {
    let mut used_ids = HashSet::new();
    let mut duplicated_ids = HashSet::new();
    for device in devices.iter() {
        if !used_ids.insert(&device.id) {
            duplicated_ids.insert(device.id.clone());
        }
    }
    for device in devices {
        if duplicated_ids.contains(&device.id) {
            device.id = session_id(device.index);
            device.persistent = false;
        }
    }
}

pub(crate) enum Device {
    Nvidia(nvml::Device),
    Radeon(adlx::Device),
    Intel(Box<intel::Sampler>),
}

#[derive(Default)]
pub(crate) struct Inventory {
    nvml: Option<Rc<Nvml>>,
    adlx: Option<Rc<Adlx>>,
    intel: Option<Vec<intel::Adapter>>,
    native: Vec<native::Adapter>,
    devices: Vec<GpuInfo>,
}

impl Inventory {
    pub(crate) fn for_panel() -> Self {
        let mut inventory = Self::default();
        let Some(native) = native::adapters() else {
            // Keep the menu usable if Configuration Manager itself is unavailable.
            for vendor in Vendor::ALL {
                let _ = inventory.activate(vendor);
            }
            inventory.release_unused(&[]);
            return inventory;
        };
        for vendor in Vendor::ALL {
            for (i, adapter) in native.iter().filter(|a| a.vendor == vendor).enumerate() {
                let index = match vendor {
                    Vendor::Nvidia => GpuIndex::Nvidia(i as u32),
                    Vendor::Radeon => GpuIndex::Radeon(i as u32),
                    Vendor::Intel => GpuIndex::Intel(i as u32),
                };
                inventory.devices.push(GpuInfo::new(
                    index,
                    adapter.name.clone(),
                    Some(adapter.pnp.clone()),
                ));
            }
        }
        inventory.native = native;
        inventory
    }

    pub(crate) fn devices(&self) -> &[GpuInfo] {
        &self.devices
    }

    pub(crate) fn remember_video_support(&mut self, index: GpuIndex, support: [bool; 3]) {
        if let Some(info) = self.devices.iter_mut().find(|d| d.index == index) {
            info.video_support = support;
        }
    }

    pub(crate) fn nvml(&self) -> Option<&Nvml> {
        self.nvml.as_deref()
    }

    pub(crate) fn activate(&mut self, vendor: Vendor) -> Result<(), String> {
        let mut devices = Vec::new();
        match vendor {
            Vendor::Nvidia if self.nvml.is_none() => {
                let driver = native::nvml_path(&self.native);
                let nvml = Rc::new(Nvml::load(driver.as_deref()).map_err(|e| e.to_string())?);
                for i in 0..nvml.device_count().map_err(|e| e.to_string())? {
                    if let Ok(device) = nvml.device(i) {
                        let index = GpuIndex::Nvidia(i);
                        let name = device.name().unwrap_or_else(|_| index_label(index));
                        let mut info = GpuInfo::new(index, name, device.uuid());
                        self.bind_native(&mut info, |a| {
                            a.bus
                                .as_deref()
                                .is_some_and(|bus| device.matches_pci_bus(bus))
                        });
                        devices.push(info);
                    }
                }
                self.nvml = Some(nvml);
            }
            Vendor::Radeon if self.adlx.is_none() => {
                let adlx = Rc::new(Adlx::load()?);
                for i in 0..adlx.device_count() {
                    if let Ok(device) = adlx.device(i) {
                        let id = device.persistent_id();
                        let mut info = GpuInfo::new(
                            GpuIndex::Radeon(i),
                            device.name().to_owned(),
                            id.map(str::to_owned),
                        );
                        self.bind_native(&mut info, |a| {
                            id == Some(&a.pnp)
                                || id
                                    .and_then(|s| s.strip_prefix("pci:"))
                                    .is_some_and(|bus| a.bus.as_deref() == Some(bus))
                        });
                        devices.push(info);
                    }
                }
                self.adlx = Some(adlx);
            }
            Vendor::Intel if self.intel.is_none() => {
                let adapters = intel::adapters()?;
                for (i, adapter) in adapters.iter().enumerate() {
                    let mut info = GpuInfo::new(
                        GpuIndex::Intel(i as u32),
                        adapter.name.clone(),
                        adapter.bus.as_ref().map(|bus| format!("pci:{bus}")),
                    );
                    self.bind_native(&mut info, |a| a.bus.is_some() && a.bus == adapter.bus);
                    devices.push(info);
                }
                self.intel = Some(adapters);
            }
            _ => return Ok(()),
        }
        if devices.is_empty() && self.devices.iter().any(|d| d.index.vendor() == vendor) {
            // Keep native entries in the picker when a driver cannot open any device.
            match vendor {
                Vendor::Nvidia => self.nvml = None,
                Vendor::Radeon => self.adlx = None,
                Vendor::Intel => self.intel = None,
            }
            return Err("o driver não retornou nenhuma GPU acessível".into());
        }
        // Some older drivers expose no bus query. A single, identically named
        // adapter is unambiguous. Never infer an association from list position.
        if let [device] = devices.as_mut_slice()
            && device.system_id.is_none()
        {
            let mut adapters = self.native.iter().filter(|a| a.vendor == vendor);
            if let Some(adapter) = adapters.next()
                && adapters.next().is_none()
                && adapter.name.eq_ignore_ascii_case(&device.name)
            {
                bind_system_id(device, adapter);
            }
        }
        disambiguate_ids(&mut devices);
        self.devices.retain(|d| d.index.vendor() != vendor);
        self.devices.extend(devices);
        self.devices.sort_by_key(|d| d.index.vendor() as u8);
        Ok(())
    }

    fn bind_native(&self, info: &mut GpuInfo, matches: impl Fn(&native::Adapter) -> bool) {
        // Windows and the vendor can enumerate identical cards in different orders.
        let mut candidates = self
            .native
            .iter()
            .filter(|a| a.vendor == info.index.vendor() && matches(a));
        if let Some(adapter) = candidates.next()
            && candidates.next().is_none()
        {
            bind_system_id(info, adapter);
        }
    }

    pub(crate) fn release_unused(&mut self, active: &[GpuIndex]) {
        if !active.iter().any(|i| i.vendor() == Vendor::Nvidia) {
            self.nvml = None;
        }
        if !active.iter().any(|i| i.vendor() == Vendor::Radeon) {
            self.adlx = None;
        }
        if !active.iter().any(|i| i.vendor() == Vendor::Intel) {
            self.intel = None;
        }
    }

    pub(crate) fn open(&self, index: GpuIndex) -> Result<Device, String> {
        let info = device_at_index(&self.devices, index)?;
        match index {
            GpuIndex::Nvidia(index) => {
                let device = self
                    .nvml
                    .as_ref()
                    .ok_or("NVML inativa")?
                    .device(index)
                    .map_err(|error| error.to_string())?;
                info.verify_identity(device.uuid().as_deref())?;
                Ok(Device::Nvidia(device))
            }
            GpuIndex::Radeon(index) => {
                let device = self.adlx.as_ref().ok_or("ADLX inativa")?.device(index)?;
                info.verify_identity(device.persistent_id())?;
                Ok(Device::Radeon(device))
            }
            GpuIndex::Intel(index) => {
                let adapter = self
                    .intel
                    .as_ref()
                    .and_then(|list| list.get(index as usize))
                    .ok_or("adaptador Intel indisponível")?;
                Ok(Device::Intel(Box::new(adapter.open()?)))
            }
        }
    }

    pub(crate) fn resolve(&self, choice: &Selection) -> Result<Option<&GpuInfo>, String> {
        resolve_device(&self.devices, choice)
    }
}

fn bind_system_id(info: &mut GpuInfo, adapter: &native::Adapter) {
    let alias = device_id(info.index, &adapter.pnp);
    if !info.persistent {
        info.id = alias;
        info.persistent = true;
    } else if alias != info.id {
        info.system_id = Some(alias);
    }
}

fn device_at_index(devices: &[GpuInfo], index: GpuIndex) -> Result<&GpuInfo, String> {
    devices
        .iter()
        .find(|device| device.index == index)
        .ok_or_else(|| format!("GPU {} indisponível", index_label(index)))
}

fn resolve_device<'a>(
    devices: &'a [GpuInfo],
    choice: &Selection,
) -> Result<Option<&'a GpuInfo>, String> {
    match choice {
        Selection::Auto => Ok(devices
            .iter()
            .find(|device| device.index == GpuIndex::Nvidia(0))
            .or_else(|| {
                devices
                    .iter()
                    .find(|device| matches!(device.index, GpuIndex::Nvidia(_)))
            })
            .or_else(|| devices.first())),
        Selection::Index(index) => device_at_index(devices, *index).map(Some),
        Selection::Device(id) => devices
            .iter()
            .find(|device| device.persistent && device.matches_id(id))
            .map(Some)
            .ok_or_else(|| format!("GPU selecionada indisponível ({id})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(index: GpuIndex, id: &str) -> GpuInfo {
        GpuInfo::new(index, "Modelo de GPU".to_owned(), Some(id.to_owned()))
    }

    #[test]
    fn auto_prefers_nvidia_zero_and_falls_back_to_available_devices() {
        let devices = [
            gpu(GpuIndex::Radeon(0), "rd"),
            gpu(GpuIndex::Nvidia(1), "nv1"),
            gpu(GpuIndex::Nvidia(0), "nv0"),
        ];
        for (device_count, index) in [
            (3, Some(GpuIndex::Nvidia(0))),
            (2, Some(GpuIndex::Nvidia(1))),
            (1, Some(GpuIndex::Radeon(0))),
            (0, None),
        ] {
            let device = resolve_device(&devices[..device_count], &Selection::Auto).unwrap();
            assert_eq!(device.map(|device| device.index), index);
        }
    }

    #[test]
    fn explicit_choices_match_the_selected_vendor_or_id() {
        let devices = [
            gpu(GpuIndex::Nvidia(0), "nv"),
            gpu(GpuIndex::Radeon(0), "rd"),
        ];
        for choice in [
            Selection::Index(GpuIndex::Radeon(0)),
            Selection::Device(devices[1].id.clone()),
        ] {
            assert_eq!(
                resolve_device(&devices, &choice).unwrap().unwrap().index,
                GpuIndex::Radeon(0),
            );
        }
        for choice in [
            Selection::Index(GpuIndex::Nvidia(1)),
            Selection::Device("radeon:removed".to_owned()),
        ] {
            assert!(resolve_device(&devices, &choice).is_err());
        }
    }

    #[test]
    fn pnp_choice_tracks_physical_identity_even_if_vendor_order_changes() {
        let mut a = gpu(GpuIndex::Nvidia(1), "GPU-123");
        let mut b = gpu(GpuIndex::Nvidia(0), "GPU-456");
        a.system_id = Some("nvidia:pnp:slot-a".into());
        b.system_id = Some("nvidia:pnp:slot-b".into());
        let devices = [b, a];
        for id in ["nvidia:pnp:slot-a", "nvidia:GPU-123"] {
            let choice = Selection::Device(id.into());
            assert_eq!(choice.vendor(), Some(Vendor::Nvidia));
            let detected = resolve_device(&devices, &choice).unwrap().unwrap();
            assert_eq!(detected.index, GpuIndex::Nvidia(1));
            assert!(detected.matches_selection(&choice));
            assert!(detected.verify_identity(Some("GPU-456")).is_err());
        }
        assert!(resolve_device(&devices, &Selection::Device("nvidia:pnp:removed".into())).is_err());
    }

    #[test]
    fn identical_models_have_distinct_labels_and_ids() {
        let mut devices = [
            gpu(GpuIndex::Radeon(0), "rd0"),
            gpu(GpuIndex::Radeon(1), "rd1"),
        ];
        assert_eq!(devices[0].name, devices[1].name);
        assert_ne!(devices[0].label(), devices[1].label());
        assert_ne!(devices[0].id, devices[1].id);

        devices[1] = gpu(GpuIndex::Radeon(1), "rd0");
        disambiguate_ids(&mut devices);
        assert_ne!(devices[0].id, devices[1].id);
        for device in &devices {
            assert!(!device.persistent);
            assert!(resolve_device(&devices, &Selection::Device(device.id.clone())).is_err());
            assert!(device.verify_identity(Some("rd0")).is_ok());
            assert!(device.verify_identity(Some("changed")).is_err());
        }
    }

    #[test]
    fn verifies_reported_identity_and_allows_unidentified_devices_for_the_session() {
        let identified = gpu(GpuIndex::Nvidia(0), "expected");
        assert!(identified.verify_identity(Some("expected")).is_ok());
        assert!(identified.verify_identity(Some("changed")).is_err());
        assert!(identified.verify_identity(None).is_err());

        let unidentified = GpuInfo::new(GpuIndex::Nvidia(0), "Modelo de GPU".to_owned(), None);
        assert!(unidentified.verify_identity(None).is_ok());
    }
}
