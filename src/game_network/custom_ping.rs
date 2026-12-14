use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::{Rtt, icmp::IcmpRtt};

pub(crate) const MAX_TARGETS: usize = 4;
const DNS_REFRESH: Duration = Duration::from_secs(60);
const DNS_RETRY: Duration = Duration::from_secs(10);
const MAX_RESOLVED_ADDRESSES: usize = 8;
const FAILOVER_AFTER: u8 = 3;

pub(crate) struct Observation {
    pub(crate) address: String,
    pub(crate) resolved_ip: Option<IpAddr>,
    pub(crate) timestamp: Instant,
    pub(crate) rtt: Rtt,
    pub(crate) quality: [Option<f64>; 2],
    pub(crate) detail: String,
}

pub(crate) struct Monitor {
    slots: Vec<Slot>,
}

impl Monitor {
    pub(crate) fn start(interval: Duration) -> Result<Self, String> {
        let slots = (0..MAX_TARGETS)
            .map(|index| Slot::start(index, interval))
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| format!("Não foi possível iniciar o Ping dos endereços ({error})."))?;
        Ok(Self { slots })
    }

    pub(crate) fn set_interval(&self, interval: Duration) {
        for slot in &self.slots {
            slot.feed.state.lock().expect("intervalo do ping").interval = interval;
            slot.feed.changed.notify_one();
        }
    }

    pub(crate) fn set_targets(&self, targets: &[String]) {
        let mut remaining = targets
            .iter()
            .map(String::as_str)
            .take(MAX_TARGETS)
            .collect::<Vec<_>>();
        let mut states = self
            .slots
            .iter()
            .map(|slot| slot.feed.state.lock().expect("destinos do Ping"))
            .collect::<Vec<_>>();
        let mut available = Vec::new();
        for (index, state) in states.iter().enumerate() {
            if let Some(kept) = remaining
                .iter()
                .position(|&target| state.address.as_deref() == Some(target))
            {
                remaining.remove(kept);
            } else {
                available.push(index);
            }
        }
        let mut remaining = remaining.into_iter();
        for index in available {
            let state = &mut states[index];
            let address = remaining.next();
            if state.address.as_deref() == address {
                continue;
            }
            state.address = address.map(str::to_owned);
            state.generation = state.generation.wrapping_add(1);
            state.latest = address.map(|address| Observation {
                address: address.to_owned(),
                resolved_ip: None,
                timestamp: Instant::now(),
                rtt: Rtt::Pending,
                quality: [None; 2],
                detail: "Aguardando medição".to_owned(),
            });
            self.slots[index].feed.changed.notify_one();
        }
    }

    pub(crate) fn drain(&self) -> Vec<Observation> {
        self.slots
            .iter()
            .filter_map(|slot| slot.feed.state.lock().ok()?.latest.take())
            .collect()
    }
}

struct Slot {
    feed: Arc<Feed>,
}

impl Slot {
    fn start(index: usize, interval: Duration) -> io::Result<Self> {
        let slot = Self {
            feed: Arc::new(Feed::new(interval)),
        };
        let worker = Arc::clone(&slot.feed);
        // Name resolution can block in the system resolver. The worker is signalled
        // to stop on drop, while the collector remains free to continue.
        thread::Builder::new()
            .name(format!("argos-custom-ping-{index}"))
            .spawn(move || collect(&worker))?;
        Ok(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.feed.state.lock().expect("destino do Ping").stopped = true;
        self.feed.changed.notify_one();
    }
}

struct Feed {
    consumer: thread::Thread,
    state: Mutex<State>,
    changed: Condvar,
}

impl Feed {
    fn new(interval: Duration) -> Self {
        Self {
            consumer: thread::current(),
            state: Mutex::new(State {
                interval,
                ..Default::default()
            }),
            changed: Condvar::new(),
        }
    }
}

#[derive(Default)]
struct State {
    interval: Duration,
    address: Option<String>,
    generation: u64,
    latest: Option<Observation>,
    stopped: bool,
}

impl State {
    fn is_current(&self, generation: u64) -> bool {
        !self.stopped && self.generation == generation
    }
}

fn collect(feed: &Feed) {
    let mut probe = None;
    let mut generation = 0;
    let mut source = None;
    let mut quality = super::Quality::default();
    let mut state = feed.state.lock().expect("destino do Ping");
    loop {
        if state.address.is_none() {
            probe = None;
            state = feed
                .changed
                .wait_while(state, |state| !state.stopped && state.address.is_none())
                .expect("destino do Ping");
        }
        if state.stopped {
            return;
        }
        let started = Instant::now();
        if generation != state.generation || probe.is_none() {
            let address = state.address.clone().expect("destino configurado");
            probe = Some(Destination::new(address, started));
            generation = state.generation;
        }
        drop(state);

        let mut sampled_at = started;
        let mut observation = probe
            .as_mut()
            .expect("destino configurado")
            .sample(started, || {
                sampled_at = Instant::now();
                feed.state
                    .lock()
                    .expect("destino do Ping")
                    .is_current(generation)
            });
        state = feed.state.lock().expect("destino do Ping");
        if !state.is_current(generation) {
            continue;
        }
        if let Some(value) = &mut observation {
            let current = Some((generation, value.resolved_ip));
            if current != source {
                source = current;
                quality = super::Quality::default();
            }
            value.quality = quality.record(value.rtt, true);
        }
        state.latest = observation;
        feed.consumer.unpark();
        state = super::wait_for_next(&feed.changed, state, sampled_at, |s| {
            s.is_current(generation).then_some(s.interval)
        });
    }
}

struct Destination {
    address: String,
    addresses: Vec<SocketAddr>,
    active: usize,
    lookup_at: Option<Instant>,
    lookup_error: Option<String>,
    last_resolution: Option<Instant>,
    probe: Option<IcmpRtt>,
    failures: u8,
}

impl Destination {
    fn new(address: String, now: Instant) -> Self {
        let literal = parse_literal(&address);
        Self {
            address,
            addresses: literal
                .filter(|&address| valid_destination(address))
                .into_iter()
                .collect(),
            active: 0,
            lookup_at: literal.is_none().then_some(now),
            lookup_error: None,
            last_resolution: None,
            probe: None,
            failures: 0,
        }
    }

