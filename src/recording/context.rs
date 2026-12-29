//! Resolve relationships once per process lifetime on the writer thread.
//! Optional diagnostics never persist the raw command or arbitrary arguments.
use super::{Process, field};
use std::collections::HashMap;
use std::ptr::null;
use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_MORE_DATA, FILETIME, HANDLE, SYSTEMTIME, UNICODE_STRING,
};
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;

#[derive(Default)]
pub(super) struct Context {
    pub details: bool,
    pub active: HashMap<u32, String>,
    services: Option<HashMap<u32, String>>,
    last: Option<u64>,
}

impl Context {
    pub fn refresh(&mut self, ms: u64, new_process: bool) -> bool {
        if self
            .last
            .is_some_and(|t| ms.saturating_sub(t) < if new_process { 1000 } else { 5000 })
        {
            return false;
        }
        self.last = Some(ms);
        let snapshot = services();
        if snapshot.is_none() && self.services.is_some() {
            return false;
        }
        self.services = snapshot;
        true
    }
    pub fn hosted(&self, pid: u32) -> &str {
        self.services
            .as_ref()
            .map_or("?", |map| map.get(&pid).map_or("-", String::as_str))
    }
    pub fn exit(&mut self, pid: u32) {
        self.active.remove(&pid);
        if let Some(services) = self.services.as_mut() {
            services.remove(&pid);
        }
    }
    pub fn start(&mut self, pid: u32, row: &Process, rows: &HashMap<u32, Process>) {
        let parent = rows
            .get(&row.parent)
            .filter(|p| row.parent != pid && p.born != 0 && p.born <= row.born)
            .map_or("?", |p| p.name.as_str());
        let services = self.hosted(pid);
        let mut info = format!(
            "{}\t{}\t{}\t{services}",
            row.parent,
            field(parent),
            birth(row.born)
        );
        if self.details {
            let (path, flags) = details(pid, row.born).unwrap_or_else(|| ("?".into(), "?".into()));
            info.push_str(&format!("\t{}\t{}", field(&path), flags));
        }
        self.active.insert(pid, info);
    }
    pub fn update(&mut self, pid: u32) -> Option<String> {
        let services = self.hosted(pid);
        let old = self.active.get(&pid)?;
        if old.split('\t').nth(3) == Some(services) {
            return None;
        }
        let updated = old
            .split('\t')
            .enumerate()
            .map(|(i, v)| if i == 3 { services } else { v })
            .collect::<Vec<_>>()
            .join("\t");
        let result = services.to_owned();
        self.active.insert(pid, updated);
        Some(result)
    }
}

fn birth(born: u64) -> String {
    let ft = FILETIME {
        dwLowDateTime: born as u32,
        dwHighDateTime: (born >> 32) as u32,
    };
    let mut time = SYSTEMTIME::default();
    if born == 0 || unsafe { FileTimeToSystemTime(&ft, &mut time) } == 0 {
        return "?".into();
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}

fn services() -> Option<HashMap<u32, String>> {
    let scm = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ENUMERATE_SERVICE) };
    if scm.is_null() {
        return None;
    }
    let result = enumerate(scm);
    unsafe {
        CloseServiceHandle(scm);
    }
    result
}
fn enumerate(scm: SC_HANDLE) -> Option<HashMap<u32, String>> {
    let mut data = vec![0u64; 16384];
    let mut resume = 0;
    let mut names: HashMap<u32, Vec<String>> = HashMap::new();
    for _ in 0..32 {
        let (mut needed, mut count) = (0, 0);
        let bytes = size_of_val(data.as_slice());
        let ok = unsafe {
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                data.as_mut_ptr().cast(),
                bytes as u32,
                &mut needed,
                &mut count,
                &mut resume,
                null(),
            )
        };
        if ok == 0
            && (std::io::Error::last_os_error().raw_os_error() != Some(ERROR_MORE_DATA as i32)
                || count == 0)
        {
            return None;
        }
        if count as usize > bytes / size_of::<ENUM_SERVICE_STATUS_PROCESSW>() {
            return None;
        }
        // Both records and UTF-16 names are owned by the same aligned buffer.
        let rows = unsafe {
            std::slice::from_raw_parts(
                data.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(),
                count as usize,
            )
        };
        for row in rows {
            let pid = row.ServiceStatusProcess.dwProcessId;
            if pid == 0 {
                continue;
            }
            let offset = row.lpServiceName.addr().checked_sub(data.as_ptr().addr())?;
            if offset >= bytes || !offset.is_multiple_of(2) {
                return None;
            }
            let raw = unsafe {
                std::slice::from_raw_parts(
                    data.as_ptr().cast::<u16>().add(offset / 2),
                    (bytes - offset) / 2,
                )
            };
            let name = String::from_utf16_lossy(&raw[..raw.iter().position(|&x| x == 0)?]);
            names
                .entry(pid)
                .or_default()
                .push(field(&name).into_owned());
        }
        if ok != 0 {
            return Some(
                names
                    .into_iter()
                    .map(|(pid, mut items)| {
                        items.sort();
                        (pid, items.join(","))
                    })
                    .collect(),
            );
        }
    }
    None
}

