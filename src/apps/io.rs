use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD};
use windows_sys::Win32::System::Diagnostics::Etw::{
    DiskIoGuid, EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_TRACE_FLAG_DISK_IO,
    EVENT_TRACE_FLAG_NETWORK_TCPIP,
};
use windows_sys::core::GUID;

use super::{Applications, Disk, MIB, Network, Ranking, Resource};
use crate::kernel_trace::{Event, Trace, same_provider};

const PERIOD: Duration = Duration::from_secs(1);
const ID: GUID = GUID::from_u128(0xd859b8b1_20a0_46e5_aaa5_83b2c40c7fba);
const NAME: &str = "ARGOS-Apps-d859b8b1-20a0-46e5-aaa5-83b2c40c7fba";

#[derive(Default)]
struct Totals {
    disk_by_thread: HashMap<u32, u64>,
    network_by_pid: HashMap<u32, u64>,
}

pub(super) struct Batch(Totals, f64);

impl Batch {
    pub(super) fn is_empty(&self) -> bool {
        self.0.disk_by_thread.is_empty() && self.0.network_by_pid.is_empty()
    }

    pub(super) fn disk_threads(&self) -> &HashMap<u32, u64> {
        &self.0.disk_by_thread
    }

    pub(super) fn apply(
        self,
        mask: u8,
        apps: &mut Applications,
        mut store: impl FnMut(Resource, Ranking),
    ) {
        for resource in [Disk, Network] {
            if mask & resource.bit() == 0 {
                continue;
            }
            let Self(totals, seconds) = &self;
            let (events, owners, scale) = if resource == Disk {
                (&totals.disk_by_thread, &apps.threads, 1.0 / MIB)
            } else {
                (&totals.network_by_pid, &apps.pids, 8.0 / 1_000_000.0)
            };
            for (key, bytes) in events {
                if let Some(&id) = owners.get(key) {
                    apps.apps[id].usage[resource as usize] += *bytes as f64 * scale / seconds;
                }
            }
            store(resource, apps.rank(resource));
        }
    }
}

#[derive(Default)]
pub(super) struct Sampler {
    mask: u8,
    trace: Option<Trace>,
    totals: Arc<Mutex<Totals>>,
    last: Option<Instant>,
    retry: Option<Instant>,
}

impl Sampler {
    pub(super) fn poll(&mut self, mask: u8, now: Instant) -> Option<Result<Batch, Ranking>> {
        if mask != self.mask {
            *self = Self {
                mask,
                ..Self::default()
            };
        }
        if mask == 0 || self.retry.is_some_and(|until| now < until) {
            return None;
        }
        if self.trace.as_ref().is_some_and(|trace| !trace.is_running()) {
            self.trace = None;
            self.retry = Some(now + Duration::from_secs(5));
            return Some(Err(Ranking::Unavailable));
        }
        if self.trace.is_none() {
            self.totals = Arc::default();
            let counts = self.totals.clone();
            let mut flags = 0;
            if mask & Disk.bit() != 0 {
                flags |= EVENT_TRACE_FLAG_DISK_IO;
            }
            if mask & Network.bit() != 0 {
                flags |= EVENT_TRACE_FLAG_NETWORK_TCPIP;
            }
            let trace = Trace::open(NAME, ID, flags, move |record| {
                if same_provider(&record.header.ProviderId, &DiskIoGuid) {
                    if let Some((tid, bytes)) = disk_event(record)
                        && let Ok(mut totals) = counts.lock()
                    {
                        *totals.disk_by_thread.entry(tid).or_default() += u64::from(bytes);
                    }
                } else if let Some((pid, bytes)) = crate::game_network::transfer(record)
                    && let Ok(mut totals) = counts.lock()
                {
                    *totals.network_by_pid.entry(pid).or_default() += u64::from(bytes);
                }
            });
            match trace {
                Ok(trace) => {
                    self.trace = Some(trace);
                    self.last = Some(now);
                }
                Err(error) => {
                    self.retry = Some(now + Duration::from_secs(10));
                    let denied = matches!(
                        error.raw_os_error().map(|n| n as u32),
                        Some(ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD)
                    );
                    return Some(Err(if denied {
                        Ranking::Denied
                    } else {
                        Ranking::Unavailable
                    }));
                }
            }
            return Some(Err(Ranking::Pending));
        }
        let elapsed = now.saturating_duration_since(self.last?);
        if elapsed < PERIOD {
            return None;
        }
        self.last = Some(now);
        let totals = std::mem::take(&mut *self.totals.lock().ok()?);
        if self.trace.as_ref()?.take_loss() {
            return Some(Err(Ranking::Unavailable));
        }
        Some(Ok(Batch(totals, elapsed.as_secs_f64())))
    }
}

fn disk_event(record: &Event<'_>) -> Option<(u32, u32)> {
    let header = record.header;
    let kind = header.EventDescriptor;
    if !matches!(kind.Opcode, 10 | 11) || kind.Version < 3 {
        return None;
    }
    let data = record.data;
    // DiskIo_TypeGroup1: transfer size at 8, issuing thread after two pointer-sized
    // fields and HighResResponseTime. The event header can name a completion thread.
    let offset = if u32::from(header.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
        40
    } else {
        48
    };
    let field = |i: usize| Some(u32::from_le_bytes(*data.get(i..)?.first_chunk()?));
    Some((field(offset)?, field(8)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_io_uses_issuing_thread_not_completion_thread() {
        use windows_sys::Win32::System::Diagnostics::Etw::EVENT_HEADER;
        let mut header = EVENT_HEADER::default();
        header.EventDescriptor.Version = 3;
        header.EventDescriptor.Opcode = 11;
        let mut bytes = [0u8; 52];
        bytes[8..12].copy_from_slice(&4096u32.to_le_bytes());
        bytes[48..].copy_from_slice(&178u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&72u32.to_le_bytes());
        let decode = |header: &EVENT_HEADER, n| {
            disk_event(&Event {
                header,
                data: &bytes[..n],
            })
        };
        assert_eq!(decode(&header, 52), Some((178, 4096)));
        assert_eq!(decode(&header, 44), None);
        header.Flags = EVENT_HEADER_FLAG_32_BIT_HEADER as u16;
        assert_eq!(decode(&header, 44), Some((72, 4096)));
        header.EventDescriptor.Opcode = 12;
        assert_eq!(decode(&header, 44), None);
    }

    #[test]
    fn separate_byte_counters_use_real_elapsed_time_and_drop_unknown_ids() {
        let mut apps = Applications::default();
        let a = apps.register(1, "A.exe".into());
        let b = apps.register(2, "B.exe".into());
        apps.threads.insert(7, a);
        let totals = Totals {
            disk_by_thread: HashMap::from([(7, 2 * 1024 * 1024), (99, 9000000)]),
            network_by_pid: HashMap::from([(2, 1_000_000)]),
        };
        Batch(totals, 2.0).apply(Disk.bit() | Network.bit(), &mut apps, |_, _| {});
        assert_eq!(apps.apps[a].usage[Disk as usize], 1.0);
        assert_eq!(apps.apps[b].usage[Network as usize], 4.0);
        assert_eq!(apps.apps[a].usage[Network as usize], 0.0);
        assert_eq!(apps.apps[b].usage[Disk as usize], 0.0);
    }
}
