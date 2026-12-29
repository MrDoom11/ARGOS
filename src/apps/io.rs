use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD};
use windows_sys::Win32::System::Diagnostics::Etw::{
    DiskIoGuid, EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_TRACE_FLAG_DISK_IO,
    EVENT_TRACE_FLAG_NETWORK_TCPIP,
};
use windows_sys::Win32::System::Performance::QueryPerformanceFrequency;
use windows_sys::core::GUID;

use super::{Applications, Disk, MIB, Network, Ranking, Resource};
use crate::kernel_trace::{Event, Trace, TraceError, counter, same_provider};
use crate::recording::{FailurePhase, NetworkDelay};

const PERIOD: Duration = Duration::from_secs(1);
const ID: GUID = GUID::from_u128(0xd859b8b1_20a0_46e5_aaa5_83b2c40c7fba);
const NAME: &str = "ARGOS-Apps-d859b8b1-20a0-46e5-aaa5-83b2c40c7fba";

#[derive(Default)]
struct Counters {
    disk_since: Option<i64>,
    disk_by_thread: HashMap<u32, u64>,
    network: Traffic,
}

struct Window {
    begin: i64,
    at: Instant,
    bytes: HashMap<u32, u64>,
    lost: bool,
    retained: (u64, u64),
}
impl Window {
    fn new(begin: i64, at: Instant) -> Self {
        Self {
            begin,
            at,
            bytes: HashMap::new(),
            lost: false,
            retained: (0, 0),
        }
    }
}

// Keep an extra period during recording for batches arriving ~3 s late.
// Never reopen a published period. Store per-PID totals, not packets.
const BASE: usize = 2;
const MAX_EXTRA: usize = 2;
const QUIET_PERIODS: u8 = 30;

#[derive(Default)]
struct Traffic {
    windows: VecDeque<Window>,
    since: i64,
    frequency: i64,
    extra: usize,
    logging: bool,
    quiet: u8,
    delay: NetworkDelay,
}
struct NetworkWindow {
    span: (Instant, Instant),
    bytes: HashMap<u32, u64>,
}
impl Traffic {
    fn record(&mut self, tick: i64, pid: u32, bytes: u32) {
        if self.windows.is_empty() || tick < self.since {
            return;
        }
        let bytes = u64::from(bytes);
        if let Some((depth, w)) = self
            .windows
            .iter_mut()
            .enumerate()
            .find(|(_, w)| tick >= w.begin)
        {
            *w.bytes.entry(pid).or_default() += bytes;
            if depth > BASE {
                w.retained.0 += 1;
                w.retained.1 += bytes;
                self.quiet = 0;
            }
        } else {
            self.delay.dropped.0 += 1;
            self.delay.dropped.1 += bytes;
            // Raw timestamps use QPC. Only read the clock on actual discards.
            if self.frequency > 0 {
                let age =
                    counter().saturating_sub(tick).max(0).saturating_mul(1000) / self.frequency;
                self.delay.max_ms = self.delay.max_ms.max(age as u64);
            }
        }
    }

    fn rotate(&mut self, tick: i64, now: Instant, lost: bool) -> Result<NetworkWindow, Ranking> {
        if self.windows.is_empty() {
            self.since = tick;
            unsafe {
                QueryPerformanceFrequency(&mut self.frequency);
            }
        }
        if lost {
            for w in &mut self.windows {
                w.lost = true;
            }
        }
        self.windows.push_front(Window::new(tick, now));
        let minimum = usize::from(self.logging);
        self.extra = self.extra.max(minimum);
        if self.delay.dropped.0 != 0 {
            self.quiet = 0;
            if self.delay.dropped.0 >= 2 && !lost {
                self.extra = (self.extra + 1).min(MAX_EXTRA);
            }
        } else {
            self.quiet = self.quiet.saturating_add(1);
        }
        self.delay.periods = (BASE + self.extra) as u64;
        if self.windows.len() <= 1 + BASE + self.extra {
            return Err(Ranking::Pending);
        }
        let mut done = self.windows.pop_back().unwrap();
        // Shrink by combining two complete adjacent periods once. Preserve
        // their real duration, even when sampling intervals vary.
        if self.extra > minimum
            && self.quiet >= QUIET_PERIODS
            && !done.lost
            && !self.windows.back().unwrap().lost
            && self.windows[self.windows.len() - 2]
                .at
                .saturating_duration_since(done.at)
                <= Duration::from_secs(5)
        {
            let next = self.windows.pop_back().unwrap();
            for (pid, bytes) in next.bytes {
                *done.bytes.entry(pid).or_default() += bytes;
            }
            done.retained.0 += next.retained.0;
            done.retained.1 += next.retained.1;
            self.extra -= 1;
            self.quiet = 0;
        }
        let end = self.windows.back().unwrap().at;
        if done.lost || end <= done.at || end.duration_since(done.at) > Duration::from_secs(5) {
            return Err(Ranking::Unavailable);
        }
        self.delay.retained = done.retained;
        Ok(NetworkWindow {
            span: (done.at, end),
            bytes: done.bytes,
        })
    }
}

