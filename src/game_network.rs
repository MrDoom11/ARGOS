pub(crate) mod custom_ping;
mod etw;
mod icmp;
mod tcp;

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::frames::{ProcessTarget, process_name};

use self::icmp::IcmpRtt;
use self::tcp::TcpRtt;
use crate::kernel_trace::{Event, Trace, TraceError, counter};

pub(crate) fn transfer(event: &Event<'_>) -> Option<(u32, u32)> {
    let (packet, bytes) = etw::network_event(event)?;
    (!packet.remote.ip().to_canonical().is_loopback()).then_some((packet.pid, bytes))
}

const DISCOVERY_INTERVAL: Duration = Duration::from_millis(250);
const TRACE_RETRY: Duration = Duration::from_secs(5);
const MAX_CANDIDATES: usize = 256;
const WINDOW: usize = 6;
const IDLE_SECONDS: u64 = 3;
const TARGET_IDLE_SECONDS: u64 = 15;

pub struct Monitor {
    feed: Arc<Feed>,
    worker: Option<JoinHandle<()>>,
}

struct Feed {
    consumer: thread::Thread,
    state: Mutex<FeedState>,
    changed: Condvar,
}

#[derive(Default)]
struct FeedState {
    interval: Duration,
    request: Request,
    latest: Option<Observation>,
    stopped: bool,
    trace_state: Option<&'static str>,
}

