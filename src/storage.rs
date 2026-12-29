use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DISK_SPACE_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetDiskSpaceInformationW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    GetVolumeNameForVolumeMountPointW, OPEN_EXISTING,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    GetThreadErrorMode, SEM_FAILCRITICALERRORS, SetThreadErrorMode,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE_OFF,
};
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};

pub(crate) const READ: u8 = 1;
pub(crate) const WRITE: u8 = 1 << 1;
pub(crate) const ACTIVE: u8 = 1 << 2;
pub(crate) const SPACE: u8 = 1 << 3;
pub(crate) const READ_LATENCY: u8 = 1 << 4;
pub(crate) const WRITE_LATENCY: u8 = 1 << 5;
const PERFORMANCE: u8 = READ | WRITE | ACTIVE | READ_LATENCY | WRITE_LATENCY;
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Volume {
    pub(crate) id: String,
    pub(crate) label: String,
    root: Vec<u16>,
    name: String,
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(position, byte)| {
            if matches!(position, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

pub(crate) fn volumes(previous: &[Volume]) -> io::Result<Vec<Volume>> {
    let _error_mode = CriticalErrorMode::suppress();
    let drives = unsafe { GetLogicalDrives() };
    if drives == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut volumes = Vec::<Volume>::new();
    for letter in b'A'..=b'Z' {
        if drives & (1 << (letter - b'A')) == 0 {
            continue;
        }
        let letter_root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
        let drive_type = unsafe { GetDriveTypeW(letter_root.as_ptr()) };
        if !matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE) {
            continue;
        }
        let mut guid = [0; 50];
        if unsafe {
            GetVolumeNameForVolumeMountPointW(
                letter_root.as_ptr(),
                guid.as_mut_ptr(),
                guid.len() as u32,
            )
        } == 0
        {
            continue;
        }
        let path = wide_string(&guid).to_ascii_lowercase();
        let Some(id) = path
            .strip_prefix(r"\\?\volume{")
            .and_then(|path| path.strip_suffix("}\\"))
            .filter(|id| valid_id(id))
        else {
            continue;
        };
        if volumes.iter().any(|volume| volume.id == id) {
            continue;
        }
        let root = path.encode_utf16().chain([0]).collect::<Vec<_>>();
        // Only query the filesystem for a newly seen volume. Regular inventory
        // checks do not need to wake a disk just to read its label again.
        let name = previous
            .iter()
            .find(|volume| volume.id == id)
            .map_or_else(|| volume_name(&root), |volume| volume.name.clone());
        let mut label = format!("{}:", char::from(letter));
        if !name.is_empty() {
            label.push(' ');
            label.push_str(&name);
        }
        volumes.push(Volume {
            id: id.to_owned(),
            label,
            root,
            name,
        });
    }
    Ok(volumes)
}

fn wide_string(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&code| code == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn volume_name(root: &[u16]) -> String {
    let mut buffer = [0; 261];
    let success = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    };
    if success == 0 {
        return String::new();
    }
    wide_string(&buffer).trim().to_owned()
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Sample {
    pub(crate) read_bytes_per_sec: Option<f64>,
    pub(crate) write_bytes_per_sec: Option<f64>,
    pub(crate) read_ms: Option<f64>,
    pub(crate) write_ms: Option<f64>,
    pub(crate) active_percent: Option<f64>,
    pub(crate) used_percent: Option<f64>,
}

pub(crate) struct Sampler {
    volumes: Vec<VolumeSampler>,
}

impl Sampler {
    pub(crate) fn open(volumes: &[(&Volume, u8)]) -> Self {
        let mut sampler = Self {
            volumes: Vec::new(),
        };
        sampler.set_volumes(volumes);
        sampler
    }

    pub(crate) fn set_volumes(&mut self, volumes: &[(&Volume, u8)]) {
        let mut previous = std::mem::take(&mut self.volumes);
        self.volumes = volumes
            .iter()
            .map(|&(volume, mask)| {
                let mut sampler = previous
                    .iter()
                    .position(|sampler| sampler.id == volume.id)
                    .map_or_else(
                        || VolumeSampler::new(volume),
                        |index| previous.swap_remove(index),
                    );
                sampler.set_mask(mask);
                sampler
            })
            .collect();
    }

    pub(crate) fn sample(&mut self) -> Vec<Sample> {
        let _error_mode = CriticalErrorMode::suppress();
        self.volumes.iter_mut().map(VolumeSampler::sample).collect()
    }
}

struct VolumeSampler {
    id: String,
    root: Vec<u16>,
    device_path: Vec<u16>,
    mask: u8,
    source: Option<Device>,
    previous: Option<Counters>,
    retry_at: Option<Instant>,
}

impl VolumeSampler {
    fn new(volume: &Volume) -> Self {
        let mut device_path = volume.root.clone();
        // Leave the volume GUID path's trailing backslash on the filesystem
        // root only. CreateFileW opens the actual volume without it.
        let backslash = device_path.len() - 2;
        device_path[backslash] = 0;
        Self {
            id: volume.id.clone(),
            root: volume.root.clone(),
            device_path,
            mask: 0,
            source: None,
            previous: None,
            retry_at: None,
        }
    }

    fn set_mask(&mut self, mask: u8) {
        if mask & PERFORMANCE == 0 {
            self.release_source();
            self.previous = None;
            self.retry_at = None;
        }
        self.mask = mask;
    }

    fn sample(&mut self) -> Sample {
        let now = Instant::now();
        let mut sample = Sample::default();
        if self.mask & PERFORMANCE != 0 && self.retry_at.is_none_or(|at| now >= at) {
            let current = self.read_counters();
            match (self.previous, current) {
                (Some(previous), Some(current)) => sample = current.since(previous, self.mask),
                (_, None) => self.retry_at = Some(now + RETRY_INTERVAL),
                (None, Some(_)) => {}
            }
            self.previous = current;
        }
        if self.mask & SPACE != 0 {
            sample.used_percent = used_percent(&self.root);
        }
        sample
    }

    fn read_counters(&mut self) -> Option<Counters> {
        // Close the volume handle after each query so it does not obstruct
        // ejecting removable drives between samples.
        let handle = open_volume(&self.device_path)?;
        let mut data = DISK_PERFORMANCE::default();
        let mut returned = 0;
        let size = size_of::<DISK_PERFORMANCE>() as u32;
        let success = unsafe {
            DeviceIoControl(
                handle.as_raw_handle(),
                IOCTL_DISK_PERFORMANCE,
                null(),
                0,
                (&mut data as *mut DISK_PERFORMANCE).cast(),
                size,
                &mut returned,
                null_mut(),
            )
        };
        let captured = Instant::now();
        if success == 0 {
            return None;
        }
        let Some(current) = (returned >= size)
            .then(|| Counters::from_raw(data, captured))
            .flatten()
        else {
            release_performance(&handle);
            return None;
        };
        // Every successful query requests collection in the driver. Retain
        // one reference for the interval and balance the additional requests.
        if self.source == Some(current.device) {
            release_performance(&handle);
        } else {
            self.source = Some(current.device);
        }
        Some(current)
    }

    fn release_source(&mut self) {
        if self.source.take().is_some() {
            let _error_mode = CriticalErrorMode::suppress();
            if let Some(handle) = open_volume(&self.device_path) {
                release_performance(&handle);
            }
        }
    }
}

impl Drop for VolumeSampler {
    fn drop(&mut self) {
        self.release_source();
    }
}

/// Resolve the physical device(s) behind each local drive. Do not collect serial
/// numbers, volume GUIDs or user-defined labels in the inventory.
pub(crate) fn log_disks() -> Vec<(String, String)> {
    use windows_sys::Win32::Storage::FileSystem::IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS;
    use windows_sys::Win32::System::Ioctl::{DISK_EXTENT, VOLUME_DISK_EXTENTS};
    let _mode = CriticalErrorMode::suppress();
    let drives = unsafe { GetLogicalDrives() };
    let mut disks = std::collections::BTreeMap::new();
    let mut unknown = Vec::new();
    for i in 0..26 {
        if drives & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", char::from(b'A' + i));
        let drive: Vec<_> = format!("{letter}\\").encode_utf16().chain([0]).collect();
        if !matches!(
            unsafe { GetDriveTypeW(drive.as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE
        ) {
            continue;
        }
        let path: Vec<_> = format!(r"\\.\{letter}").encode_utf16().chain([0]).collect();
        let mut buf = [0u64; 512];
        let mut bytes = 0;
        let start = std::mem::offset_of!(VOLUME_DISK_EXTENTS, Extents);
        let count = if let Some(h) = open_volume(&path)
            && unsafe {
                DeviceIoControl(
                    h.as_raw_handle(),
                    IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                    null(),
                    0,
                    buf.as_mut_ptr().cast(),
                    size_of_val(&buf) as u32,
                    &mut bytes,
                    null_mut(),
                )
            } != 0
            && bytes as usize >= start
        {
            let count = buf[0] as u32 as usize;
            if count <= (bytes as usize - start) / size_of::<DISK_EXTENT>() {
                count
            } else {
                0
            }
        } else {
            0
        };
        if count == 0 {
            unknown.push((letter, "dispositivo físico indisponível".to_string()));
            continue;
        }
        for index in 0..count {
            // DiskNumber is the first DWORD of each DISK_EXTENT.
            let offset = start + index * size_of::<DISK_EXTENT>();
            let disk = unsafe {
                buf.as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<u32>()
                    .read_unaligned()
            };
            let volumes = disks.entry(disk).or_insert_with(Vec::new);
            if !volumes.contains(&letter) {
                volumes.push(letter.clone());
            }
        }
    }
    for (disk, volumes) in disks {
        let model = drive_model(&format!(r"\\.\PhysicalDrive{disk}"))
            .or_else(|| drive_model(&format!(r"\\.\{}", volumes[0])))
            .unwrap_or_else(|| "modelo indisponível".into());
        unknown.push((volumes.join(", "), format!("PhysicalDrive{disk} · {model}")));
    }
    unknown
}

fn drive_model(device: &str) -> Option<String> {
    use windows_sys::Win32::System::Ioctl::{
        IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR as Descriptor,
        STORAGE_PROPERTY_QUERY,
    };
    let path: Vec<_> = device.encode_utf16().chain([0]).collect();
    let handle = open_volume(&path)?;
    let query = STORAGE_PROPERTY_QUERY::default();
    let mut buf = [0u8; 4096];
    let mut bytes = 0;
    if unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of_val(&query) as u32,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut bytes,
            null_mut(),
        )
    } == 0
    {
        return None;
    }
    let data = buf.get(..bytes as usize)?;
    let offset = std::mem::offset_of!(Descriptor, ProductIdOffset);
    let model = u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?) as usize;
    if model < std::mem::offset_of!(Descriptor, RawDeviceProperties) {
        return None;
    }
    let s = data.get(model..)?.split(|b| *b == 0).next()?;
    let name = String::from_utf8_lossy(s).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn open_volume(device_path: &[u16]) -> Option<OwnedHandle> {
    let handle = unsafe {
        CreateFileW(
            device_path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    (handle != INVALID_HANDLE_VALUE).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn release_performance(handle: &OwnedHandle) {
    let mut returned = 0;
    unsafe {
        DeviceIoControl(
            handle.as_raw_handle(),
            IOCTL_DISK_PERFORMANCE_OFF,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Device {
    number: u32,
    manager: [u16; 8],
}

#[derive(Clone, Copy)]
struct Counters {
    device: Device,
    read: u64,
    written: u64,
    read_time: i64,
    write_time: i64,
    reads: u32,
    writes: u32,
    idle: u64,
    captured: Instant,
}

impl Counters {
    fn from_raw(data: DISK_PERFORMANCE, captured: Instant) -> Option<Self> {
        let manager = data
            .StorageManagerName
            .map(|code| u8::try_from(code).unwrap_or_default());
        // A physical device's totals cannot be attributed to this volume.
        if manager.starts_with(b"PARTMGR") || manager.eq_ignore_ascii_case(b"PhysDisk") {
            return None;
        }
        Some(Self {
            device: Device {
                number: data.StorageDeviceNumber,
                manager: data.StorageManagerName,
            },
            read: data.BytesRead.try_into().ok()?,
            written: data.BytesWritten.try_into().ok()?,
            read_time: data.ReadTime,
            write_time: data.WriteTime,
            reads: data.ReadCount,
            writes: data.WriteCount,
            idle: data.IdleTime.try_into().ok()?,
            captured,
        })
    }

    fn since(self, previous: Self, mask: u8) -> Sample {
        // QueryTime is the wall clock, which may change between driver requests.
        let elapsed = self
            .captured
            .duration_since(previous.captured)
            .as_secs_f64();
        if self.device != previous.device || elapsed == 0.0 {
            return Sample::default();
        }
        let elapsed_100ns = elapsed * 10_000_000.0;
        Sample {
            read_bytes_per_sec: self
                .read
                .checked_sub(previous.read)
                .filter(|_| mask & READ != 0)
                .map(|bytes| bytes as f64 / elapsed),
            write_bytes_per_sec: self
                .written
                .checked_sub(previous.written)
                .filter(|_| mask & WRITE != 0)
                .map(|bytes| bytes as f64 / elapsed),
            active_percent: self
                .idle
                .checked_sub(previous.idle)
                .filter(|_| mask & ACTIVE != 0)
                .map(|idle| (100.0 * (1.0 - idle as f64 / elapsed_100ns)).clamp(0.0, 100.0)),
            read_ms: latency(
                mask & READ_LATENCY != 0,
                self.read_time,
                previous.read_time,
                self.reads,
                previous.reads,
            ),
            write_ms: latency(
                mask & WRITE_LATENCY != 0,
                self.write_time,
                previous.write_time,
                self.writes,
                previous.writes,
            ),
            used_percent: None,
        }
    }
}

// DISK_PERFORMANCE accumulates service time in 100 ns units. Idle is not a zero-ms I/O.
fn latency(enabled: bool, ticks: i64, previous: i64, count: u32, prior: u32) -> Option<f64> {
    if !enabled || previous < 0 || ticks < previous || count <= prior {
        return None;
    }
    Some((ticks - previous) as f64 / (count - prior) as f64 / 10_000.0)
}

fn used_percent(root: &[u16]) -> Option<f64> {
    let mut data = DISK_SPACE_INFORMATION::default();
    if unsafe { GetDiskSpaceInformationW(root.as_ptr(), &mut data) } != 0
        || data.ActualTotalAllocationUnits == 0
    {
        return None;
    }
    let used = data
        .ActualTotalAllocationUnits
        .saturating_sub(data.ActualAvailableAllocationUnits);
    Some(100.0 * used as f64 / data.ActualTotalAllocationUnits as f64)
}

struct CriticalErrorMode(Option<u32>);

impl CriticalErrorMode {
    fn suppress() -> Self {
        // A drive may disappear while a filesystem query is in flight.
        let mode = unsafe { GetThreadErrorMode() };
        let mut previous = 0;
        let changed = unsafe { SetThreadErrorMode(mode | SEM_FAILCRITICALERRORS, &mut previous) };
        Self((changed != 0).then_some(previous))
    }
}

impl Drop for CriticalErrorMode {
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            unsafe { SetThreadErrorMode(previous, null_mut()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_latency_requires_completed_io_and_monotonic_counters() {
        assert_eq!(latency(true, 60_000, 10_000, 7, 5), Some(2.5));
        assert_eq!(latency(true, 0, 0, 1, 0), Some(0.0));
        assert_eq!(latency(true, 0, 0, 0, 0), None);
        assert_eq!(latency(true, 5, 6, 8, 6), None);
        assert_eq!(latency(true, 50, 6, 1, 6), None);
        assert_eq!(latency(false, 50, 6, 8, 6), None);
    }

    #[test]
    fn disk_rates_use_monotonic_time_when_the_system_clock_moves_back() {
        let at = Instant::now();
        let before = DISK_PERFORMANCE {
            BytesRead: 2_000,
            BytesWritten: 4_000,
            IdleTime: 2_000_000,
            QueryTime: 60_000_000,
            ..DISK_PERFORMANCE::default()
        };
        let after = DISK_PERFORMANCE {
            BytesRead: 3_000,
            BytesWritten: 6_000,
            IdleTime: 7_000_000,
            QueryTime: 50_000_000,
            ..before
        };
        let previous = Counters::from_raw(before, at).unwrap();
        let current = Counters::from_raw(after, at + Duration::from_secs(1)).unwrap();
        let sample = current.since(previous, PERFORMANCE);
        assert_eq!(sample.read_bytes_per_sec, Some(1_000.0));
        assert_eq!(sample.write_bytes_per_sec, Some(2_000.0));
        assert_eq!(sample.active_percent, Some(50.0));
    }
}
