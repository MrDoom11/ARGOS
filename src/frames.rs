mod etw;
mod process;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;
use windows_sys::Win32::System::Performance::QueryPerformanceCounter;

use self::etw::{Capture, PresentEvent, PresentKind, Runtime};
pub(crate) use self::process::{
    Process, Target as ProcessTarget, foreground_pid, process_name, visible_processes,
};
use crate::telemetry::Cadence;

pub(crate) const SENSOR_COUNT: usize = 5;
const MAX_PENDING: usize = 64;
const MAX_STREAMS: usize = 16;
const MAX_TIMINGS: usize = 2048;
const MAX_EVENTS_PER_READ: usize = 8192;
const CAPTURE_RETRY: Duration = Duration::from_secs(5);
const ACTIVE: &str = "Capturando apresentações DirectX";
pub(crate) const WAITING: &str = "Aguardando o primeiro quadro DirectX";
pub(crate) const NO_ACTIVITY: &str = "Sem atividade gráfica DirectX detectada";
pub(crate) const LOCKED: &str = "Sessão do Windows bloqueada";
pub(crate) const WARMING: &str = "Aguardando outro quadro para calcular FPS";
pub(crate) const NO_FRAMES: &str = "Sem novos quadros DirectX";
pub(crate) const IDLE: &str = "Possível ociosidade após 10 s sem novos quadros";
const ACCESS_DENIED: &str = "Windows negou acesso à captura ETW. Nova tentativa automática";
const CAPTURE_ENDED: &str = "Captura interrompida. Tentando reconectar";
pub(crate) const PROCESS_ENDED: &str = "O processo selecionado foi encerrado";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum FrameTarget {
    Off,
    #[default]
    Foreground,
    Process(u32),
}

impl FrameTarget {
    pub(crate) fn resolve(
        self,
        previous_foreground: Option<u32>,
        foreground: impl FnOnce() -> Option<u32>,
    ) -> Option<u32> {
        match self {
            Self::Off => None,
            // Keep the last external app while ARGOS has focus or Windows transfers it.
            Self::Foreground => foreground().or(previous_foreground),
            Self::Process(pid) => Some(pid),
        }
    }
}