pub(super) struct Batch {
    lost: bool,
    disk: HashMap<u32, u64>,
    elapsed: f64,
    network: Result<NetworkWindow, Ranking>,
    pub(super) delay: NetworkDelay,
}

impl Batch {
    pub(super) fn is_empty(&self) -> bool {
        !self.lost
            && self.disk.is_empty()
            && self.network.as_ref().is_ok_and(|n| n.bytes.is_empty())
    }

    pub(super) fn disk_threads(&self) -> &HashMap<u32, u64> {
        &self.disk
    }
    pub(super) fn network_span(&self) -> Option<(Instant, Instant)> {
        self.network.as_ref().ok().map(|window| window.span)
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
            if self.lost {
                store(resource, Ranking::Unavailable);
                continue;
            }
            let (events, scale, seconds) = if resource == Disk {
                (&self.disk, 1.0 / MIB, self.elapsed)
            } else {
                match &self.network {
                    Ok(w) => (
                        &w.bytes,
                        8.0 / 1_000_000.0,
                        (w.span.1 - w.span.0).as_secs_f64(),
                    ),
                    // Extending the grace period postpones the next complete
                    // measurement. Keep the prior ranking until that arrives.
                    Err(Ranking::Pending) if self.delay.periods > BASE as u64 => continue,
                    Err(state) => {
                        store(resource, state.clone());
                        continue;
                    }
                }
            };
            for (key, bytes) in events {
                let pid = if resource == Disk {
                    let Some(pid) = apps.threads.get(key) else {
                        continue;
                    };
                    pid
                } else {
                    key
                };
                if let Some(&id) = apps.pids.get(pid) {
                    let rate = *bytes as f64 * scale / seconds;
                    apps.apps[id].usage[resource as usize] += rate;
                    if let Some(row) = apps.recording.as_mut().and_then(|rows| rows.get_mut(pid)) {
                        *row.usage[resource as usize].get_or_insert(0.0) += rate;
                    }
                }
            }
            store(resource, apps.rank(resource));
        }
    }
}

fn flags(mask: u8) -> u32 {
    let mut flags = 0;
    if mask & Disk.bit() != 0 {
        flags |= EVENT_TRACE_FLAG_DISK_IO;
    }
    if mask & Network.bit() != 0 {
        flags |= EVENT_TRACE_FLAG_NETWORK_TCPIP;
    }
    flags
}

impl Counters {
    fn configure(&mut self, mask: u8, keep: u8, tick: i64, now: Instant) {
        if keep & Disk.bit() == 0 {
            self.disk_by_thread.clear();
            self.disk_since = (mask & Disk.bit() != 0).then_some(tick);
        }
        if keep & Network.bit() == 0 {
            self.network = Traffic::default();
            if mask & Network.bit() != 0 {
                let _ = self.network.rotate(tick, now, false);
            }
        }
    }

    fn disk(&mut self, tick: i64, tid: u32, bytes: u32) {
        if self.disk_since.is_some_and(|since| tick >= since) {
            *self.disk_by_thread.entry(tid).or_default() += u64::from(bytes);
        }
    }