    fn sample(&mut self, now: Instant, selected: impl FnOnce() -> bool) -> Option<Observation> {
        if self.lookup_at.is_some_and(|deadline| now >= deadline) {
            let result = resolve(&self.address);
            self.apply_resolution(result, Instant::now());
        }
        // A destination removed while DNS was in progress must never start a new probe.
        if !selected() {
            return None;
        }
        if let Some(error) = &self.lookup_error {
            let detail = match (self.addresses.get(self.active), self.last_resolution) {
                (Some(address), Some(at)) => format!(
                    "{error} · último IP {} resolvido há {} s",
                    address.ip(),
                    now.saturating_duration_since(at).as_secs()
                ),
                _ => error.clone(),
            };
            return Some(self.observation(None, Rtt::Unavailable, detail));
        }
        let Some(&address) = self.addresses.get(self.active) else {
            return Some(self.observation(
                None,
                Rtt::Unavailable,
                "Endereço indisponível para sondagem".into(),
            ));
        };
        let probe = self
            .probe
            .get_or_insert_with(|| IcmpRtt::for_address(address));
        let (rtt, detail) = match probe.sample() {
            Ok(Some(value)) => {
                self.failures = 0;
                (Rtt::Milliseconds(value), "ICMP".to_owned())
            }
            result => {
                if self.addresses.len() > 1 {
                    self.failures += 1;
                    if self.failures >= FAILOVER_AFTER {
                        self.select_address((self.active + 1) % self.addresses.len());
                    }
                }
                match result {
                    Err(error) => (Rtt::Unavailable, format!("ICMP · {error}")),
                    _ => (Rtt::Timeout, "ICMP · sem resposta".to_owned()),
                }
            }
        };
        Some(self.observation(Some(address), rtt, detail))
    }

    fn apply_resolution(&mut self, result: io::Result<Vec<SocketAddr>>, at: Instant) {
        match result {
            Ok(addresses) => {
                let previous = self.addresses.get(self.active);
                if let Some(active) = previous
                    .and_then(|previous| addresses.iter().position(|address| address == previous))
                {
                    self.active = active;
                } else {
                    self.select_address(0);
                }
                self.addresses = addresses;
                self.last_resolution = Some(at);
                self.lookup_at = Some(at + DNS_REFRESH);
                self.lookup_error = None;
            }
            Err(error) => {
                self.probe = None;
                self.failures = 0;
                self.lookup_at = Some(at + DNS_RETRY);
                self.lookup_error = Some(format!("Falha na resolução DNS ({error})"));
            }
        }
    }

    fn select_address(&mut self, index: usize) {
        self.active = index;
        self.probe = None;
        self.failures = 0;
    }

    fn observation(&self, address: Option<SocketAddr>, rtt: Rtt, detail: String) -> Observation {
        Observation {
            address: self.address.clone(),
            resolved_ip: address.map(|address| address.ip().to_canonical()),
            timestamp: Instant::now(),
            rtt,
            quality: [None; 2],
            detail,
        }
    }
}

fn parse_literal(address: &str) -> Option<SocketAddr> {
    if let Ok(ip) = address.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip.to_canonical(), 0));
    }
    if address.contains('%') {
        return format!("[{address}]:0").parse().ok();
    }
    None
}