pub(crate) enum Sample {
    Measured,
    Waiting(&'static str),
    Unavailable(CaptureFailure),
}

#[derive(Clone, Copy)]
pub(crate) enum CaptureFailure {
    Trace {
        stage: &'static str,
        code: Option<i32>,
        denied: bool,
        busy: bool,
    },
    Process(Option<i32>),
    Retryable(&'static str),
    Other(&'static str),
}

impl CaptureFailure {
    fn trace(stage: &'static str, error: io::Error) -> Self {
        let code = error.raw_os_error();
        Self::Trace {
            stage,
            code,
            denied: error.kind() == io::ErrorKind::PermissionDenied
                || code == Some(ERROR_PRIVILEGE_NOT_HELD as i32),
            busy: error.kind() == io::ErrorKind::AlreadyExists,
        }
    }
    pub(crate) fn retryable(self) -> bool {
        matches!(self, Self::Retryable(_) | Self::Trace { .. })
    }
}

pub(crate) struct FrameSampler {
    pid: Option<u32>,
    attempted: bool,
    capture: Result<ActiveCapture, CaptureFailure>,
    retry_at: Option<Instant>,
    retry_delay: Duration,
    diagnostics: (bool, bool),
}

struct ActiveCapture {
    capture: Capture,
    delivery: Delivery,
    presents: Presents,
    clock: (u64, Instant),
    lock_check: Option<(Instant, bool)>,
}

// ETW's automatic timer cannot express subsecond intervals. Give the consumer
// one Windows timer tick of headroom before reading its queue. The collector
// remains free to sample other sensors in that time.
const FLUSH_LEAD: Duration = Duration::from_millis(20);

#[derive(Default)]
struct Delivery {
    requested_for: Option<Instant>,
    retry_at: Option<Instant>,
}

impl Delivery {
    fn flush_at(&self, cadence: &Cadence) -> Option<Instant> {
        let deadline = cadence.deadline();
        if cadence.interval() >= Duration::from_secs(1)
            || cadence.last_completion().is_none()
            || self.requested_for == Some(deadline)
        {
            return None;
        }
        let at = deadline - FLUSH_LEAD.min(cadence.interval() / 2);
        self.retry_at.is_none_or(|retry| at >= retry).then_some(at)
    }

    fn prepare(&mut self, now: Instant, cadence: &Cadence, flush: impl FnOnce() -> bool) {
        if self.flush_at(cadence).is_some_and(|at| now >= at) {
            self.requested_for = Some(cadence.deadline());
            // A failed flush must not discard events or stop automatic delivery.
            self.retry_at = (!flush()).then(|| now + CAPTURE_RETRY);
        }
    }
}

impl FrameSampler {
    pub(crate) fn start(
        pid: u32,
        process: &io::Result<ProcessTarget>,
        previous: Option<Self>,
    ) -> Self {
        match process {
            Ok(_) => Self::target(Some(pid), previous),
            Err(error) => Self::new(
                Some(pid),
                Err(CaptureFailure::Process(error.raw_os_error())),
            ),
        }
    }

    pub(crate) fn standby(previous: Option<Self>) -> Self {
        Self::target(None, previous)
    }

    fn target(pid: Option<u32>, previous: Option<Self>) -> Self {
        // Changing focus cannot turn a cached Windows refusal into another
        // attempt. The next retry uses the latest target, even after A → B → A.
        if let Some(mut old) = previous {
            if old.retry_at.is_some() {
                old.pid = pid;
                old.attempted = false;
                old.diagnostics = (false, false);
                return old;
            }
            if let Ok(active) = old.capture {
                return Self::new(pid, active.retarget(pid));
            }
        }
        Self::new(pid, ActiveCapture::start(pid))
    }

    fn new(pid: Option<u32>, capture: Result<ActiveCapture, CaptureFailure>) -> Self {
        let retry_at = retry_deadline(&capture, Instant::now(), CAPTURE_RETRY);
        Self {
            pid,
            attempted: true,
            capture,
            retry_at,
            retry_delay: CAPTURE_RETRY,
            diagnostics: (false, false),
        }
    }

    pub(crate) fn take_attempt(&mut self) -> bool {
        std::mem::take(&mut self.attempted)
    }

    pub(crate) fn log_state(&self) -> &'static str {
        if self.capture.is_ok() && self.pid.is_none() {
            "sessão preparada sem alvo"
        } else if self.capture.is_ok() {
            "sessão ativa"
        } else if self.retry_at.is_some() {
            "espera anterior ao log"
        } else {
            "captura suspensa"
        }
    }

    pub(crate) fn configure(&mut self, gpu: bool, low: bool) {
        self.diagnostics = (gpu, low);
        if let Ok(active) = &mut self.capture {
            active.capture.configure_gpu(gpu);
            active.presents.low_enabled = low;
            if !gpu {
                active.presents.busy.clear();
            }
        }
    }

    pub(crate) fn next_deadline(&self, cadence: &Cadence) -> Instant {
        self.capture
            .as_ref()
            .ok()
            .and_then(|active| active.delivery.flush_at(cadence))
            .unwrap_or_else(|| cadence.deadline())
    }

    pub(crate) fn prepare(&mut self, now: Instant, cadence: &Cadence) {
        if let Ok(active) = &mut self.capture {
            active
                .delivery
                .prepare(now, cadence, || active.capture.flush());
        }
    }

    pub(crate) fn retry_if_due(&mut self) {
        if self.retry_at.is_some_and(|at| Instant::now() >= at) {
            self.attempted = true;
            self.capture = ActiveCapture::start(self.pid);
            self.retry_delay = next_retry_delay(self.retry_delay, self.capture.is_ok());
            self.retry_at = retry_deadline(&self.capture, Instant::now(), self.retry_delay);
            self.configure(self.diagnostics.0, self.diagnostics.1);
        }
    }

    pub(crate) fn sample(
        &mut self,
        interval: Duration,
        record: impl FnMut(Instant, [Option<f64>; SENSOR_COUNT]),
    ) -> Sample {
        self.retry_if_due();
        match &mut self.capture {
            Ok(capture) => match capture.sample(interval, record) {
                Ok(sample) => sample,
                Err(failure) => {
                    self.attempted = true;
                    self.capture = Err(failure);
                    self.retry_at = retry_deadline(&self.capture, Instant::now(), self.retry_delay);
                    Sample::Unavailable(failure)
                }
            },
            Err(failure) => Sample::Unavailable(*failure),
        }
    }
}

fn next_retry_delay(previous: Duration, recovered: bool) -> Duration {
    if recovered {
        CAPTURE_RETRY
    } else {
        (previous * 2).min(Duration::from_secs(60))
    }
}

fn retry_deadline(
    capture: &Result<ActiveCapture, CaptureFailure>,
    now: Instant,
    delay: Duration,
) -> Option<Instant> {
    capture
        .as_ref()
        .err()
        .filter(|e| e.retryable())
        .map(|_| now + delay)
}

impl Sample {
    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::Measured => ACTIVE,
            Self::Waiting(reason)
            | Self::Unavailable(
                CaptureFailure::Retryable(reason) | CaptureFailure::Other(reason),
            ) => reason,
            Self::Unavailable(CaptureFailure::Process(_)) => {
                "Windows não permitiu acompanhar o processo"
            }
            Self::Unavailable(CaptureFailure::Trace { denied: true, .. }) => ACCESS_DENIED,
            Self::Unavailable(CaptureFailure::Trace { busy: true, .. }) => {
                "Sessão de quadros ocupada. Tentando reconectar"
            }
            Self::Unavailable(CaptureFailure::Trace { .. }) => {
                "Falha na captura ETW. Tentando reconectar"
            }
        }
    }
    pub(crate) fn requires_admin(&self) -> bool {
        matches!(
            self,
            Self::Unavailable(CaptureFailure::Trace { denied: true, .. })
        )
    }
    pub(crate) fn diagnostic(&self) -> Option<String> {
        let failure = match self {
            Self::Unavailable(failure) => failure,
            Self::Waiting(reason) => {
                return Some(format!("pendente · {reason}"));
            }
            _ => return None,
        };
        let (stage, code) = match *failure {
            CaptureFailure::Trace { stage, code, .. } => (stage, code),
            CaptureFailure::Process(code) => ("OpenProcess", code),
            _ => return Some(format!("indisponível · {}", self.status())),
        };
        let win32 = code.map(|n| format!(" · Win32 {n}")).unwrap_or_default();
        Some(format!("indisponível · {stage}{win32} · {}", self.status()))
    }
}