    fn finish(
        &mut self,
        mask: u8,
        now: Instant,
        elapsed: Duration,
        lost: bool,
        logging: bool,
    ) -> Batch {
        // A sleeping or stalled sampler can span unrelated process lifetimes.
        // Restart both baselines before attributing any new transfers.
        if elapsed > Duration::from_secs(5) {
            let delay = std::mem::take(&mut self.network.delay);
            self.configure(mask, 0, counter(), now);
            return Batch {
                lost: true,
                disk: HashMap::new(),
                elapsed: elapsed.as_secs_f64(),
                network: Err(Ranking::Unavailable),
                delay,
            };
        }
        let mut disk = std::mem::take(&mut self.disk_by_thread);
        if lost {
            disk.clear();
        }
        self.network.logging = logging;
        let network = if mask & Network.bit() != 0 {
            self.network.rotate(counter(), now, lost)
        } else {
            Ok(NetworkWindow {
                span: (now - elapsed, now),
                bytes: HashMap::new(),
            })
        };
        Batch {
            lost,
            disk,
            elapsed: elapsed.as_secs_f64(),
            network,
            delay: std::mem::take(&mut self.network.delay),
        }
    }
}

struct Retry {
    error: TraceError,
    until: Instant,
    next_status: Instant,
    attempted: bool,
}

impl Retry {
    fn report(&mut self, now: Instant) -> Option<(Ranking, Arc<str>)> {
        if now < self.next_status {
            return None;
        }
        self.next_status = now + PERIOD;
        let denied = matches!(
            self.error.code,
            Some(ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD)
        );
        let (state, reason) = if denied {
            (Ranking::Denied, "sem permissão")
        } else {
            (Ranking::Unavailable, "indisponível")
        };
        let phase = FailurePhase::new(std::mem::take(&mut self.attempted), true);
        Some((
            state,
            phase.detail(&format!("{reason} · ETW · {}", self.error)),
        ))
    }
}

#[derive(Default)]
pub(super) struct Sampler {
    requested: u8,
    pub(super) active: u8,
    reset: u8,
    trace: Option<Trace>,
    totals: Arc<Mutex<Counters>>,
    last: Option<Instant>,
    retry: Option<Retry>,
}

impl Sampler {
    // Keep the logger handle only while the panel still has I/O sensors.
    // No process polling, outstanding windows or thread counts while hidden.
    pub(super) fn pause(&mut self) {
        let Some(trace) = &self.trace else {
            return; // Keep a failed start's retry deadline until actual disable.
        };
        if trace.is_running() && trace.set_flags(0).is_ok() {
            self.active = 0;
            self.requested = 0;
            self.retry = None;
            self.last = None;
            self.reset = 0;
            *self.totals.lock().expect("contadores ETW") = Counters::default();
        } else {
            *self = Self::default();
        }
    }

    pub(super) fn configure(&mut self, mask: u8) {
        if mask == 0 {
            *self = Self::default();
        } else if self.requested != mask {
            self.reset |= self.active & !mask;
            self.requested = mask;
            // The failed StartTraceW call is shared by both providers.
            // Opening a new log must not reset its countdown.
            if self.trace.is_some() {
                self.retry = None;
            }
        }
    }

    pub(super) fn begin_log(&mut self) -> String {
        let state = match self.active {
            0 if self.trace.is_some() => "sessão preparada em pausa",
            0 => "inativa",
            m if m == Disk.bit() => "ativa para disco",
            m if m == Network.bit() => "ativa para rede",
            _ => "ativa para disco e rede",
        };
        let mut detail = state.to_owned();
        if let Some(retry) = &mut self.retry {
            detail.push_str(&format!(" · espera anterior ao log · {}", retry.error));
            retry.next_status = Instant::now();
            retry.attempted = false;
        }
        // Retain the session, never attribute pre-log transfers to this log.
        if self.active != 0 {
            self.reset_counts(0, Instant::now());
        }
        detail
    }