impl FeedState {
    fn publish(&mut self, next: Observation) -> bool {
        // A slow ETW call can consume an entire polling interval. Keep the
        // actual attempt and its timestamp until read, not the cached repeat.
        if next.discovery_error.is_some_and(|e| !e.attempted)
            && self
                .latest
                .as_ref()
                .and_then(|o| o.discovery_error)
                .is_some_and(|e| e.attempted)
        {
            return false;
        }
        self.latest = Some(next);
        true
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Request {
    enabled: bool,
    pid: Option<u32>,
    generation: u64,
}

pub struct Observation {
    pub timestamp: Instant,
    pub target: Option<Target>,
    pub rtt: Rtt,
    pub quality: [Option<f64>; 2],
    pub detail: String,
    pub(crate) requires_admin: bool,
    pub(crate) cooldown: Duration,
    // Separate structured, local errors from the UI label, which may contain an IP.
    pub(crate) discovery_error: Option<DiscoveryError>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DiscoveryError {
    pub(crate) trace: TraceError,
    pub(crate) attempted: bool,
}

enum Failure {
    PermissionDenied(&'static str),
    Other(String),
}

impl Failure {
    fn requires_admin(&self) -> bool {
        matches!(self, Self::PermissionDenied(_))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionDenied(message) => formatter.write_str(message),
            Self::Other(message) => formatter.write_str(message),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Rtt {
    Timeout,
    Backoff,
    Pending,
    Unavailable,
    Milliseconds(f64),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Target {
    pid: u32,
    transport: Transport,
    local: SocketAddr,
    remote: SocketAddr,
}

impl Target {
    pub(crate) fn method(self) -> &'static str {
        match self.transport {
            Transport::Tcp => "TCP",
            Transport::Udp => "ICMP",
        }
    }

    pub fn remote_ip(self) -> IpAddr {
        self.remote.ip().to_canonical()
    }

    fn label(self) -> String {
        match self.transport {
            Transport::Tcp => self.remote.to_string(),
            Transport::Udp => self.remote_ip().to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum Transport {
    Tcp,
    Udp,
}

#[derive(Clone, Copy, Default)]
enum GameProfile {
    #[default]
    Generic,
    Warframe,
    Elite,
}

impl GameProfile {
    fn from_process(pid: u32) -> Self {
        match process_name(pid)
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("warframe.x64.exe") => Self::Warframe,
            Some("elitedangerous64.exe") => Self::Elite,
            _ => Self::Generic,
        }
    }

    fn preferred_udp_port(self, port: u16) -> bool {
        match self {
            // These local ports are hints. Both games can use other ports.
            Self::Warframe => matches!(
                port,
                4950 | 4955 | 4960 | 4965 | 4970 | 4975 | 4980 | 4985 | 4990 | 4995
            ),
            Self::Elite => (5100..=5200).contains(&port),
            Self::Generic => false,
        }
    }
}

struct Packet {
    pid: u32,
    transport: Transport,
    local: SocketAddr,
    remote: SocketAddr,
    inbound: bool,
}

impl Feed {
    fn new(interval: Duration) -> Self {
        Self {
            consumer: thread::current(),
            state: Mutex::new(FeedState {
                interval,
                request: Request {
                    enabled: true,
                    ..Default::default()
                },
                ..Default::default()
            }),
            changed: Condvar::new(),
        }
    }
}

// Notifications for a new interval must reschedule the current wait without
// restarting discovery, cancelling a probe or sending a second probe early.
fn wait_for_next<'a, T>(
    changed: &Condvar,
    mut state: MutexGuard<'a, T>,
    started: Instant,
    interval: impl Fn(&T) -> Option<Duration>,
) -> MutexGuard<'a, T> {
    while let Some(delay) = interval(&state) {
        let remaining = delay.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        state = changed
            .wait_timeout(state, remaining)
            .expect("intervalo do ping")
            .0;
    }
    state
}

impl Monitor {
    pub fn start(interval: Duration) -> Result<Self, String> {
        let feed = Arc::new(Feed::new(interval));
        let worker_feed = Arc::clone(&feed);
        let worker = thread::Builder::new()
            .name("argos-game-network".to_owned())
            .spawn(move || collect(&worker_feed))
            .map_err(|error| format!("Não foi possível iniciar o monitor de rede ({error})."))?;
        Ok(Self {
            feed,
            worker: Some(worker),
        })
    }

    pub fn set_interval(&self, interval: Duration) {
        self.feed.state.lock().expect("intervalo do ping").interval = interval;
        self.feed.changed.notify_one();
    }

    pub fn set_target(&self, enabled: bool, pid: Option<u32>) {
        let pid = if enabled { pid } else { None };
        let mut state = self.feed.state.lock().expect("alvo da latência");
        if state.request.pid != pid || state.request.enabled != enabled {
            state.request.enabled = enabled;
            state.request.pid = pid;
            state.request.generation = state.request.generation.wrapping_add(1);
            state.latest = None;
            state.trace_state = None;
            self.feed.changed.notify_one();
        }
    }

    pub fn try_recv(&self) -> Option<Observation> {
        self.feed.state.lock().ok()?.latest.take()
    }

    pub fn log_state(&self) -> &'static str {
        self.feed
            .state
            .lock()
            .ok()
            .and_then(|s| s.trace_state)
            .unwrap_or("sem sessão confirmada")
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.feed.state.lock().expect("alvo da latência").stopped = true;
        self.feed.changed.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn collect(feed: &Feed) {
    let mut worker = Worker::new();
    let mut quality = Quality::default();
    let mut source = None;
    let mut state = feed.state.lock().expect("alvo da latência");
    while !state.stopped {
        let request = state.request;
        drop(state);

        let started = Instant::now();
        let mut observation = worker.sample(started, request, |target| {
            let mut state = feed.state.lock().expect("alvo da latência");
            if !state.stopped && state.request == request {
                state.latest = Some(observation(
                    Some(target),
                    Rtt::Pending,
                    format!("{} · aguardando medição", target.label()),
                ));
                feed.consumer.unpark();
            }
        });
        state = feed.state.lock().expect("alvo da latência");
        if state.stopped || state.request != request {
            continue;
        }
        state.trace_state = if worker.trace.is_some() {
            Some(if request.pid.is_none() {
                "sessão preparada sem alvo"
            } else if matches!(observation.rtt, Rtt::Backoff) || !observation.cooldown.is_zero() {
                "sessão ativa · pausa ICMP anterior ao log"
            } else {
                "sessão ativa"
            })
        } else if worker.retry_at > Instant::now() {
            Some("espera anterior ao log")
        } else {
            None
        };
        let new_source = observation.target.map(|target| (request, target));
        let changed = source != new_source;
        if changed {
            source = new_source;
            quality = Quality::default();
        }
        observation.quality = quality.record(
            observation.rtt,
            observation
                .target
                .is_some_and(|t| t.transport == Transport::Udp),
        );
        if matches!(observation.rtt, Rtt::Timeout) && observation.quality[1].is_none() {
            observation
                .detail
                .push_str(" ICMP na janela. Perda da partida desconhecida.");
        }
        if !observation.cooldown.is_zero() {
            observation
                .detail
                .push_str(&format!(" · pausa de {} s", observation.cooldown.as_secs()));
        }
        if let Some(target) = observation.target
            && matches!(observation.rtt, Rtt::Milliseconds(_) | Rtt::Timeout)
        {
            let level = confidence(target.method(), quality.replies, quality.missing, 1);
            if quality.replies == 0 {
                observation.detail.push_str(" · sem medição de latência");
            } else {
                observation.detail.push_str(" · confiança ");
                observation.detail.push_str(level);
                observation.detail.push_str(" no trecho");
            }
        }
        let discovering = observation.target.is_none() && matches!(observation.rtt, Rtt::Pending);
        // A scheduled pause is not a measurement. Keep discovering new
        // destinations without overwriting an unread timeout or waking the UI.
        if request.pid.is_some()
            && (changed || !matches!(observation.rtt, Rtt::Backoff))
            && state.publish(observation)
        {
            feed.consumer.unpark();
        }
        let same_request = |state: &FeedState| !state.stopped && state.request == request;
        state = if request.pid.is_none() && (!request.enabled || worker.trace.is_some()) {
            feed.changed
                .wait_while(state, |s| same_request(s))
                .expect("alvo da latência")
        } else {
            wait_for_next(&feed.changed, state, started, |s| {
                same_request(s).then_some(if request.pid.is_none() {
                    TRACE_RETRY
                } else if discovering {
                    s.interval.min(DISCOVERY_INTERVAL)
                } else {
                    s.interval
                })
            })
        };
    }
}

struct Worker {
    started: Instant,
    discovery: Arc<Mutex<Discovery>>,
    trace: Option<Trace>,
    retry_at: Instant,
    trace_error: Option<TraceError>,
    measurement: Option<(Target, Measurement)>,
    request: Request,
    process: Option<io::Result<ProcessTarget>>,
}

impl Worker {
    fn new() -> Self {
        let started = Instant::now();
        Self {
            started,
            discovery: Arc::new(Mutex::new(Discovery::default())),
            trace: None,
            retry_at: started,
            trace_error: None,
            measurement: None,
            request: Request::default(),
            process: None,
        }
    }

    fn sample(
        &mut self,
        now: Instant,
        request: Request,
        report_target: impl FnOnce(Target),
    ) -> Observation {
        if self.request != request {
            self.request = request;
            self.process = request.pid.map(ProcessTarget::open);
            self.measurement = None;
            let profile = request
                .pid
                .map_or(GameProfile::Generic, GameProfile::from_process);
            let mut discovery = self.discovery.lock().expect("descoberta de rede");
            discovery.set_pid(request.pid);
            discovery.profile = profile;
        }
        if !request.enabled {
            self.clear();
            return observation(None, Rtt::Pending, "Ping desativado");
        }
        let unavailable = match &self.process {
            None => Some((Rtt::Pending, "Aguardando um aplicativo.".to_owned())),
            Some(Err(error)) => Some((
                Rtt::Unavailable,
                format!("Não foi possível acompanhar o aplicativo ({error})."),
            )),
            Some(Ok(process)) if !process.is_running() => Some((
                Rtt::Unavailable,
                "O aplicativo selecionado foi encerrado.".to_owned(),
            )),
            Some(Ok(_)) => None,
        };
        if let Some((rtt, detail)) = unavailable {
            self.measurement = None;
            self.discovery
                .lock()
                .expect("descoberta de rede")
                .set_pid(None);
            // A gap between applications is not a disable request. Ignore
            // packets while idle and keep the logger and its retry deadline.
            let _ = self.ensure_trace(now, None);
            return observation(None, rtt, detail);
        }

        let current = self.measurement.as_ref().map(|(target, _)| *target);
        let capture = self.ensure_trace(now, current);
        let tick = self.started.elapsed().as_secs();
        let (target, saw_traffic, cooling) = {
            let mut discovery = self.discovery.lock().expect("descoberta de rede");
            discovery.expire(tick, current);
            let target = if capture.is_ok() {
                discovery.select(tick, current)
            } else {
                discovery.retained_target(current)
            };
            let cooling = target.is_some_and(|t| discovery.probes.waiting(t, now));
            (target, !discovery.candidates.is_empty(), cooling)
        };
        if let Err(discovery_error) = capture {
            let error = etw::trace_failure(discovery_error.trace);
            if target.is_none() {
                self.measurement = None;
            }
            let detail = if let Some(target) = target {
                format!("{} · {error}", target.label())
            } else {
                error.to_string()
            };
            return Observation {
                requires_admin: error.requires_admin(),
                discovery_error: Some(discovery_error),
                ..observation(target, Rtt::Unavailable, detail)
            };
        }
        let Some(target) = target else {
            self.measurement = None;
            let detail = if saw_traffic {
                "Tráfego observado · aguardando confirmação do destino"
            } else {
                "Aguardando tráfego de rede do aplicativo"
            };
            return observation(None, Rtt::Pending, detail);
        };
        if current != Some(target) {
            if !cooling {
                report_target(target);
            }
            self.measurement = Some((target, Measurement::new(target)));
        }
        if cooling {
            let detail = if current != Some(target) {
                format!("{} · sonda ICMP em pausa", target.label())
            } else {
                String::new()
            };
            return observation(Some(target), Rtt::Backoff, detail);
        }
        let (_, measurement) = self.measurement.as_mut().expect("destino selecionado");
        let (source, result) = measurement.sample();
        let prefix = format!("{} · {source}", target.label());
        let mut reading = match result {
            Ok(Some(rtt_ms)) => observation(Some(target), Rtt::Milliseconds(rtt_ms), prefix),
            Ok(None) if target.transport == Transport::Udp => observation(
                Some(target),
                Rtt::Timeout,
                format!("{prefix} · sem resposta"),
            ),
            Ok(None) => observation(
                Some(target),
                Rtt::Pending,
                format!("{prefix} · aguardando amostra"),
            ),
            Err(error) => Observation {
                requires_admin: error.requires_admin(),
                ..observation(
                    Some(target),
                    Rtt::Unavailable,
                    format!("{prefix} · {error}"),
                )
            },
        };
        if target.transport == Transport::Udp {
            reading.cooldown = self
                .discovery
                .lock()
                .expect("descoberta de rede")
                .probes
                .observe(target, reading.rtt, reading.timestamp);
        }
        reading
    }

    fn trace_failed(&mut self, now: Instant, trace: TraceError) -> DiscoveryError {
        self.retry_at = now + TRACE_RETRY;
        self.trace_error = Some(trace);
        DiscoveryError {
            trace,
            attempted: true,
        }
    }

    fn ensure_trace(
        &mut self,
        now: Instant,
        current: Option<Target>,
    ) -> Result<(), DiscoveryError> {
        if let Some(trace) = &self.trace {
            if trace.is_running() {
                if trace.take_loss() {
                    self.discovery
                        .lock()
                        .expect("descoberta de rede")
                        .reset_scores(current);
                    return Err(DiscoveryError {
                        trace: TraceError {
                            stage: "eventos de rede perdidos",
                            code: None,
                        },
                        attempted: true,
                    });
                }
                return Ok(());
            }
            let error = self.trace.take().expect("sessão encerrada").stopped();
            self.discovery
                .lock()
                .expect("descoberta de rede")
                .reset_scores(current);
            return Err(self.trace_failed(now, error));
        }
        if now < self.retry_at
            && let Some(trace) = self.trace_error
        {
            return Err(DiscoveryError {
                trace,
                attempted: false,
            });
        }

        let discovery = Arc::clone(&self.discovery);
        let started = self.started;
        match etw::start(move |timestamp, packet| {
            if let Ok(mut discovery) = discovery.try_lock() {
                discovery.record_event(timestamp, started.elapsed().as_secs(), packet);
            }
        }) {
            Ok(trace) => {
                self.trace = Some(trace);
                self.trace_error = None;
                Ok(())
            }
            Err(error) => Err(self.trace_failed(now, error)),
        }
    }

    fn clear(&mut self) {
        self.trace = None;
        self.trace_error = None;
        self.measurement = None;
        let mut discovery = self.discovery.lock().expect("descoberta de rede");
        discovery.set_pid(None);
        self.retry_at = Instant::now();
    }
}

fn observation(target: Option<Target>, rtt: Rtt, detail: impl Into<String>) -> Observation {
    Observation {
        timestamp: Instant::now(),
        target,
        rtt,
        quality: [None; 2],
        detail: detail.into(),
        requires_admin: false,
        cooldown: Duration::ZERO,
        discovery_error: None,
    }
}

// Describes the observations for one destination, never its role in the game.
pub(crate) fn confidence(method: &str, replies: u64, missing: u64, segments: u64) -> &'static str {
    let coverage = replies as f64 / (replies as f64 + missing as f64).max(1.);
    if replies == 0 {
        "sem medição"
    } else if !matches!(method, "ICMP" | "TCP") || segments == 0 {
        "indeterminada"
    } else if replies < 10 || coverage < 0.8 {
        "baixa"
    } else if method == "ICMP" && replies >= 30 && coverage >= 0.95 && segments == 1 {
        "alta"
    } else {
        "moderada"
    }
}

#[test]
fn confidence_distinguishes_coverage_method_and_continuity() {
    assert_eq!(confidence("ICMP", 0, 74, 3), "sem medição");
    assert_eq!(confidence("ICMP", 136, 64, 1), "baixa");
    assert_eq!(confidence("ICMP", 9, 0, 1), "baixa");
    assert_eq!(confidence("ICMP", 40, 10, 1), "moderada");
    assert_eq!(confidence("ICMP", 100, 0, 2), "moderada");
    assert_eq!(confidence("TCP", 50, 0, 1), "moderada");
    assert_eq!(confidence("ICMP", 38, 2, 1), "alta");
    assert_eq!(confidence("?", 50, 0, 1), "indeterminada");
}

// Compute before the latest-sample mailbox, so a slow UI cannot hide a timeout.
#[derive(Default)]
struct Quality {
    attempts: std::collections::VecDeque<Option<f64>>,
    replies: u64,
    missing: u64,
}

impl Quality {
    fn record(&mut self, rtt: Rtt, icmp: bool) -> [Option<f64>; 2] {
        match rtt {
            Rtt::Milliseconds(ms) if ms.is_finite() && ms >= 0. => self.replies += 1,
            Rtt::Backoff => (),
            _ => self.missing += 1,
        }
        let sample = match rtt {
            Rtt::Milliseconds(ms) if ms.is_finite() && ms >= 0.0 => Some(ms),
            Rtt::Timeout if icmp => None,
            _ => return [None; 2],
        };
        if self.attempts.len() == 30 {
            self.attempts.pop_front();
        }
        self.attempts.push_back(sample);
        let mut last: Option<f64> = None;
        let mut changes = 0;
        let mut total = 0.0;
        let mut lost = 0;
        for &value in &self.attempts {
            if value.is_none() {
                lost += 1;
            }
            if let (Some(a), Some(b)) = (last, value) {
                total += (a - b).abs();
                changes += 1;
            }
            last = value;
        }
        [
            (changes > 0 && sample.is_some()).then(|| total / f64::from(changes)),
            // A silent host gives us no baseline for measuring ICMP loss.
            (icmp && (lost as usize) < self.attempts.len())
                .then(|| 100.0 * f64::from(lost) / self.attempts.len() as f64),
        ]
    }
}

#[test]
fn silent_destination_is_unknown_until_it_answers_again() {
    let mut q = Quality::default();
    assert_eq!(q.record(Rtt::Timeout, true), [None, None]);
    assert_eq!(q.record(Rtt::Milliseconds(6.), true)[1], Some(50.));
    for _ in 0..30 {
        q.record(Rtt::Timeout, true);
    }
    assert_eq!(q.record(Rtt::Timeout, true), [None, None]);
    assert_eq!(q.record(Rtt::Milliseconds(7.), true)[1], Some(2900. / 30.));
}

#[test]
fn quality_counts_only_timeouts_and_never_invents_tcp_loss() {
    let mut q = Quality::default();
    assert_eq!(q.record(Rtt::Pending, true), [None, None]);
    assert_eq!(q.record(Rtt::Milliseconds(0.0), true), [None, Some(0.0)]);
    assert_eq!(q.record(Rtt::Unavailable, true), [None, None]);
    assert_eq!(
        q.record(Rtt::Milliseconds(6.0), true),
        [Some(6.0), Some(0.0)]
    );
    assert_eq!(q.record(Rtt::Timeout, true), [None, Some(100.0 / 3.0)]);
    for _ in 0..30 {
        q.record(Rtt::Milliseconds(4.0), true);
    }
    assert_eq!(
        q.record(Rtt::Milliseconds(4.0), true),
        [Some(0.0), Some(0.0)]
    );
    assert_eq!(q.record(Rtt::Milliseconds(4.0), false), [Some(0.0), None]);
}

enum Measurement {
    Tcp(TcpRtt),
    Icmp(IcmpRtt),
}

impl Measurement {
    fn new(target: Target) -> Self {
        match target.transport {
            Transport::Tcp => Self::Tcp(TcpRtt::new(target)),
            Transport::Udp => Self::Icmp(IcmpRtt::new(target)),
        }
    }

    fn sample(&mut self) -> (&'static str, Result<Option<f64>, Failure>) {
        match self {
            Self::Tcp(rtt) => ("RTT TCP", rtt.sample()),
            Self::Icmp(rtt) => (
                "UDP observado · sonda ICMP",
                rtt.sample().map_err(Failure::Other),
            ),
        }
    }
}

// Independent of the short traffic window. Hopping between relays must
// not rearm a silent host. Keys include the process and source interface.
#[derive(Default)]
struct ProbeSchedule(HashMap<Target, (u8, Instant)>);

impl ProbeSchedule {
    fn delay(misses: u8) -> Duration {
        Duration::from_secs(match misses {
            0..=4 => 0,
            5..=8 => 2 << (misses - 5),
            _ => 30,
        })
    }

    fn waiting(&self, target: Target, now: Instant) -> bool {
        self.0
            .get(&target)
            .is_some_and(|&(n, last)| now.saturating_duration_since(last) < Self::delay(n))
    }

    fn silent(&self, target: Target) -> bool {
        self.0.get(&target).is_some_and(|&(n, _)| n >= 5)
    }

    fn observe(&mut self, target: Target, rtt: Rtt, now: Instant) -> Duration {
        match rtt {
            Rtt::Milliseconds(_) => {
                self.0.remove(&target);
            }
            Rtt::Timeout => {
                if self.0.len() >= MAX_CANDIDATES
                    && !self.0.contains_key(&target)
                    && let Some((&oldest, _)) = self.0.iter().min_by_key(|(_, (_, at))| *at)
                {
                    self.0.remove(&oldest);
                }
                let state = self.0.entry(target).or_insert((0, now));
                *state = (state.0.saturating_add(1), now);
                return Self::delay(state.0);
            }
            _ => (),
        }
        Duration::ZERO
    }
}

#[derive(Default)]
struct Discovery {
    pid: Option<u32>,
    since: i64,
    profile: GameProfile,
    candidates: HashMap<Target, Candidate>,
    probes: ProbeSchedule,
}

impl Discovery {
    fn set_pid(&mut self, pid: Option<u32>) {
        self.pid = pid;
        self.since = counter();
        self.candidates.clear();
        self.probes.0.clear();
    }

    fn record_event(&mut self, timestamp: i64, tick: u64, packet: Packet) {
        // A delayed batch may still match the PID after A → B → A.
        if timestamp >= self.since {
            self.record(tick, packet);
        }
    }

    fn record(&mut self, tick: u64, packet: Packet) {
        if self.pid != Some(packet.pid) {
            return;
        }
        let remote = packet.remote.ip().to_canonical();
        if packet.remote.port() == 0
            || remote.is_unspecified()
            || remote.is_loopback()
            || remote.is_multicast()
            || matches!(remote, IpAddr::V4(ip) if ip.is_broadcast() || ip.is_link_local())
            || matches!(remote, IpAddr::V6(ip) if ip.is_unicast_link_local())
        {
            return;
        }
        let (local, remote) = match packet.transport {
            // ICMP measures a path to an address regardless of the game's UDP
            // ports. Keep interfaces separate so the probe can use the source IP.
            Transport::Udp => (
                SocketAddr::new(packet.local.ip().to_canonical(), 0),
                SocketAddr::new(remote, 0),
            ),
            Transport::Tcp => (packet.local, packet.remote),
        };
        let target = Target {
            pid: packet.pid,
            transport: packet.transport,
            local,
            remote,
        };
        let preferred_port = packet.transport == Transport::Udp
            && self.profile.preferred_udp_port(packet.local.port());
        if let Some(candidate) = self.candidates.get_mut(&target) {
            candidate.record(tick, packet.inbound, preferred_port);
        } else if self.candidates.len() < MAX_CANDIDATES {
            let mut candidate = Candidate::default();
            candidate.record(tick, packet.inbound, preferred_port);
            self.candidates.insert(target, candidate);
        }
    }

    fn expire(&mut self, tick: u64, current: Option<Target>) {
        let now = Instant::now();
        self.probes
            .0
            .retain(|_, (_, at)| now.saturating_duration_since(*at) < Duration::from_secs(90));
        self.candidates.retain(|target, candidate| {
            let lifetime = if Some(*target) == current {
                TARGET_IDLE_SECONDS
            } else if target.transport == Transport::Udp {
                WINDOW as u64
            } else {
                IDLE_SECONDS
            };
            tick.saturating_sub(candidate.last_tick) < lifetime
        });
    }

    fn reset_scores(&mut self, current: Option<Target>) {
        self.candidates.retain(|target, candidate| {
            if Some(*target) == current {
                candidate.buckets.fill(Bucket::default());
                true
            } else {
                false
            }
        });
    }

    fn retained_target(&self, current: Option<Target>) -> Option<Target> {
        current.filter(|target| self.candidates.contains_key(target))
    }

    fn select(&self, tick: u64, current: Option<Target>) -> Option<Target> {
        let current = self.retained_target(current);
        let score = |target: Target, candidate: &Candidate| {
            let mut score = candidate.score(tick, target.transport)?;
            // Use response history only between comparable UDP streams.
            // It must never promote a less active stream or a TCP side channel.
            if score.udp && self.probes.silent(target) {
                score.balanced_packets = score.balanced_packets.div_ceil(2);
                score.usable = false;
            }
            Some(score)
        };
        let Some((best, best_score)) = self
            .candidates
            .iter()
            .filter_map(|(&target, candidate)| {
                score(target, candidate).map(|score| (target, score))
            })
            .max_by_key(|&(target, score)| (score, target))
        else {
            return current;
        };
        if let Some(current) = current
            && let Some(current_score) = self
                .candidates
                .get(&current)
                .and_then(|candidate| score(current, candidate))
            && !best_score.clearly_better_than(current_score)
        {
            return Some(current);
        }
        Some(best)
    }
}

#[derive(Default)]
struct Candidate {
    buckets: [Bucket; WINDOW],
    last_tick: u64,
}

#[derive(Clone, Copy, Default)]
struct Bucket {
    tick: u64,
    sent: u16,
    received: u16,
    preferred_port: bool,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Score {
    confirmed: bool,
    active: u8,
    udp: bool,
    balanced_packets: u32,
    usable: bool,
    preferred_port: bool,
}

impl Score {
    fn clearly_better_than(self, current: Self) -> bool {
        let rank = (self.confirmed, self.active, self.udp);
        let current_rank = (current.confirmed, current.active, current.udp);
        rank > current_rank
            || (rank == current_rank
                && ((self.usable
                    && !current.usable
                    && self.balanced_packets >= current.balanced_packets)
                    || self.balanced_packets >= current.balanced_packets * 2 + 6
                    || (self.preferred_port
                        && !current.preferred_port
                        && self.balanced_packets == current.balanced_packets)))
    }
}

impl Candidate {
    fn record(&mut self, tick: u64, inbound: bool, preferred_port: bool) {
        self.last_tick = tick;
        let bucket = &mut self.buckets[(tick % WINDOW as u64) as usize];
        if bucket.tick != tick {
            *bucket = Bucket {
                tick,
                ..Bucket::default()
            };
        }
        bucket.preferred_port |= preferred_port;
        let count = if inbound {
            &mut bucket.received
        } else {
            &mut bucket.sent
        };
        *count = count.saturating_add(1);
    }

    fn score(&self, tick: u64, transport: Transport) -> Option<Score> {
        if tick.saturating_sub(self.last_tick) >= IDLE_SECONDS {
            return None;
        }
        let mut sent_seconds = 0;
        let mut received_seconds = 0;
        let mut sent = 0;
        let mut received = 0;
        let mut preferred_port = false;
        for bucket in &self.buckets {
            if tick.saturating_sub(bucket.tick) < WINDOW as u64 {
                sent_seconds += u8::from(bucket.sent != 0);
                received_seconds += u8::from(bucket.received != 0);
                sent += u32::from(bucket.sent);
                received += u32::from(bucket.received);
                preferred_port |= bucket.preferred_port;
            }
        }
        let active = sent_seconds.min(received_seconds);
        let balanced_packets = sent.min(received);
        let udp = transport == Transport::Udp;
        let confirmed = balanced_packets >= 3 || (udp && active >= 2);
        (confirmed || (udp && balanced_packets >= 1 && sent + received >= 4)).then_some(Score {
            confirmed,
            active,
            udp,
            preferred_port,
            balanced_packets,
            usable: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(port: u16, transport: Transport, inbound: bool) -> Packet {
        packet_to(2, port, transport, inbound)
    }

    fn packet_to(host: u8, port: u16, transport: Transport, inbound: bool) -> Packet {
        Packet {
            pid: 1,
            transport,
            local: "192.0.2.1:50000".parse().unwrap(),
            remote: SocketAddr::from(([192, 0, 2, host], port)),
            inbound,
        }
    }

    fn exchange(discovery: &mut Discovery, tick: u64, port: u16, transport: Transport) {
        exchange_with(discovery, tick, 2, port, transport);
    }

    fn exchange_with(
        discovery: &mut Discovery,
        tick: u64,
        host: u8,
        port: u16,
        transport: Transport,
    ) {
        for _ in 0..2 {
            discovery.record(tick, packet_to(host, port, transport, false));
            discovery.record(tick, packet_to(host, port, transport, true));
        }
    }

    #[test]
    fn icmp_backoff_follows_the_destination_and_only_counts_timeouts() {
        let mut d = Discovery::default();
        d.set_pid(Some(1));
        for tick in 0..2 {
            exchange(&mut d, tick, 4950, Transport::Udp);
        }
        let target = d.select(1, None).unwrap();
        let mut at = Instant::now();
        let mut quality = Quality::default();
        for seconds in [0, 0, 0, 0, 2, 4, 8, 16, 30, 30] {
            let delay = d.probes.observe(target, Rtt::Timeout, at);
            assert_eq!(delay, Duration::from_secs(seconds));
            assert_eq!(quality.record(Rtt::Timeout, true), [None; 2]);
            for rtt in [Rtt::Backoff, Rtt::Pending, Rtt::Unavailable] {
                d.probes.observe(target, rtt, at);
                assert_eq!(quality.record(rtt, true), [None; 2]);
            }
            if seconds != 0 {
                assert!(
                    d.probes
                        .waiting(target, at + delay - Duration::from_millis(1))
                );
            }
            at += delay;
            assert!(!d.probes.waiting(target, at));
        }
        assert_eq!(quality.attempts.len(), 10);
        d.expire(22, None);
        assert!(d.candidates.is_empty() && d.probes.silent(target));
        d.probes.observe(target, Rtt::Milliseconds(14.), at);
        assert!(!d.probes.silent(target));
        assert_eq!(d.probes.observe(target, Rtt::Timeout, at), Duration::ZERO);
        d.set_pid(Some(2));
        assert!(d.probes.0.is_empty());
    }

    #[test]
    fn comparable_udp_stream_can_replace_a_silent_one_but_tcp_cannot() {
        let mut d = Discovery::default();
        d.set_pid(Some(1));
        for tick in 0..3 {
            exchange(&mut d, tick, 4950, Transport::Udp);
            exchange_with(&mut d, tick, 4, 443, Transport::Tcp);
        }
        let current = d.select(2, None).unwrap();
        assert_eq!(current.transport, Transport::Udp);
        for _ in 0..5 {
            d.probes.observe(current, Rtt::Timeout, Instant::now());
        }
        assert_eq!(d.select(2, Some(current)), Some(current));
        for tick in 0..2 {
            exchange_with(&mut d, tick, 3, 4955, Transport::Udp);
        }
        assert_eq!(d.select(2, Some(current)), Some(current));
        exchange_with(&mut d, 2, 3, 4955, Transport::Udp);
        let other = d.select(2, Some(current)).unwrap();
        assert_eq!(other.remote_ip(), IpAddr::from([192, 0, 2, 3]));
        assert!(!d.probes.waiting(other, Instant::now()));
        assert!(d.probes.waiting(current, Instant::now()));
    }

    #[test]
    fn selects_sustained_bidirectional_traffic_and_ignores_untracked_processes() {
        let mut discovery = Discovery::default();
        exchange(&mut discovery, 0, 443, Transport::Tcp);
        assert!(discovery.candidates.is_empty());
        discovery.set_pid(Some(1));

        for tick in 0..3 {
            for _ in 0..20 {
                discovery.record(tick, packet(27015, Transport::Udp, false));
            }
            for inbound in [false, true] {
                let mut other = packet(27016, Transport::Udp, inbound);
                other.pid = 2;
                discovery.record(tick, other);
            }
        }
        exchange(&mut discovery, 2, 443, Transport::Tcp);
        assert_eq!(discovery.select(2, None), None);
        exchange(&mut discovery, 3, 443, Transport::Tcp);
        let target = discovery.select(3, None).unwrap();
        assert_eq!(target.pid, 1);
        assert_eq!(target.remote.port(), 443);
        assert_eq!(target.remote_ip(), IpAddr::from([192, 0, 2, 2]));
    }

    #[test]
    fn identifies_a_destination_in_the_first_bidirectional_batch() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for _ in 0..3 {
            discovery.record(0, packet(27015, Transport::Udp, false));
        }
        assert!(discovery.select(0, None).is_none());
        discovery.record(0, packet(27015, Transport::Udp, true));
        assert_eq!(
            discovery.select(0, None).unwrap().remote_ip(),
            IpAddr::from([192, 0, 2, 2])
        );
    }

    #[test]
    fn udp_combines_ports_across_the_same_ip_after_a_sparse_response() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for _ in 0..3 {
            discovery.record(0, packet(4950, Transport::Udp, false));
        }
        discovery.expire(4, None);
        discovery.record(4, packet_to(3, 4955, Transport::Udp, true));
        assert!(discovery.select(4, None).is_none());
        let mut reply = packet(4955, Transport::Udp, true);
        reply.local = "192.0.2.4:50001".parse().unwrap();
        discovery.record(4, reply);
        assert!(discovery.select(4, None).is_none());
        let mut reply = packet(4955, Transport::Udp, true);
        reply.local.set_port(50001);
        discovery.record(4, reply);
        let selected = discovery.select(4, None).unwrap();
        assert_eq!(selected.remote, "192.0.2.2:0".parse().unwrap());
        assert_eq!(selected.local, "192.0.2.1:0".parse().unwrap());
    }

    #[test]
    fn tcp_counts_only_the_packets_from_the_same_connection() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for _ in 0..3 {
            discovery.record(0, packet(443, Transport::Tcp, false));
            discovery.record(0, packet(444, Transport::Tcp, true));
        }
        assert!(discovery.select(0, None).is_none());
        for _ in 0..3 {
            discovery.record(0, packet(443, Transport::Tcp, true));
        }
        let selected = discovery.select(0, None).unwrap();
        assert_eq!(selected.remote, "192.0.2.2:443".parse().unwrap());
        assert_eq!(selected.local, "192.0.2.1:50000".parse().unwrap());
    }

    #[test]
    fn tentative_udp_does_not_supplant_a_confirmed_connection() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for _ in 0..3 {
            discovery.record(0, packet(4950, Transport::Udp, false));
            discovery.record(0, packet(443, Transport::Tcp, false));
            discovery.record(0, packet(443, Transport::Tcp, true));
        }
        discovery.record(0, packet(4950, Transport::Udp, true));
        let selected = discovery.select(0, None).unwrap();
        assert_eq!(selected.transport, Transport::Tcp);
        discovery.record(1, packet(4950, Transport::Udp, false));
        discovery.record(1, packet(4950, Transport::Udp, true));
        assert_eq!(
            discovery.select(1, Some(selected)).unwrap().transport,
            Transport::Udp
        );
    }

    #[test]
    fn keeps_a_stable_target_then_moves_to_the_new_server() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for tick in 0..=1 {
            exchange(&mut discovery, tick, 443, Transport::Tcp);
            exchange(&mut discovery, tick, 27015, Transport::Udp);
        }
        let current = discovery.select(1, None).unwrap();
        assert_eq!(current.remote_ip(), IpAddr::from([192, 0, 2, 2]));
        exchange_with(&mut discovery, 1, 3, 27016, Transport::Udp);
        exchange_with(&mut discovery, 2, 3, 27016, Transport::Udp);
        assert_eq!(discovery.select(2, Some(current)), Some(current));

        discovery.expire(4, Some(current));
        let next = discovery.select(4, Some(current)).unwrap();
        assert_eq!(next.remote_ip(), IpAddr::from([192, 0, 2, 3]));
        discovery.set_pid(Some(2));
        exchange(&mut discovery, 4, 27016, Transport::Udp);
        assert!(discovery.candidates.is_empty());
        assert_eq!(discovery.select(4, Some(next)), None);
    }

    #[test]
    fn keeps_only_the_selected_destination_during_a_bounded_quiet_spell() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for tick in 0..=1 {
            exchange(&mut discovery, tick, 27015, Transport::Udp);
            exchange(&mut discovery, tick, 443, Transport::Tcp);
        }
        let selected = discovery.select(1, None).unwrap();
        assert_eq!(selected.transport, Transport::Udp);

        discovery.expire(1 + IDLE_SECONDS, Some(selected));
        assert_eq!(discovery.candidates.len(), 1);
        assert_eq!(
            discovery.select(1 + IDLE_SECONDS, Some(selected)),
            Some(selected)
        );
        assert_eq!(discovery.select(1 + IDLE_SECONDS, None), None);

        let expires = 1 + TARGET_IDLE_SECONDS;
        discovery.expire(expires - 1, Some(selected));
        assert_eq!(
            discovery.select(expires - 1, Some(selected)),
            Some(selected)
        );
        discovery.expire(expires, Some(selected));
        assert_eq!(discovery.select(expires, Some(selected)), None);
    }

    #[test]
    fn lost_capture_retains_the_destination_without_refreshing_its_age_or_score() {
        let mut discovery = Discovery::default();
        discovery.set_pid(Some(1));
        for tick in 0..=1 {
            exchange(&mut discovery, tick, 27015, Transport::Udp);
            exchange(&mut discovery, tick, 443, Transport::Tcp);
        }
        let selected = discovery.select(1, None).unwrap();

        discovery.reset_scores(Some(selected));
        assert_eq!(discovery.candidates.len(), 1);
        assert_eq!(discovery.retained_target(Some(selected)), Some(selected));
        assert_eq!(discovery.select(2, None), None);
        assert_eq!(discovery.select(2, Some(selected)), Some(selected));

        discovery.expire(1 + TARGET_IDLE_SECONDS, Some(selected));
        assert_eq!(discovery.retained_target(Some(selected)), None);
    }

    #[test]
    fn cached_state_cannot_overwrite_an_unread_discovery_attempt() {
        let refusal = |attempted| Observation {
            discovery_error: Some(DiscoveryError {
                trace: TraceError {
                    stage: "StartTraceW",
                    code: Some(5),
                },
                attempted,
            }),
            ..observation(None, Rtt::Unavailable, "ETW")
        };
        let mut state = FeedState::default();
        let first = refusal(true);
        let time = first.timestamp;
        assert!(state.publish(first));
        assert!(!state.publish(refusal(false)));
        let event = state.latest.take().unwrap();
        assert_eq!(event.timestamp, time);
        assert!(event.discovery_error.unwrap().attempted);
        assert!(state.publish(refusal(false)));
        assert!(state.publish(refusal(true)));
        assert!(state.publish(observation(None, Rtt::Pending, "Aguardando tráfego")));
        assert!(state.latest.unwrap().discovery_error.is_none());
    }

    #[test]
    fn idle_discovery_retains_a_denial_until_disable_without_making_probes() {
        let mut worker = Worker::new();
        let t = Instant::now();
        let error = worker.trace_failed(
            t,
            TraceError {
                stage: "StartTraceW",
                code: Some(5),
            },
        );
        assert!(error.attempted);
        let idle = Request {
            enabled: true,
            ..Request::default()
        };
        let pending = worker.sample(t, idle, |_| unreachable!());
        assert!(matches!(pending.rtt, Rtt::Pending));
        assert_eq!(worker.retry_at, t + TRACE_RETRY);
        let app = Request {
            pid: Some(std::process::id()),
            ..idle
        };
        let reading = worker.sample(t + Duration::from_secs(1), app, |_| unreachable!());
        assert!(reading.requires_admin);
        assert!(matches!(reading.rtt, Rtt::Unavailable));
        assert!(reading.target.is_none() && reading.cooldown.is_zero());
        let repeated = reading.discovery_error.unwrap();
        assert_eq!(repeated.trace.to_string(), "StartTraceW · Win32 5");
        assert!(!repeated.attempted);
        worker.sample(t, idle, |_| unreachable!());
        assert!(worker.trace_error.is_some());
        worker.sample(t, Request::default(), |_| unreachable!());
        assert!(worker.trace_error.is_none());
        assert!(worker.discovery.lock().unwrap().pid.is_none());
    }

    #[test]
    fn discovery_discards_delayed_packets_from_before_reselecting_a_pid() {
        let mut d = Discovery::default();
        d.set_pid(Some(1));
        d.set_pid(None);
        d.set_pid(Some(1));
        for inbound in [true, false, true, false] {
            d.record_event(d.since - 1, 1, packet(27015, Transport::Udp, inbound));
        }
        assert!(d.candidates.is_empty());
        for inbound in [true, false, true, false] {
            d.record_event(d.since, 1, packet(27015, Transport::Udp, inbound));
        }
        assert!(d.select(1, None).is_some());
    }

    #[test]
    fn reselecting_a_pid_invalidates_its_old_observations() {
        let monitor = Monitor {
            feed: Arc::new(Feed::new(Duration::from_secs(1))),
            worker: None,
        };
        monitor.set_target(true, Some(1));
        let old_request = {
            let mut state = monitor.feed.state.lock().unwrap();
            state.latest = Some(observation(None, Rtt::Pending, "amostra anterior"));
            state.request
        };
        monitor.set_interval(Duration::from_millis(200));
        {
            let state = monitor.feed.state.lock().unwrap();
            assert_eq!(state.interval, Duration::from_millis(200));
            assert!(state.request == old_request);
            assert!(state.latest.is_some());
        }
        monitor.set_target(true, Some(2));
        monitor.set_target(true, Some(1));
        let new_request = monitor.feed.state.lock().unwrap().request;
        assert_eq!(old_request.pid, new_request.pid);
        assert_ne!(old_request.generation, new_request.generation);
        assert!(monitor.try_recv().is_none());
        monitor.set_target(true, None);
        let idle = monitor.feed.state.lock().unwrap().request;
        assert!(idle.enabled);
        monitor.set_target(false, None);
        let off = monitor.feed.state.lock().unwrap().request;
        assert!(!off.enabled);
        assert_ne!(idle.generation, off.generation);
    }
}