impl ActiveCapture {
    fn start(pid: Option<u32>) -> Result<Self, CaptureFailure> {
        Self::fresh(Capture::start(pid)?)
    }

    fn retarget(mut self, pid: Option<u32>) -> Result<Self, CaptureFailure> {
        self.capture.retarget(pid)?;
        Self::fresh(self.capture)
    }

    fn fresh(capture: Capture) -> Result<Self, CaptureFailure> {
        let presents = Presents::new(capture.ticks_per_second());
        Ok(Self {
            capture,
            delivery: Delivery::default(),
            presents,
            clock: (counter()?, Instant::now()),
            lock_check: None,
        })
    }

    fn sample(
        &mut self,
        interval: Duration,
        mut record: impl FnMut(Instant, [Option<f64>; SENSOR_COUNT]),
    ) -> Result<Sample, CaptureFailure> {
        let mut lost = self.capture.take_loss();
        for _ in 0..MAX_EVENTS_PER_READ {
            match self.capture.try_recv() {
                // The ETW delivery queue can still contain the previous PID's
                // frames. All timestamps use QPC, including the new baseline.
                Ok(event) if !lost && event.tick >= self.clock.0 => self.presents.record(event),
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if let Some(error) = self.capture.exit_error() {
                        return Err(CaptureFailure::trace("ProcessTrace", error));
                    }
                    return Err(CaptureFailure::Retryable(CAPTURE_ENDED));
                }
            }
        }
        if self.capture.drain_gpu(|start, end| {
            if start >= self.clock.0 {
                add_span(&mut self.presents.busy, start, end);
            }
        }) {
            self.presents.busy.clear();
        }
        lost |= self.capture.take_loss();
        if lost {
            self.presents.clear();
            return Ok(Sample::Waiting(
                "Eventos perdidos. Aguardando novas apresentações",
            ));
        }
        let (origin, instant) = self.clock;
        let frequency = self.presents.frequency as f64;
        let now = counter()?;
        let active = self.presents.measure(now, interval, |tick, values| {
            let offset = Duration::from_secs_f64(tick.abs_diff(origin) as f64 / frequency);
            let at = if tick >= origin {
                instant + offset
            } else {
                instant - offset
            };
            record(at, values);
        });
        Ok(if active {
            self.lock_check = None;
            Sample::Measured
        } else {
            let locked = match self.lock_check {
                Some((at, state)) if at.elapsed() < Duration::from_secs(5) => state,
                _ => {
                    let state = process::session_locked();
                    self.lock_check = Some((Instant::now(), state));
                    state
                }
            };
            Sample::Waiting(self.presents.wait_reason(now, origin, locked))
        })
    }
}

fn counter() -> Result<u64, CaptureFailure> {
    let mut tick = 0;
    if unsafe { QueryPerformanceCounter(&mut tick) } == 0 {
        return Err(CaptureFailure::Other("Relógio de captura indisponível"));
    }
    Ok(tick as u64)
}

#[derive(Clone, Copy)]
struct Start {
    swap_chain: u64,
    tick: u64,
}

struct Timing {
    start: u64,
    stop: u64,
    interval: Option<u64>,
}

type Stream = (Runtime, u64);

struct PeakWindow {
    boundary: u64,
    start: u64,
    width: u64,
    interval: Option<u64>,
    wait: u64,
    busy_ticks: u64,
    frames: u32,
}

// The intervals are delivered in completion order. Union overlapping engines so
// parallel GPU work cannot count the same wall-clock time twice.
fn add_span(spans: &mut VecDeque<(u64, u64)>, mut start: u64, end: u64) {
    if start >= end || spans.back().is_some_and(|&(_, last)| end < last) {
        return;
    }
    while let Some(&(a, b)) = spans.back() {
        if b < start {
            break;
        }
        start = start.min(a);
        spans.pop_back();
    }
    if spans.len() == 32768 {
        spans.pop_front();
    }
    spans.push_back((start, end));
}