    fn reset_counts(&mut self, keep: u8, now: Instant) {
        if keep & Disk.bit() == 0 {
            self.last = Some(now);
        }
        self.totals
            .lock()
            .expect("contadores ETW")
            .configure(self.active, keep, counter(), now);
        self.reset = 0;
    }

    fn fail(&mut self, error: TraceError, now: Instant, delay: u64) {
        // On a failed expansion keep collecting the original provider.
        // Never keep a provider the user disabled.
        if self.active & !self.requested != 0 || self.trace.is_none() {
            self.trace = None;
            self.active = 0;
            self.totals = Arc::default();
            self.last = None;
        }
        self.retry = Some(Retry {
            error,
            until: now + Duration::from_secs(delay),
            next_status: now,
            attempted: true,
        });
    }

    pub(super) fn problem(&mut self, now: Instant) -> Option<(u8, Ranking, Arc<str>)> {
        let (state, detail) = self.retry.as_mut()?.report(now)?;
        Some((self.requested & !self.active, state, detail))
    }

    fn start(&mut self) -> Result<(), TraceError> {
        if let Some(trace) = &self.trace {
            return trace.set_flags(flags(self.requested));
        }
        let counts = self.totals.clone();
        self.trace = Some(Trace::open(
            NAME,
            ID,
            flags(self.requested),
            move |record| {
                if same_provider(&record.header.ProviderId, &DiskIoGuid) {
                    if let Some((tid, bytes)) = disk_event(record)
                        && let Ok(mut totals) = counts.lock()
                    {
                        totals.disk(record.header.TimeStamp, tid, bytes);
                    }
                } else if let Some((pid, bytes)) = crate::game_network::transfer(record)
                    && let Ok(mut totals) = counts.lock()
                {
                    totals.network.record(record.header.TimeStamp, pid, bytes);
                }
            },
        )?);
        Ok(())
    }

