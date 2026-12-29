//! Display adapters visible to Windows, without starting either telemetry SDK.
use super::Vendor;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Foundation::MAX_PATH;
use windows_sys::Win32::System::Registry::{
    KEY_QUERY_VALUE, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::core::w;

pub(super) struct Adapter {
    node: u32,
    pub vendor: Vendor,
    pub name: String,
    pub pnp: String,
    pub bus: Option<String>,
}

pub(super) fn adapters() -> Option<Vec<Adapter>> {
    let class = w!("{4d36e968-e325-11ce-bfc1-08002be10318}");
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    // The device list can grow between the size query and the MULTI_SZ read.
    for _ in 0..3 {
        let mut len = 0;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, class, flags) } != CR_SUCCESS {
            return None;
        }
        let mut ids = vec![0u16; len as usize];
        match unsafe { CM_Get_Device_ID_ListW(class, ids.as_mut_ptr(), len, flags) } {
            CR_BUFFER_SMALL => continue,
            CR_SUCCESS => {
                let mut adapters: Vec<_> = ids
                    .split_inclusive(|&c| c == 0)
                    .take_while(|id| id.len() > 1)
                    .filter_map(adapter)
                    .collect();
                adapters.sort_by(|a, b| a.pnp.cmp(&b.pnp));
                return Some(adapters);
            }
            _ => return None,
        }
    }
    None
}

fn adapter(id: &[u16]) -> Option<Adapter> {
    let pnp = String::from_utf16(id.strip_suffix(&[0])?)
        .ok()?
        .to_ascii_uppercase();
    let vendor = if pnp.starts_with(r"PCI\VEN_10DE&") {
        Vendor::Nvidia
    } else if pnp.starts_with(r"PCI\VEN_1002&") {
        Vendor::Radeon
    } else if pnp.starts_with(r"PCI\VEN_8086&") {
        Vendor::Intel
    } else {
        return None;
    };
    let (mut node, mut status, mut problem) = (0, 0, 0);
    // id includes its terminator and remains valid for the lookup.
    unsafe {
        if CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS
            || CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) != CR_SUCCESS
            || status & DN_STARTED == 0
        {
            return None;
        }
    }
    let name = text(node, CM_DRP_FRIENDLYNAME)
        .or_else(|| text(node, CM_DRP_DEVICEDESC))
        .unwrap_or_else(|| match vendor {
            Vendor::Nvidia => "NVIDIA".into(),
            Vendor::Radeon => "AMD Radeon".into(),
            Vendor::Intel => "Intel".into(),
        });
    Some(Adapter {
        node,
        vendor,
        name,
        pnp: format!("pnp:{pnp}"),
        bus: pci_bus(node),
    })
}

// The NVML dispatcher in System32 can keep the driver module mapped after
// nvmlShutdown. Resolve only the package selected by Windows for this device.
pub(super) fn nvml_path(adapters: &[Adapter]) -> Option<PathBuf> {
    let mut paths = adapters
        .iter()
        .filter(|a| a.vendor == Vendor::Nvidia)
        .map(|a| device_library(a.node));
    let path = paths.next()??;
    if paths.any(|other| other.as_ref() != Some(&path)) {
        return None;
    }
    Some(path)
}

fn device_library(node: u32) -> Option<PathBuf> {
    let mut system = [0u16; MAX_PATH as usize];
    let len = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if len == 0 || len >= system.len() {
        return None;
    }
    let system = String::from_utf16(&system[..len]).ok()?;
    let mut key = null_mut();
    let result = unsafe {
        CM_Open_DevNode_Key(
            node,
            KEY_QUERY_VALUE,
            0,
            RegDisposition_OpenExisting,
            &mut key,
            CM_REGISTRY_SOFTWARE,
        )
    };
    if result != CR_SUCCESS {
        return None;
    }
    let mut drivers = [0u16; 2048];
    let mut bytes = size_of_val(&drivers) as u32;
    let status = unsafe {
        let status = RegGetValueW(
            key,
            null(),
            w!("UserModeDriverName"),
            RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ,
            null_mut(),
            drivers.as_mut_ptr().cast(),
            &mut bytes,
        );
        RegCloseKey(key);
        status
    };
    if status != 0 {
        return None;
    }
    let name = String::from_utf16(drivers.split(|&c| c == 0).next()?).ok()?;
    package_library(&system, &name)
}

fn package_library(system: &str, driver: &str) -> Option<PathBuf> {
    // Build a fixed absolute path in the protected driver store. Accept only
    // one NVIDIA package component, never a DLL path from the registry.
    let root = format!(r"{system}\DriverStore\FileRepository\");
    let driver = driver.to_ascii_lowercase();
    let relative = driver.strip_prefix(&root.to_ascii_lowercase())?;
    let (package, file) = relative.split_once('\\')?;
    let (inf, hash) = package.split_once(".inf_amd64_")?;
    if !file.starts_with("nv")
        || !file.ends_with(".dll")
        || file.contains(['\\', '/', ':'])
        || !inf.starts_with("nv")
        || !inf
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        || hash.len() != 16
        || !hash.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    Some(PathBuf::from(root).join(package).join("nvml.dll"))
}

fn text(node: u32, key: u32) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut bytes = size_of_val(&buf) as u32;
    let result = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            node,
            key,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
            0,
        )
    };
    (result == CR_SUCCESS)
        .then(|| String::from_utf16_lossy(buf.split(|&c| c == 0).next().unwrap_or_default()))
        .filter(|s| !s.is_empty())
}

fn number(node: u32, key: u32) -> Option<u32> {
    let mut value = 0u32;
    let mut bytes = size_of::<u32>() as u32;
    let result = unsafe {
        CM_Get_DevNode_Registry_PropertyW(
            node,
            key,
            null_mut(),
            (&raw mut value).cast(),
            &mut bytes,
            0,
        )
    };
    (result == CR_SUCCESS && bytes == 4).then_some(value)
}

fn pci_bus(node: u32) -> Option<String> {
    let bus = number(node, CM_DRP_BUSNUMBER)?;
    let address = number(node, CM_DRP_ADDRESS)?;
    let (device, function) = (address >> 16, address & 0xffff);
    (bus <= 255 && device <= 31 && function <= 7)
        .then(|| format!("{bus:02x}:{device:02x}.{function}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_resolves_the_installed_nvidia_package_in_the_system_driver_store() {
        let system = r"C:\Windows\System32";
        let root = r"C:\Windows\System32\DriverStore\FileRepository";
        let package = "nv_dispi.inf_amd64_0123456789abcdef";
        let driver = format!(r"{root}\{package}\nvldumdx.dll");
        assert_eq!(
            package_library(system, &driver.to_ascii_uppercase()).unwrap(),
            PathBuf::from(root).join(package).join("nvml.dll")
        );
        for invalid in [
            driver.replace(root, r"D:\Other"),
            driver.replace(package, r"..\nv_bad.inf_amd64_0123456789abcdef"),
            driver.replace(package, "nv_dispi.inf_amd64_invalid"),
            driver.replace("nvldumdx.dll", r"nested\nvldumdx.dll"),
            driver.replace("nvldumdx.dll", "other.dll"),
            driver.replace("nv_dispi", "other"),
        ] {
            assert!(package_library(system, &invalid).is_none());
        }
    }
}