fn overlap(spans: &mut VecDeque<(u64, u64)>, start: u64, end: u64) -> u64 {
    while spans.front().is_some_and(|&(_, b)| b <= start) {
        spans.pop_front();
    }
    spans
        .iter()
        .take_while(|&&(a, _)| a < end)
        .map(|&(a, b)| end.min(b).saturating_sub(start.max(a)))
        .sum()
}

// Reciprocal of the mean duration of the slowest 1%, not an average of FPS samples.
fn low_fps(deltas: &mut [u64], frequency: u64) -> Option<f64> {
    if deltas.len() < 100 {
        return None;
    }
    let n = deltas.len().div_ceil(100);
    deltas.select_nth_unstable_by(n - 1, |a, b| b.cmp(a));
    let total: u64 = deltas[..n].iter().sum();
    (total > 0).then(|| n as f64 * frequency as f64 / total as f64)
}

struct Presents {
    frequency: u64,
    last_submission: u64,
    pending: HashMap<(Runtime, u32), Start>,
    streams: HashMap<Stream, VecDeque<Timing>>,
    selected: Option<Stream>,
    consumed: Option<(u64, u64)>,
    peak_window: Option<PeakWindow>,
    busy: VecDeque<(u64, u64)>,
    low_enabled: bool,
    deltas: Vec<u64>,
}