    pub(super) fn poll(&mut self, mask: u8, now: Instant, logging: bool) -> Option<Batch> {
        if mask != self.requested {
            self.configure(mask);
        }
        if mask == 0 {
            return None;
        }
        if self.trace.as_ref().is_some_and(|trace| !trace.is_running()) {
            let error = self.trace.take().unwrap().stopped();
            self.fail(error, now, 5);
            return None;
        }
        if (mask != self.active || self.reset != 0)
            && self.retry.as_ref().is_none_or(|retry| now >= retry.until)
        {
            if mask != self.active
                && let Err(error) = self.start()
            {
                self.fail(error, now, 10);
            } else {
                let keep = self.active & mask & !self.reset;
                self.active = mask;
                self.retry = None;
                self.reset_counts(keep, Instant::now());
                return None;
            }
        }
        let elapsed = now.saturating_duration_since(self.last?);
        if elapsed < PERIOD {
            return None;
        }
        self.last = Some(now);
        let lost = self.trace.as_ref()?.take_loss();
        let mut totals = self.totals.lock().ok()?;
        Some(totals.finish(self.active, now, elapsed, lost, logging))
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
    fn logging_retains_late_etw_batches_even_after_long_quiet_spells() {
        let start = Instant::now();
        let mut traffic = Traffic {
            logging: true,
            ..Default::default()
        };
        let mut bytes = 0;
        let mut retained = 0;
        let mut dropped = 0;
        for i in 0..=90_i64 {
            let at = start + Duration::from_millis(i as u64 * 1031);
            let result = traffic.rotate(i * 1031, at, false);
            let delay = std::mem::take(&mut traffic.delay);
            retained += delay.retained.1;
            dropped += delay.dropped.1;
            if let Ok(window) = result {
                if i == 44 {
                    assert_eq!(
                        window.span,
                        (
                            start + Duration::from_millis(40 * 1031),
                            start + Duration::from_millis(41 * 1031)
                        )
                    );
                    assert_eq!(window.bytes[&42], 1234);
                }
                bytes += window.bytes.values().sum::<u64>();
            }
            // Delivered 3,019 ms after the event, then another event arrives
            // after publication. The latter must remain an explicit discard.
            if i == 43 {
                traffic.record(40 * 1031 + 74, 42, 1234);
            }
            if i == 44 {
                traffic.record(40 * 1031 + 75, 42, 99);
            }
            if i == 48 {
                traffic.logging = false;
            }
        }
        assert_eq!((bytes, retained, dropped), (1234, 1234, 99));
        assert_eq!(traffic.extra, 0);
    }

    #[test]
    fn long_pause_restarts_io_and_rejects_delayed_pre_resume_events() {
        let start = Instant::now();
        let mask = Disk.bit() | Network.bit();
        let mut c = Counters::default();
        c.configure(mask, 0, 1, start);
        c.disk(2, 4, 100);
        c.network.record(2, 5, 200);
        let now = start + PERIOD * 600;
        let batch = c.finish(mask, now, PERIOD * 600, false, true);
        assert!(batch.lost && batch.disk.is_empty() && batch.network_span().is_none());
        let baseline = c.disk_since.unwrap();
        c.disk(baseline - 1, 4, 300);
        c.network.record(baseline - 1, 5, 400);
        c.disk(baseline, 4, 10);
        c.network.record(baseline, 5, 20);
        let batch = c.finish(mask, now + PERIOD, PERIOD, false, true);
        assert_eq!(batch.disk[&4], 10);
        assert_eq!(c.network.windows.back().unwrap().bytes[&5], 20);
        assert!(batch.network_span().is_none());
    }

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
    fn bursts_delivered_together_are_billed_to_their_real_intervals() {
        let t = Instant::now();
        let mut counter = Traffic::default();
        assert!(matches!(counter.rotate(0, t, false), Err(Ranking::Pending)));
        assert!(matches!(
            counter.rotate(100, t + PERIOD, false),
            Err(Ranking::Pending)
        ));
        assert!(matches!(
            counter.rotate(200, t + PERIOD * 2, false),
            Err(Ranking::Pending)
        ));
        counter.record(95, 7, 125_000_000);
        counter.record(100, 7, 125_000_000);
        for tick in [300, 400] {
            let batch = counter
                .rotate(tick, t + PERIOD * (tick as u32 / 100), false)
                .ok()
                .unwrap();
            assert_eq!(batch.bytes[&7], 125_000_000);
            assert_eq!(batch.span.1 - batch.span.0, PERIOD);
        }
        counter.record(115, 7, 999);
        counter.record(226, 7, 450);
        let next = counter.rotate(500, t + PERIOD * 5, false).ok().unwrap();
        assert_eq!(next.bytes[&7], 450);
        assert_eq!(next.span, (t + PERIOD * 2, t + PERIOD * 3));
        assert_eq!(counter.delay.dropped, (1, 999));
        // Real ETW loss, in contrast, affects all periods still in flight.
        for tick in [600, 700, 800] {
            assert!(matches!(
                counter.rotate(tick, t + PERIOD * (tick as u32 / 100), tick == 600),
                Err(Ranking::Unavailable)
            ));
        }
        assert!(counter.rotate(900, t + PERIOD * 9, false).is_ok());
    }
    #[test]
    fn grace_grows_only_on_late_batches_then_returns_to_two_without_double_counting() {
        let start = Instant::now();
        let mut traffic = Traffic::default();
        let mut freq = 0;
        unsafe {
            QueryPerformanceFrequency(&mut freq);
        }
        let base = counter() - 10 * freq;
        let tick = |i: u32| base + i64::from(i) * freq;
        let mut next = start;
        let mut charged = 0;
        let mut retained = (0, 0);
        let mut excluded = (0, 0);
        for i in 0..=80 {
            if i == 4 || i == 5 || i == 6 {
                // All three bursts are older than a published period.
                for _ in 0..2 {
                    traffic.record(tick(0), 1, 88);
                }
            }
            if i == 5 || i == 6 {
                // Events from second 1 arrive after 3 and 4 rotations.
                traffic.record(tick(1), 7, 120);
            }
            let result = traffic.rotate(tick(i), start + PERIOD * i, false);
            let delay = std::mem::take(&mut traffic.delay);
            assert!(traffic.windows.len() <= BASE + MAX_EXTRA + 1);
            if delay.dropped.0 != 0 {
                assert!(delay.max_ms >= 10_000);
                excluded.0 += delay.dropped.0;
                excluded.1 += delay.dropped.1;
            }
            retained.0 += delay.retained.0;
            retained.1 += delay.retained.1;
            if let Ok(window) = result {
                assert_eq!(window.span.0, next);
                next = window.span.1;
                charged += window.bytes.get(&7).copied().unwrap_or_default();
                assert!(!window.bytes.contains_key(&1));
                if i == 6 {
                    assert_eq!(window.bytes[&7], 1240);
                    assert_eq!(delay.periods, 4);
                }
            }
            traffic.record(tick(i), 7, 1000);
        }
        assert_eq!(retained, (2, 240));
        assert_eq!(excluded, (6, 528));
        assert_eq!(traffic.extra, 0);
        assert_eq!(next, start + PERIOD * 78);
        assert_eq!(charged, 78_240);
    }

    #[test]
    fn resetting_a_live_trace_discards_pre_log_buffers_even_if_delivered_later() {
        let start = Instant::now();
        let mut totals = Counters::default();
        let both = Disk.bit() | Network.bit();
        totals.configure(both, 0, 1, start);
        totals.network.record(5, 8, 100);
        totals.disk(5, 9, 200);
        totals.configure(both, 0, 10, start + PERIOD);
        totals.network.record(9, 8, 300);
        totals.disk(9, 9, 400);
        totals.network.record(10, 8, 500);
        totals.disk(10, 9, 600);
        assert_eq!(totals.network.windows[0].bytes[&8], 500);
        assert_eq!(totals.disk_by_thread[&9], 600);
        assert_eq!(totals.network.delay.dropped, (0, 0));
        totals.configure(Disk.bit(), Disk.bit(), 11, start + PERIOD * 2);
        assert_eq!(totals.disk_by_thread[&9], 600);
        totals.network.record(12, 8, 700);
        assert!(totals.network.windows.is_empty());
        assert_eq!(totals.network.delay.dropped, (0, 0));
        assert_eq!(flags(Disk.bit()) | flags(Network.bit()), flags(both));
        totals.configure(Network.bit(), 0, 15, start + PERIOD * 3);
        totals.network.record(16, 8, 700);
        totals.configure(both, Network.bit(), 17, start + PERIOD * 4);
        assert_eq!(totals.network.windows[0].bytes[&8], 700);
        assert!(totals.disk_by_thread.is_empty());
    }

    #[test]
    fn etw_failure_keeps_stage_and_code_without_retrying_during_waits() {
        for code in [ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD, 1450] {
            let t = Instant::now();
            let mask = Disk.bit() | Network.bit();
            let mut s = Sampler::default();
            s.configure(mask);
            s.fail(
                TraceError {
                    stage: "StartTraceW",
                    code: Some(code),
                },
                t,
                10,
            );
            let (failed, state, detail) = s.problem(t).unwrap();
            assert_eq!(failed, mask);
            assert_eq!(matches!(state, Ranking::Denied), code != 1450);
            assert!(detail.ends_with(&format!(
                "ETW · StartTraceW · Win32 {code} · tentativa falhou"
            )));
            assert!(s.problem(t).is_none());
            for i in 1..10 {
                let at = t + PERIOD * i;
                assert!(s.poll(mask, at, false).is_none());
                assert!(
                    s.problem(at)
                        .unwrap()
                        .2
                        .ends_with("aguardando nova tentativa")
                );
            }
            s.configure(Disk.bit());
            s.pause();
            assert!(s.begin_log().contains("espera anterior ao log"));
            s.configure(mask);
            assert_eq!(s.retry.as_ref().unwrap().until, t + PERIOD * 10);
            assert!(
                s.problem(Instant::now())
                    .unwrap()
                    .2
                    .ends_with("aguardando nova tentativa")
            );
            s.configure(0);
            assert!(s.retry.is_none());
        }
    }

    #[test]
    fn extra_grace_keeps_the_ranking_and_real_etw_loss_invalidates_both_providers() {
        for lost in [false, true] {
            let mut apps = Applications::default();
            let batch = Batch {
                lost,
                disk: HashMap::default(),
                elapsed: 1.,
                network: Err(Ranking::Pending),
                delay: NetworkDelay {
                    periods: 3,
                    ..Default::default()
                },
            };
            let mut seen = Vec::new();
            batch.apply(Disk.bit() | Network.bit(), &mut apps, |r, ranking| {
                seen.push(r);
                if lost {
                    assert!(matches!(ranking, Ranking::Unavailable));
                } else {
                    assert!(matches!(ranking, Ranking::Ready(_)));
                }
            });
            if lost {
                assert_eq!(seen, [Disk, Network]);
            } else {
                assert_eq!(seen, [Disk]);
            }
        }
    }

    #[test]
    fn sustained_gigabit_with_two_delayed_batches_per_second() {
        let mut traffic = Traffic::default();
        let start = Instant::now();
        // 100,000 x 1250 B per second. Alternate the heavy PID to detect
        // cross-window contamination even when the aggregate rate is steady.
        for index in 0u32..=12 {
            let tick = i64::from(index) * 100_000;
            let result = traffic.rotate(tick, start + PERIOD * index, false);
            if index >= 3 {
                let window = result.ok().unwrap();
                let second = index - 3;
                let mut apps = Applications::default();
                let heavy = apps.register(1 + second % 2, "game.exe".into());
                let light = apps.register(2 - second % 2, "other.exe".into());
                assert_eq!(
                    window.span,
                    (start + PERIOD * second, start + PERIOD * (second + 1))
                );
                Batch {
                    lost: false,
                    network: Ok(window),
                    disk: HashMap::new(),
                    elapsed: 1.,
                    delay: NetworkDelay::default(),
                }
                .apply(Network.bit(), &mut apps, |_, _| {});
                assert_eq!(apps.apps[heavy].usage[Network as usize], 800.);
                assert_eq!(apps.apps[light].usage[Network as usize], 200.);
            } else {
                assert!(matches!(result, Err(Ranking::Pending)));
            }
            for delay in 0..=2 {
                let Some(second) = index.checked_sub(delay).filter(|s| *s < 10) else {
                    continue;
                };
                // Dispatch a third now, the rest one and two rotations later.
                for packet in (delay..100_000).step_by(3) {
                    let pid = if packet % 5 == 0 {
                        2 - second % 2
                    } else {
                        1 + second % 2
                    };
                    traffic.record(i64::from(second) * 100_000 + i64::from(packet), pid, 1250);
                }
            }
        }
        assert_eq!(traffic.delay.dropped, (0, 0));
    }

    #[test]
    fn separate_byte_counters_use_real_elapsed_time_and_drop_unknown_ids() {
        let mut apps = Applications::default();
        let a = apps.register(1, "A.exe".into());
        let b = apps.register(2, "B.exe".into());
        apps.threads.insert(7, 1);
        apps.recording = Some(HashMap::from([
            (1, Default::default()),
            (2, Default::default()),
        ]));
        let t = Instant::now();
        let batch = Batch {
            lost: false,
            disk: HashMap::from([(7, 2 * 1024 * 1024), (99, 9000000)]),
            delay: NetworkDelay::default(),
            elapsed: 2.,
            network: Ok(NetworkWindow {
                span: (t, t + PERIOD * 2),
                bytes: HashMap::from([(2, 1_000_000)]),
            }),
        };
        batch.apply(Disk.bit() | Network.bit(), &mut apps, |_, _| {});
        assert_eq!(apps.apps[a].usage[Disk as usize], 1.0);
        assert_eq!(apps.apps[b].usage[Network as usize], 4.0);
        assert_eq!(apps.apps[a].usage[Network as usize], 0.0);
        let rows = apps.recording.unwrap();
        assert_eq!(rows[&1].usage[Disk as usize], Some(1.0));
        assert_eq!(rows[&2].usage[Network as usize], Some(4.0));
        assert_eq!(apps.apps[b].usage[Disk as usize], 0.0);
    }
}
