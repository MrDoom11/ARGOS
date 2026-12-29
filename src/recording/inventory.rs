//! One best-effort inventory per session. No shell, WMI, network or vendor SDK.
use super::field;
use std::io::{self, Write};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadFriendlyName};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetTickCount64, RelationProcessorCore,
};
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn string(raw: &[u16]) -> String {
    String::from_utf16_lossy(raw.split(|&x| x == 0).next().unwrap_or_default())
        .trim()
        .into()
}
fn read(root: HKEY, path: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut len = size_of_val(&buf) as u32;
    let ok = unsafe {
        RegGetValueW(
            root,
            wide(path).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    (ok == 0).then(|| string(&buf))
}

fn windows_release() -> (String, String) {
    const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let version = read(HKEY_LOCAL_MACHINE, NT, "DisplayVersion").unwrap_or_else(|| "N/D".into());
    let Some(build) = crate::system::windows_build() else {
        return (version, "N/D".into());
    };
    let family = match read(HKEY_LOCAL_MACHINE, NT, "InstallationType").as_deref() {
        Some("Client") if build >= 22000 => "11 ",
        Some("Client") if build >= 10240 => "10 ",
        _ => "",
    };
    let mut revision = 0u32;
    let mut len = size_of_val(&revision) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(NT).as_ptr(),
            wide("UBR").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut revision).cast(),
            &mut len,
        )
    };
    let full = if status == 0 {
        format!("{build}.{revision}")
    } else {
        build.to_string()
    };
    (format!("{family}{version}"), full)
}

fn cores() -> Option<usize> {
    let mut bytes = 0;
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, null_mut(), &mut bytes) };
    if bytes == 0 || bytes > 8_388_608 {
        return None;
    }
    let mut data = vec![0u64; (bytes as usize).div_ceil(8)];
    if unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    } == 0
    {
        return None;
    }
    let (mut offset, mut count) = (0, 0);
    while offset < bytes as usize {
        let size = (*data.get(offset / 8)? >> 32) as usize;
        if size < 8 || !size.is_multiple_of(8) || size > bytes as usize - offset {
            return None;
        }
        count += 1;
        offset += size;
    }
    Some(count)
}
fn plan() -> Option<String> {
    let mut id = null_mut();
    let mut name = [0u16; 256];
    let mut len = size_of_val(&name) as u32;
    unsafe {
        if PowerGetActiveScheme(null_mut(), &mut id) != 0 || id.is_null() {
            return None;
        }
        let status = PowerReadFriendlyName(
            null_mut(),
            id,
            null(),
            null(),
            name.as_mut_ptr().cast(),
            &mut len,
        );
        LocalFree(id.cast());
        (status == 0).then(|| string(&name))
    }
}
fn drivers() -> Vec<(String, String)> {
    let mut key = null_mut();
    let path =
        wide(r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}");
    let mut found = Vec::new();
    unsafe {
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE,
            &mut key,
        ) != 0
        {
            return found;
        }
        for i in 0..256 {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            if RegEnumKeyExW(
                key,
                i,
                buf.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            ) != 0
            {
                break;
            }
            let sub = string(&buf);
            if let (Some(id), Some(version)) = (
                read(key, &sub, "MatchingDeviceId"),
                read(key, &sub, "DriverVersion"),
            ) {
                found.push((id.to_ascii_uppercase(), version));
            }
        }
        RegCloseKey(key);
    }
    found
}

fn adapters() -> Vec<(u64, String, String, u64)> {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };
    let mut list = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return list;
    };
    let versions = drivers();
    for i in 0..64 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        let Ok(d) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let luid = (d.AdapterLuid.HighPart as u64) << 32 | u64::from(d.AdapterLuid.LowPart);
        let pci = format!(r"PCI\VEN_{:04X}&DEV_{:04X}", d.VendorId, d.DeviceId);
        let mut matches = versions
            .iter()
            .filter(|(id, _)| id.starts_with(&pci))
            .map(|(_, v)| v);
        let version = matches
            .next()
            .filter(|first| matches.all(|v| v == *first))
            .cloned()
            .unwrap_or_else(|| "N/D".into());
        list.push((
            luid,
            string(&d.Description),
            version,
            (d.DedicatedVideoMemory / 1_048_576) as u64,
        ));
    }
    list
}

pub(super) fn write(out: &mut impl Write) -> io::Result<()> {
    let (version, build) = windows_release();
    let elevated = if crate::instance::is_elevated() {
        "sim"
    } else {
        "não"
    };
    let uptime = unsafe { GetTickCount64() } / 1000;
    writeln!(
        out,
        "# ambiente\tWindows\t{}\tbuild {build}\tligado_s={uptime}\televado={elevated}",
        field(&version)
    )?;
    let cpu = crate::system::processor_name().unwrap_or_else(|_| "N/D".into());
    let threads = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    let cores = cores()
        .map(|n| n.to_string())
        .unwrap_or_else(|| "N/D".into());
    writeln!(
        out,
        "# ambiente\tCPU\t{}\tnúcleos={cores}\tlógicos={threads}",
        field(&cpu)
    )?;
    if let Ok(m) = crate::system::memory_usage() {
        writeln!(
            out,
            "# ambiente\tRAM utilizável\t{:.3} GiB",
            m.total as f64 / 1073741824.
        )?;
    }
    writeln!(
        out,
        "# ambiente\tEnergia\t{}",
        field(plan().as_deref().unwrap_or("N/D"))
    )?;
    let gpus = adapters();
    if gpus.is_empty() {
        writeln!(out, "# ambiente\tGPU\tN/D")?;
    }
    for (luid, name, driver, mib) in gpus {
        writeln!(
            out,
            "# ambiente\tGPU\t{luid:016x}\t{}\tdriver={}\tdedicada_MiB={mib}",
            field(&name),
            field(&driver)
        )?;
    }
    for (letters, name) in crate::storage::log_disks() {
        writeln!(out, "# ambiente\tDisco\t{letters}\t{}", field(&name))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn inventory_contains_only_local_hardware_and_os_fields() {
        let mut buf = Vec::new();
        super::write(&mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        println!("{text}");
        assert!(
            text.contains("build ")
                && text.contains("lógicos=")
                && text.contains("Energia")
                && text.contains("GPU")
        );
        assert!(text.lines().all(|s| s.starts_with("# ambiente\t")));
    }
}