impl Presents {
    fn wait_reason(&self, now: u64, origin: u64, locked: bool) -> &'static str {
        if locked {
            return LOCKED;
        }
        match self.consumed {
            None if now.saturating_sub(origin) >= 10 * self.frequency => NO_ACTIVITY,
            None => WAITING,
            Some((last, _))
                if self.pending.is_empty()
                    && now.saturating_sub(last.max(self.last_submission))
                        >= 10 * self.frequency =>
            {
                IDLE
            }
            Some(_) => NO_FRAMES,
        }
    }

    fn new(frequency: u64) -> Self {
        Self {
            frequency,
            last_submission: 0,
            pending: HashMap::new(),
            streams: HashMap::new(),
            selected: None,
            consumed: None,
            peak_window: None,
            busy: VecDeque::new(),
            low_enabled: false,
            deltas: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.last_submission = 0;
        self.pending.clear();
        self.busy.clear();
        self.deltas.clear();
        self.streams.clear();
        self.selected = None;
        self.consumed = None;
        self.peak_window = None;
    }

    fn record(&mut self, event: PresentEvent) {
        let thread = (event.runtime, event.thread_id);
        match event.kind {
            PresentKind::Start { swap_chain, flags } => {
                self.pending.remove(&thread);
                // DXGI_PRESENT_TEST checks status without presenting a frame.
                if swap_chain != 0 && !(event.runtime == Runtime::Dxgi && flags & 1 != 0) {
                    self.last_submission = self.last_submission.max(event.tick);
                    if self.pending.len() == MAX_PENDING {
                        self.pending.clear();
                    }
                    self.pending.insert(
                        thread,
                        Start {
                            swap_chain,
                            tick: event.tick,
                        },
                    );
                }
            }
            PresentKind::Stop { result } => {
                if let Some(start) = self.pending.remove(&thread)
                    && result == 0
                    && event.tick >= start.tick
                {
                    self.record_timing((event.runtime, start.swap_chain), start.tick, event.tick);
                }
            }
        }
    }

    fn record_timing(&mut self, stream: Stream, start: u64, stop: u64) {
        if self.streams.len() == MAX_STREAMS
            && !self.streams.contains_key(&stream)
            && let Some((&oldest, _)) = self
                .streams
                .iter()
                .min_by_key(|(_, timings)| timings.back().map(|timing| timing.stop))
        {
            self.streams.remove(&oldest);
        }
        let timings = self.streams.entry(stream).or_default();
        let interval = if let Some(previous) = timings.back() {
            if start <= previous.start || stop < previous.stop {
                return;
            }
            Some(start - previous.start)
        } else {
            None
        };
        let capacity = if self.low_enabled && self.selected == Some(stream) {
            16384
        } else {
            MAX_TIMINGS
        };
        while timings.len() >= capacity {
            timings.pop_front();
        }
        timings.push_back(Timing {
            start,
            stop,
            interval,
        });
    }

    fn measure(
        &mut self,
        now: u64,
        interval: Duration,
        mut emit: impl FnMut(u64, [Option<f64>; SENSOR_COUNT]),
    ) -> bool {
        // Allow for ETW delivery latency and keep the preceding second for rolling FPS.
        let oldest = now.saturating_sub(2 * self.frequency);
        let extended = self.low_enabled.then_some(self.selected).flatten();
        self.streams.retain(|stream, timings| {
            let retention = if extended == Some(*stream) { 10 } else { 1 };
            while timings
                .front()
                .is_some_and(|frame| frame.stop < oldest.saturating_sub(retention * self.frequency))
            {
                timings.pop_front();
            }
            timings.back().is_some_and(|frame| frame.stop >= oldest)
        });
        let Some(latest) = self
            .streams
            .values()
            .filter_map(|frames| frames.back())
            .map(|f| f.stop)
            .max()
        else {
            return false;
        };
        let cutoff = latest.saturating_sub(self.frequency);
        let (&stream, timings) = self
            .streams
            .iter()
            .max_by_key(|(stream, frames)| {
                let recent = frames.len() - frames.partition_point(|f| f.stop < cutoff);
                (
                    recent,
                    Some(**stream) == self.selected,
                    frames.back().map(|f| f.stop),
                )
            })
            .expect("ao menos uma apresentação");
        if self.selected != Some(stream) {
            self.selected = Some(stream);
            self.peak_window = None;
        }
        let first = timings
            .partition_point(|f| self.consumed.is_some_and(|last| (f.stop, f.start) <= last));
        if first == timings.len() {
            return true;
        }
        let width = ((u128::from(self.frequency) * interval.as_millis()) / 1000).max(1) as u64;
        let to_ms = |ticks: u64| ticks as f64 * 1000.0 / self.frequency as f64;
        let mut left = timings
            .partition_point(|f| f.stop < timings[first].stop.saturating_sub(self.frequency));
        let mut sum = 0;
        let mut count = 0usize;
        for f in timings.range(left..first) {
            if let Some(delta) = f.interval {
                sum += delta;
                count += 1;
            }
        }
        for i in first..timings.len() {
            let f = &timings[i];
            while timings[left].stop < f.stop.saturating_sub(self.frequency) {
                if let Some(delta) = timings[left].interval {
                    sum -= delta;
                    count -= 1;
                }
                left += 1;
            }
            if let Some(delta) = f.interval {
                sum += delta;
                count += 1;
            }
            if self
                .peak_window
                .as_ref()
                .is_none_or(|w| w.width != width || f.stop - w.boundary >= width)
            {
                // Align subsequent buckets to the original cadence, even if the
                // first Present in each bucket lands a few milliseconds late.
                // Keep the actual event time for the plotted point and skip gaps.
                let boundary = self
                    .peak_window
                    .as_ref()
                    .filter(|w| w.width == width)
                    .map_or(f.stop, |w| f.stop - (f.stop - w.boundary) % width);
                self.peak_window = Some(PeakWindow {
                    boundary,
                    start: f.stop,
                    width,
                    interval: None,
                    wait: 0,
                    busy_ticks: 0,
                    frames: 0,
                });
            }
            let window = self.peak_window.as_mut().expect("janela de apresentações");
            window.interval = window.interval.max(f.interval);
            window.wait = window.wait.max(f.stop - f.start);
            if let Some(delta) = f.interval {
                window.busy_ticks += overlap(&mut self.busy, f.start - delta, f.start);
                window.frames += 1;
            }
            if timings
                .get(i + 1)
                .is_none_or(|next| next.stop - window.boundary >= width)
            {
                let fps = (count > 0).then(|| count as f64 * 1000.0 / to_ms(sum));
                let low = if self.low_enabled {
                    self.deltas.clear();
                    let since = f.start.saturating_sub(10 * self.frequency);
                    self.deltas.extend(
                        timings
                            .range(..=i)
                            .rev()
                            .take_while(|t| t.start >= since)
                            .filter_map(|t| t.interval)
                            .take_while(|&dt| dt < 2 * self.frequency),
                    );
                    low_fps(&mut self.deltas, self.frequency)
                } else {
                    None
                };
                let gpu = (window.busy_ticks > 0 && window.frames > 0)
                    .then(|| to_ms(window.busy_ticks) / f64::from(window.frames));
                emit(
                    window.start,
                    [
                        fps,
                        window.interval.map(to_ms),
                        Some(to_ms(window.wait)),
                        low,
                        gpu,
                    ],
                );
            }
            self.consumed = Some((f.stop, f.start));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn frames_report_the_failing_stage_and_restrict_retries_to_capture_errors() {
        use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
        for code in [ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD] {
            let failure = CaptureFailure::trace("DXGI", io::Error::from_raw_os_error(code as i32));
            let sample = Sample::Unavailable(failure);
            assert!(sample.requires_admin());
            assert_eq!(sample.status(), ACCESS_DENIED);
            assert!(
                sample
                    .diagnostic()
                    .unwrap()
                    .contains(&format!("DXGI · Win32 {code}"))
            );
            assert!(failure.retryable());
        }
        let process = Sample::Unavailable(CaptureFailure::Process(Some(5)));
        assert!(!process.requires_admin());
        assert!(
            process
                .diagnostic()
                .unwrap()
                .contains("OpenProcess · Win32 5")
        );
        assert_eq!(
            Sample::Waiting(WAITING).diagnostic(),
            Some(format!("pendente · {WAITING}"))
        );
        assert!(!Sample::Measured.requires_admin());
    }

    #[test]
    #[ignore = "local Windows ETW diagnostic on the test process only"]
    fn local_frame_recovery_and_diagnostics() {
        let pid = Some(std::process::id());
        let mut sampler = FrameSampler {
            pid,
            attempted: false,
            capture: Err(CaptureFailure::Retryable(CAPTURE_ENDED)),
            retry_at: Some(Instant::now()),
            retry_delay: CAPTURE_RETRY,
            diagnostics: (false, true),
        };
        let sample = sampler.sample(ONE_SECOND, |_, _| {});
        println!("ETW: {} {:?}", sample.status(), sample.diagnostic());
        match sampler.capture {
            Ok(active) => assert!(active.presents.low_enabled),
            Err(error) => {
                assert!(sample.diagnostic().is_some());
                assert_eq!(error.retryable(), sampler.retry_at.is_some());
                assert!(matches!(error, CaptureFailure::Trace { .. }));
            }
        }
    }

    #[test]
    fn retries_busy_and_interrupted_capture_with_a_backoff() {
        let now = Instant::now();
        for failure in [
            CaptureFailure::trace("ETW", io::Error::from_raw_os_error(183)),
            CaptureFailure::trace("DXGI", io::Error::from_raw_os_error(1450)),
            CaptureFailure::Retryable(CAPTURE_ENDED),
        ] {
            let capture = Err(failure);
            let mut sampler = FrameSampler {
                pid: Some(std::process::id()),
                attempted: false,
                retry_at: retry_deadline(&capture, now, CAPTURE_RETRY),
                capture,
                retry_delay: CAPTURE_RETRY,
                diagnostics: (false, false),
            };
            assert_eq!(sampler.retry_at, Some(now + CAPTURE_RETRY));
            assert!(matches!(
                sampler.sample(ONE_SECOND, |_, _| unreachable!()),
                Sample::Unavailable(_)
            ));
            assert_eq!(sampler.retry_at, Some(now + CAPTURE_RETRY));
        }
        assert_eq!(
            retry_deadline(
                &Err(CaptureFailure::Other(PROCESS_ENDED)),
                now,
                CAPTURE_RETRY
            ),
            None
        );
    }

    #[test]
    fn etw_denial_keeps_one_deadline_across_focus_changes_and_resets_after_success() {
        let denied = CaptureFailure::trace("StartTraceW", io::Error::from_raw_os_error(5));
        let mut sampler = FrameSampler::new(Some(123), Err(denied));
        let deadline = sampler.retry_at.unwrap();
        assert!(sampler.take_attempt());
        let standby = FrameSampler::standby(Some(sampler));
        assert_eq!(standby.pid, None);
        assert_eq!(standby.retry_at, Some(deadline));
        let mut next = FrameSampler::target(Some(456), Some(standby));
        assert_eq!(next.pid, Some(456));
        assert_eq!(next.retry_at, Some(deadline));
        assert!(!next.take_attempt());
        assert!(matches!(
            next.sample(ONE_SECOND, |_, _| unreachable!()),
            Sample::Unavailable(_)
        ));
        assert!(!next.take_attempt());
        let mut delay = next.retry_delay;
        for secs in [5, 10, 20, 40, 60, 60] {
            assert_eq!(delay, Duration::from_secs(secs));
            delay = next_retry_delay(delay, false);
        }
        assert_eq!(next_retry_delay(delay, true), CAPTURE_RETRY);
    }

    #[test]
    fn only_a_previously_active_and_quiet_stream_can_suggest_idle() {
        let mut p = Presents::new(1000);
        assert_eq!(p.wait_reason(55_000, 45_001, false), WAITING);
        assert_eq!(p.wait_reason(55_000, 45_000, false), NO_ACTIVITY);
        assert_eq!(p.wait_reason(55_000, 45_000, true), LOCKED);
        present(&mut p, 1, 10, 100, 0);
        present(&mut p, 1, 10, 120, 0);
        assert!(batch(&mut p, 121, ONE_SECOND)[0].1[0].is_some());
        assert!(batch(&mut p, 3000, ONE_SECOND).is_empty());
        assert_eq!(p.wait_reason(10_119, 0, false), NO_FRAMES);
        assert_eq!(p.wait_reason(10_120, 0, false), IDLE);
        pair(&mut p, Runtime::Dxgi, 1, 10, 10_121, 1, (0, -1));
        assert_eq!(p.wait_reason(10_125, 0, false), NO_FRAMES);
        p.clear();
        assert_eq!(p.wait_reason(44_000, 44_000, false), WAITING);
    }

    #[test]
    fn frame_target_follows_focus_without_overriding_manual_modes() {
        assert_eq!(FrameTarget::Foreground.resolve(None, || None), None);
        assert_eq!(
            FrameTarget::Foreground.resolve(Some(10), || Some(20)),
            Some(20)
        );
        assert_eq!(FrameTarget::Foreground.resolve(Some(20), || None), Some(20));
        assert_eq!(
            FrameTarget::Process(30).resolve(Some(20), || unreachable!()),
            Some(30)
        );
        assert_eq!(FrameTarget::Off.resolve(Some(20), || unreachable!()), None);
    }

    fn present(presents: &mut Presents, thread: u32, chain: u64, at: u64, wait: u64) {
        pair(presents, Runtime::Dxgi, thread, chain, at, wait, (0, 0));
    }

    fn pair(
        presents: &mut Presents,
        runtime: Runtime,
        thread_id: u32,
        swap_chain: u64,
        at: u64,
        wait: u64,
        (flags, result): (u32, i32),
    ) {
        for (tick, kind) in [
            (at, PresentKind::Start { swap_chain, flags }),
            (at + wait, PresentKind::Stop { result }),
        ] {
            presents.record(PresentEvent {
                thread_id,
                tick,
                runtime,
                kind,
            });
        }
    }

    fn batch(
        p: &mut Presents,
        now: u64,
        window: Duration,
    ) -> Vec<(u64, [Option<f64>; SENSOR_COUNT])> {
        let mut points = Vec::new();
        p.measure(now, window, |at, readings| points.push((at, readings)));
        points
    }

    #[test]
    fn low_fps_uses_slowest_raw_frames_and_does_not_mix_swap_chains() {
        assert_eq!(low_fps(&mut [10; 99], 1000), None);
        let mut p = Presents::new(1000);
        p.low_enabled = true;
        let mut at = 0;
        for frame in 0..=200 {
            at += match frame {
                2 => 60,
                3 => 40,
                _ => 10,
            };
            present(&mut p, 1, 10, at, 0);
        }
        let points = batch(&mut p, at, ONE_SECOND);
        assert_eq!(points.last().unwrap().1[3], Some(20.0));
        p.clear();
        present(&mut p, 1, 11, at + 1, 0);
        assert_eq!(batch(&mut p, at + 2, ONE_SECOND)[0].1[3], None);
    }

    #[test]
    fn busy_tracks_only_occupied_time_between_presents() {
        let mut p = Presents::new(1000);
        add_span(&mut p.busy, 95, 104);
        add_span(&mut p.busy, 102, 107);
        add_span(&mut p.busy, 109, 111);
        for at in [100, 110, 120] {
            present(&mut p, 1, 10, at, 0);
        }
        assert_eq!(batch(&mut p, 130, ONE_SECOND)[0].1[4], Some(4.5));
    }

    #[test]
    fn delivery_requests_one_buffer_per_fast_refresh_and_follows_interval_changes() {
        let t0 = Instant::now();
        let mut cadence = Cadence::new(t0, ONE_SECOND);
        let mut delivery = Delivery::default();
        assert!(delivery.flush_at(&cadence).is_none());
        cadence.complete(t0);
        for ms in [1000, 200, 100, 500, 1000, 200] {
            let interval = Duration::from_millis(ms);
            cadence.set_interval(interval);
            let deadline = cadence.deadline();
            if ms == 1000 {
                assert!(delivery.flush_at(&cadence).is_none());
                delivery.prepare(deadline, &cadence, || unreachable!());
            } else {
                let due = delivery.flush_at(&cadence).unwrap();
                assert!(due < deadline && due > deadline - interval);
                delivery.prepare(due - Duration::from_millis(1), &cadence, || unreachable!());
                let mut calls = 0;
                delivery.prepare(due, &cadence, || {
                    calls += 1;
                    true
                });
                assert_eq!(calls, 1);
                assert!(delivery.flush_at(&cadence).is_none());
                delivery.prepare(deadline, &cadence, || unreachable!());
            }
            cadence.complete(deadline);
        }
    }

    #[test]
    fn failed_flush_keeps_automatic_delivery_and_retries_with_backoff() {
        let t0 = Instant::now();
        let mut cadence = Cadence::new(t0, Duration::from_millis(200));
        let mut delivery = Delivery::default();
        cadence.complete(t0);
        let late = cadence.deadline() + Duration::from_millis(5);
        delivery.prepare(late, &cadence, || false);
        cadence.complete(late);
        assert!(delivery.flush_at(&cadence).is_none());
        cadence.complete(late + CAPTURE_RETRY);
        let due = delivery.flush_at(&cadence).unwrap();
        delivery.prepare(due, &cadence, || true);
        cadence.complete(cadence.deadline());
        assert!(delivery.flush_at(&cadence).is_some());
    }

    #[test]
    fn fresh_present_readings_follow_the_panel_without_accumulating_frame_delay() {
        // A 31 ms frame does not divide the sampling period. Resetting the
        // bucket clock to the first frame inside each period would drift.
        for ms in [100, 200, 500, 1000] {
            let interval = Duration::from_millis(ms);
            let mut p = Presents::new(1000);
            p.low_enabled = true;
            let mut next = 1;
            for i in 1..=6000 / ms {
                let now = i * ms;
                // The sampling boundary may also deliver the final frame of
                // the previous bucket. It updates the existing history entry.
                while next + 2 <= now {
                    add_span(&mut p.busy, next, next + 3);
                    present(&mut p, 1, 10, next, 2);
                    next += 31;
                }
                let points = batch(&mut p, now, interval);
                assert!((1..=2).contains(&points.len()));
                let &(at, values) = points.last().unwrap();
                assert!(((i - 1) * ms + 3..i * ms + 3).contains(&at));
                if points.len() == 2 {
                    assert!(i > 1 && ((i - 2) * ms + 3..(i - 1) * ms + 3).contains(&points[0].0));
                }
                assert_eq!(values[0], Some(1000.0 / 31.0));
                assert_eq!(values[1], Some(31.0));
                assert_eq!(values[2], Some(2.0));
                if now > 3200 {
                    assert_eq!(values[3], Some(1000.0 / 31.0));
                }
                assert_eq!(values[4], Some(3.0));
                assert!(batch(&mut p, now, interval).is_empty());
            }
        }
    }

    #[test]
    fn delayed_batches_keep_peaks_at_event_time_without_replaying_old_events() {
        let mut p = Presents::new(1000);
        let interval = Duration::from_millis(100);
        present(&mut p, 1, 10, 100, 0);
        assert_eq!(
            batch(&mut p, 100, interval),
            [(100, [None, None, Some(0.0), None, None])]
        );
        for start in [
            180, 196, 212, 228, 244, 260, 276, 292, 308, 324, 340, 356, 372, 388, 404,
        ] {
            present(&mut p, 1, 10, start, 1);
        }
        let points = batch(&mut p, 505, interval);
        assert_eq!(
            points.iter().map(|(at, v)| (*at, v[1])).collect::<Vec<_>>(),
            // Windows start at 100, 200, 300 and 400. Plot the first real
            // completion in each window, even when ETW delivers one batch.
            [
                (100, Some(80.0)),
                (213, Some(16.0)),
                (309, Some(16.0)),
                (405, Some(16.0))
            ]
        );
        assert!(p.measure(605, interval, |_, _| unreachable!()));
        assert!(!p.measure(2500, interval, |_, _| unreachable!()));
    }

    #[test]
    fn changed_cadence_opens_a_new_bucket_and_fps_uses_one_second() {
        let mut p = Presents::new(1000);
        for (start, wait) in [(100, 0), (120, 4), (200, 9), (220, 2)] {
            present(&mut p, 1, 10, start, wait);
        }
        assert_eq!(
            batch(&mut p, 300, ONE_SECOND),
            [(100, [Some(25.0), Some(80.0), Some(9.0), None, None])]
        );
        present(&mut p, 1, 10, 1211, 1);
        let points = batch(&mut p, 1212, Duration::from_millis(100));
        assert_eq!(
            points,
            [(
                1212,
                [Some(2000.0 / 1011.0), Some(991.0), Some(1.0), None, None]
            )]
        );
    }

    #[test]
    fn excludes_test_failed_and_occluded_calls_without_counting_other_chains() {
        let mut presents = Presents::new(1_000);
        present(&mut presents, 1, 10, 100, 3);
        pair(&mut presents, Runtime::Dxgi, 1, 10, 110, 6, (1, 0));
        pair(&mut presents, Runtime::Dxgi, 1, 10, 120, 20, (0, -1));
        pair(
            &mut presents,
            Runtime::Dxgi,
            1,
            10,
            140,
            20,
            (0, 0x087a_0001),
        );
        pair(&mut presents, Runtime::D3d9, 1, 10, 145, 30, (1, 0));
        present(&mut presents, 2, 11, 160, 7);
        present(&mut presents, 1, 10, 200, 2);
        assert_eq!(
            batch(&mut presents, 250, ONE_SECOND).last().map(|p| p.1),
            Some([Some(10.0), Some(100.0), Some(3.0), None, None])
        );
        presents.clear();
        present(&mut presents, 1, 10, 300, 1);
        assert_eq!(
            batch(&mut presents, 350, ONE_SECOND).last().map(|p| p.1),
            Some([None, None, Some(1.0), None, None])
        );
    }
}
