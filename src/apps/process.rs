use super::{Applications, Cpu, MIB, Ram};
use std::collections::HashMap;
use std::mem::size_of;
use std::time::Instant;
use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemProcessInformation,
};
use windows_sys::Win32::Foundation::STATUS_INFO_LENGTH_MISMATCH;
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
use windows_sys::Win32::System::WindowsProgramming::{
    SYSTEM_PROCESS_INFORMATION as Process, SYSTEM_THREAD_INFORMATION as Thread,
};

#[derive(Default)]
pub(super) struct Sampler {
    buffer: Vec<u64>,
    previous: HashMap<u32, (u64, u64)>,
    at: Option<Instant>,
}

impl Sampler {
    pub(super) fn reset_cpu(&mut self) {
        self.previous.clear();
        self.at = None;
    }

    fn query(&mut self) -> Option<usize> {
        // Keep a single aligned allocation instead of opening every process on every tick.
        if self.buffer.is_empty() {
            self.buffer.resize(128 * 1024, 0);
        }
        for _ in 0..4 {
            let capacity = size_of_val(self.buffer.as_slice());
            let mut used = 0;
            let result = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buffer.as_mut_ptr().cast(),
                    capacity as u32,
                    &mut used,
                )
            };
            let used = used as usize;
            if result == 0 {
                return (used <= capacity).then_some(used);
            }
            if result != STATUS_INFO_LENGTH_MISMATCH {
                break;
            }
            let grow = used.max(capacity).checked_add(128 * 1024)?;
            if grow > 64 * 1024 * 1024 {
                break;
            }
            self.buffer.resize(grow.div_ceil(8), 0);
        }
        None
    }

    pub(super) fn read(
        &mut self,
        at: Instant,
        cpu: bool,
        disk_threads: Option<&HashMap<u32, u64>>,
    ) -> Option<(Applications, bool)> {
        let used = self.query()?;
        let elapsed = self
            .at
            .map(|last| at.saturating_duration_since(last).as_secs_f64());
        let capacity = if cpu {
            let cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
            elapsed.unwrap_or(0.0) * 10_000_000.0 * f64::from(cores)
        } else {
            0.0
        };
        let mut apps = Applications::default();
        let mut current = HashMap::with_capacity(self.previous.len());
        // Track only the issuing threads that actually generated I/O this window.
        let mut remaining = disk_threads.map_or(0, HashMap::len);
        let mut offset = 0;
        let base = self.buffer.as_ptr().cast::<u8>();
        loop {
            // Every pointer and variable-length region must stay inside this query's result.
            if used.checked_sub(offset)? < size_of::<Process>() {
                return None;
            }
            let item = unsafe { base.add(offset).cast::<Process>().read_unaligned() };
            let next = item.NextEntryOffset as usize;
            let end = if next == 0 {
                used
            } else {
                offset.checked_add(next)?
            };
            let first_thread = offset + size_of::<Process>();
            if end < first_thread || end > used {
                return None;
            }
            let pid = item.UniqueProcessId as usize as u32;
            if pid != 0 && item.ImageName.Length != 0 {
                let bytes = item.ImageName.Length as usize;
                let start = item.ImageName.Buffer.addr().checked_sub(base.addr())?;
                if !start.is_multiple_of(2)
                    || !bytes.is_multiple_of(2)
                    || start.checked_add(bytes)? > used
                {
                    return None;
                }
                let wide =
                    unsafe { std::slice::from_raw_parts(base.add(start).cast::<u16>(), bytes / 2) };
                let id = apps.register(pid, String::from_utf16_lossy(wide));
                // NT's SYSTEM_PROCESS_INFORMATION (Windows 10/11) exposes these LARGE_INTEGER
                // fields inside winternl.h's Reserved1: private WS, creation, user and kernel time.
                let field =
                    |n: usize| u64::from_le_bytes(item.Reserved1[n..n + 8].try_into().unwrap());
                apps.apps[id].usage[Ram as usize] += field(0) as f64 / MIB;
                if cpu {
                    let born = field(24);
                    let ticks = field(32).saturating_add(field(40));
                    current.insert(pid, (born, ticks));
                    if let Some(delta) =
                        cpu_delta(self.previous.get(&pid).copied(), born, ticks, capacity)
                    {
                        apps.apps[id].usage[Cpu as usize] += delta;
                    }
                }
                if let Some(active) = disk_threads.filter(|_| remaining != 0) {
                    let count = item.NumberOfThreads as usize;
                    if count > (end - first_thread) / size_of::<Thread>() {
                        return None;
                    }
                    for i in 0..count {
                        let thread = unsafe {
                            base.add(first_thread)
                                .cast::<Thread>()
                                .add(i)
                                .read_unaligned()
                        };
                        let tid = thread.ClientId.UniqueThread as usize as u32;
                        if active.contains_key(&tid) && apps.threads.insert(tid, id).is_none() {
                            remaining -= 1;
                            if remaining == 0 {
                                break;
                            }
                        }
                    }
                }
            }
            if next == 0 {
                break;
            }
            offset = end;
        }
        self.previous = current;
        self.at = cpu.then_some(at);
        Some((apps, capacity > 0.0))
    }
}

fn cpu_delta(previous: Option<(u64, u64)>, born: u64, ticks: u64, capacity: f64) -> Option<f64> {
    let (created, initial) = previous?;
    if created != born || capacity <= 0.0 {
        return None;
    }
    Some(ticks.checked_sub(initial)? as f64 * 100.0 / capacity)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_uses_logical_capacity_and_rejects_recycled_pids() {
        assert_eq!(
            cpu_delta(Some((1, 0)), 1, 10_000_000, 80_000_000.0),
            Some(12.5)
        );
        assert_eq!(cpu_delta(Some((1, 50)), 2, 100, 100.0), None);
        assert_eq!(cpu_delta(Some((1, 50)), 1, 0, 100.0), None);
        assert_eq!(cpu_delta(None, 1, 100, 100.0), None);
    }

    #[test]
    fn cpu_reports_a_live_workload_in_the_current_window() {
        let mut sampler = Sampler::default();
        let start = Instant::now();
        sampler.read(start, true, None).unwrap();
        while start.elapsed() < std::time::Duration::from_millis(125) {
            std::hint::spin_loop();
        }
        let (apps, ready) = sampler.read(Instant::now(), true, None).unwrap();
        let id = apps.pids[&std::process::id()];
        assert!(ready && apps.apps[id].usage[Cpu as usize] > 0.0);
    }

    #[test]
    fn snapshot_attributes_own_memory_and_threads() {
        let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let events = HashMap::from([(tid, 1024)]);
        let (apps, ready) = Sampler::default()
            .read(Instant::now(), true, Some(&events))
            .unwrap();
        let index = apps.pids[&std::process::id()];
        assert!(!ready);
        assert!(apps.apps[index].usage[Ram as usize] > 0.0);
        assert_eq!(apps.threads, HashMap::from([(tid, index)]));
    }
}