fn resolve(name: &str) -> io::Result<Vec<SocketAddr>> {
    let mut addresses = Vec::new();
    for address in (name, 0).to_socket_addrs()? {
        if valid_destination(address) && !addresses.contains(&address) {
            addresses.push(address);
            if addresses.len() == MAX_RESOLVED_ADDRESSES {
                break;
            }
        }
    }
    if addresses.is_empty() {
        Err(io::Error::other("nenhum endereço disponível"))
    } else {
        Ok(addresses)
    }
}

fn valid_destination(address: SocketAddr) -> bool {
    let ip = address.ip().to_canonical();
    !ip.is_unspecified()
        && !ip.is_multicast()
        && !matches!(ip, IpAddr::V4(address) if address.is_broadcast())
        && !matches!(address, SocketAddr::V6(address) if address.ip().is_unicast_link_local() && address.scope_id() == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_refresh_pauses_icmp_until_dns_recovers() {
        let start = Instant::now();
        let mut dest = Destination::new("router.example".into(), start);
        let old = "192.0.2.1:0".parse().unwrap();
        dest.apply_resolution(Ok(vec![old]), start);
        let failed = start + DNS_REFRESH;
        dest.apply_resolution(Err(io::Error::other("DNS indisponível")), failed);
        let reading = dest
            .sample(failed + Duration::from_secs(2), || true)
            .unwrap();
        assert!(matches!(reading.rtt, Rtt::Unavailable));
        assert!(reading.resolved_ip.is_none() && dest.probe.is_none());
        assert!(reading.detail.contains("192.0.2.1") && reading.detail.contains("62 s"));
        let new = "192.0.2.2:0".parse().unwrap();
        dest.apply_resolution(Ok(vec![new]), failed + DNS_RETRY);
        assert!(dest.lookup_error.is_none());
        assert_eq!(dest.addresses[dest.active], new);
    }

    #[test]
    fn keeps_retained_targets_and_invalidates_removed_workers() {
        let monitor = Monitor {
            slots: (0..MAX_TARGETS)
                .map(|_| Slot {
                    feed: Arc::new(Feed::new(Duration::from_secs(1))),
                })
                .collect(),
        };
        monitor.set_targets(&["router".into(), "127.0.0.1".into()]);
        let first_generation = monitor.slots[0].feed.state.lock().unwrap().generation;
        let interval = Duration::from_millis(200);
        monitor.set_interval(interval);
        for slot in &monitor.slots {
            assert_eq!(slot.feed.state.lock().unwrap().interval, interval);
        }
        monitor.set_targets(&["127.0.0.1".into(), "router".into(), "::1".into()]);
        let first = monitor.slots[0].feed.state.lock().unwrap();
        assert_eq!(first.address.as_deref(), Some("router"));
        assert!(first.is_current(first_generation));
        drop(first);
        assert_eq!(monitor.drain().len(), 3);

        monitor.set_targets(&["127.0.0.1".into(), "::1".into()]);
        let first = monitor.slots[0].feed.state.lock().unwrap();
        assert!(first.address.is_none());
        assert!(!first.is_current(first_generation));
        drop(first);
        monitor.set_targets(&[]);
        assert!(monitor.drain().is_empty());

        let at = Instant::now();
        let mut destination = Destination::new("127.0.0.1".into(), at);
        assert!(destination.sample(at, || false).is_none());
        assert!(destination.probe.is_none());
    }

    #[test]
    fn shorter_interval_wakes_the_waiting_worker_without_replacing_the_target() {
        // The unspecified literal is rejected locally. Exercise the full
        // scheduling path without DNS, ICMP or administrator privileges.
        let monitor = Monitor::start(Duration::from_secs(60)).unwrap();
        monitor.set_targets(&["0.0.0.0".into()]);
        let next = || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                for observation in monitor.drain() {
                    if matches!(observation.rtt, Rtt::Unavailable) {
                        return observation;
                    }
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "o coletor de ping não acordou");
                thread::park_timeout(remaining);
            }
        };
        let first = next();
        monitor.set_interval(Duration::from_millis(100));
        let second = next();
        assert_eq!(second.address, first.address);
        assert!(second.timestamp > first.timestamp);
        assert!(second.resolved_ip.is_none());
    }

    #[test]
    fn distinguishes_hostnames_from_ipv4_ipv6_and_scoped_literals() {
        assert_eq!(
            parse_literal("127.0.0.1"),
            Some("127.0.0.1:0".parse().unwrap())
        );
        assert_eq!(parse_literal("::1"), Some("[::1]:0".parse().unwrap()));
        assert_eq!(
            parse_literal("fe80::1%12"),
            Some("[fe80::1%12]:0".parse().unwrap())
        );
        assert!(valid_destination(parse_literal("fe80::1%12").unwrap()));
        assert!(!valid_destination(parse_literal("fe80::1").unwrap()));
        assert!(!valid_destination(
            parse_literal("255.255.255.255").unwrap()
        ));
        assert!(parse_literal("localhost").is_none());
    }
}