fn details(pid: u32, born: u64) -> Option<(String, String)> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let result = read_details(h, born);
    unsafe {
        CloseHandle(h);
    }
    result
}
fn read_details(h: HANDLE, born: u64) -> Option<(String, String)> {
    let mut times = [FILETIME::default(); 4];
    if unsafe {
        GetProcessTimes(
            h,
            &mut times[0],
            &mut times[1],
            &mut times[2],
            &mut times[3],
        )
    } == 0
        || (u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime)) != born
    {
        return None;
    }
    let mut buf = [0u16; 2048];
    let mut size = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut size) } == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..size as usize]);
    let path = if let Ok(home) = std::env::var("USERPROFILE")
        && !home.is_empty()
        && path
            .get(..home.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(&home))
    {
        format!("%USERPROFILE%{}", &path[home.len()..])
    } else {
        path
    };
    Some((path, flags(h).unwrap_or_else(|| "?".into())))
}
fn flags(h: HANDLE) -> Option<String> {
    let mut data = vec![0u64; 1024];
    let mut bytes = 0;
    if unsafe {
        NtQueryInformationProcess(
            h,
            ProcessCommandLineInformation,
            data.as_mut_ptr().cast(),
            size_of_val(data.as_slice()) as u32,
            &mut bytes,
        )
    } != 0
        || (bytes as usize) < size_of::<UNICODE_STRING>()
    {
        return None;
    }
    let desc = unsafe { data.as_ptr().cast::<UNICODE_STRING>().read_unaligned() };
    let offset = desc.Buffer.addr().checked_sub(data.as_ptr().addr())?;
    let len = usize::from(desc.Length);
    if !offset.is_multiple_of(2)
        || !len.is_multiple_of(2)
        || offset.checked_add(len)? > (bytes as usize).min(size_of_val(data.as_slice()))
    {
        return None;
    }
    let raw =
        unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u16>().add(offset / 2), len / 2) };
    Some(safe_flags(&String::from_utf16_lossy(raw)))
}
fn safe_flags(command: &str) -> String {
    const ALLOWED: [&str; 16] = [
        "-k",
        "-s",
        "-p",
        "-noprofile",
        "-noninteractive",
        "-file",
        "-command",
        "-embedding",
        "/background",
        "/quiet",
        "/silent",
        "/s",
        "/c",
        "--headless",
        "--no-startup-window",
        "--disable-gpu",
    ];
    let mut result = Vec::new();
    for part in command.split_ascii_whitespace().skip(1) {
        if let Some(&known) = ALLOWED.iter().find(|flag| flag.eq_ignore_ascii_case(part))
            && !result.contains(&known)
        {
            result.push(known);
        }
    }
    if result.is_empty() {
        "-".into()
    } else {
        result.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_switches_leave_the_collector() {
        assert_eq!(
            safe_flags("x.exe -NoProfile -file secret.ps1 -Key secret --url=http://x"),
            "-noprofile -file"
        );
        assert_eq!(safe_flags("x.exe --user=alice --id=42"), "-");
    }
    #[test]
    fn service_changes_keep_details_and_do_not_follow_a_reused_pid() {
        let mut ctx = Context {
            services: Some(HashMap::from([(11, "service".to_owned())])),
            ..Default::default()
        };
        ctx.active.insert(11, "10\tp.exe\t?\t-\tpath\tflags".into());
        assert_eq!(ctx.update(11).as_deref(), Some("service"));
        assert_eq!(ctx.active[&11], "10\tp.exe\t?\tservice\tpath\tflags");
        assert_eq!(ctx.update(11), None);
        ctx.exit(11);
        assert_eq!(ctx.hosted(11), "-");
        assert!(!ctx.active.contains_key(&11));
    }
    #[test]
    fn recycled_parent_is_never_named() {
        let mut ctx = Context::default();
        let mut rows = HashMap::from([(
            1,
            Process {
                name: "parent.exe".into(),
                born: 99,
                ..Default::default()
            },
        )]);
        let child = Process {
            parent: 1,
            born: 42,
            ..Default::default()
        };
        ctx.start(2, &child, &rows);
        assert!(ctx.active[&2].starts_with("1\t?\t"));
        rows.get_mut(&1).unwrap().born = 41;
        ctx.start(2, &child, &rows);
        assert!(ctx.active[&2].starts_with("1\tparent.exe\t"));
    }
}
