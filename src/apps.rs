//! Live application rankings. The expensive Windows queries run off the chart sampler.
mod graphics;
mod io;
mod process;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Resource {
    Ram,
    Vram,
    Cpu,
    Gpu,
    Disk,
    Network,
}
use Resource::*;

pub(crate) const RESOURCES: [Resource; 6] = [Ram, Vram, Cpu, Gpu, Disk, Network];
const MIB: f64 = 1_048_576.0;

impl Resource {
    pub(crate) fn bit(self) -> u8 {
        1 << self as u8
    }

    pub(crate) fn interval(self, requested: Duration) -> Duration {
        match self {
            // Kernel events arrive in batches, flushed by ETW once a second.
            Disk | Network => requested.max(Duration::from_secs(1)),
            _ => requested,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) value: f64,
}

#[derive(Clone, Debug, Default)]
pub(crate) enum Ranking {
    #[default]
    Pending,
    Unavailable,
    Denied,
    Ready(Arc<[Entry]>),
}

#[derive(Default)]
struct App {
    name: String,
    usage: [f64; RESOURCES.len()],
}

#[derive(Default)]
struct Applications {
    by_name: HashMap<String, usize>,
    apps: Vec<App>,
    pids: HashMap<u32, usize>,
    threads: HashMap<u32, usize>,
}

impl Applications {
    fn register(&mut self, pid: u32, name: String) -> usize {
        let index = *self.by_name.entry(name.to_lowercase()).or_insert_with(|| {
            let index = self.apps.len();
            self.apps.push(App {
                name,
                ..App::default()
            });
            index
        });
        self.pids.insert(pid, index);
        index
    }

    fn rank(&self, resource: Resource) -> Ranking {
        // Only three entries are ever displayed. Keep borrowed names until
        // the winners are known, even on machines with hundreds of processes.
        let mut top = [("", 0.0); 3];
        for app in &self.apps {
            let value = app.usage[resource as usize];
            if !value.is_finite() || value <= 0.0 || value < top[2].1 {
                continue;
            }
            let mut candidate = (app.name.as_str(), value);
            for slot in &mut top {
                if candidate.1 > slot.1 || (candidate.1 == slot.1 && candidate.0 < slot.0) {
                    std::mem::swap(slot, &mut candidate);
                }
            }
        }
        Ranking::Ready(
            top.into_iter()
                .take_while(|&(_, value)| value > 0.0)
                .map(|(name, value)| Entry {
                    name: name.to_owned(),
                    value: if matches!(resource, Cpu | Gpu) {
                        value.min(100.0)
                    } else {
                        value
                    },
                })
                .collect(),
        )
    }
}

#[derive(Clone)]
pub(crate) struct Sample {
    pub(crate) at: Instant,
    pub(crate) ranking: Ranking,
}

type Samples = [Option<Sample>; RESOURCES.len()];

#[derive(Default)]
struct Sampler {
    processes: process::Sampler,
    graphics: graphics::Sampler,
    io: io::Sampler,
    latest: Samples,
}

impl Sampler {
    fn reconfigure(&mut self, old: u8, mask: u8) {
        if mask == 0 {
            *self = Self::default();
            return;
        }
        for resource in RESOURCES {
            if (old ^ mask) & resource.bit() != 0 {
                self.latest[resource as usize] = None;
            }
        }
        if mask & Cpu.bit() == 0 {
            self.processes.reset_cpu();
        }
        self.graphics.retain(mask);
        if (old ^ mask) & (Disk.bit() | Network.bit()) != 0 {
            self.io = io::Sampler::default();
            self.latest[Disk as usize] = None;
            self.latest[Network as usize] = None;
        }
    }

    fn sample(&mut self, mask: u8) {
        let at = Instant::now();
        let io_mask = mask & (Disk.bit() | Network.bit());
        let batch = match self.io.poll(io_mask, at) {
            Some(Err(status)) => {
                for resource in [Disk, Network] {
                    if mask & resource.bit() != 0 {
                        self.latest[resource as usize] = Some(Sample {
                            at,
                            ranking: status.clone(),
                        });
                    }
                }
                None
            }
            Some(Ok(batch)) => Some(batch),
            None => None,
        };
        if mask == io_mask {
            // An empty ETW window is a valid idle reading. It does not need
            // a process snapshot or a scan of the system thread table.
            let Some(batch) = &batch else { return };
            if batch.is_empty() {
                for resource in [Disk, Network] {
                    if mask & resource.bit() != 0 {
                        self.latest[resource as usize] = Some(Sample {
                            at,
                            ranking: Ranking::Ready(Arc::default()),
                        });
                    }
                }
                return;
            }
        }
        let Some((mut applications, cpu_ready)) = self.processes.read(
            at,
            mask & Cpu.bit() != 0,
            batch.as_ref().map(io::Batch::disk_threads),
        ) else {
            for resource in RESOURCES {
                if mask & resource.bit() != 0 && (io_mask & resource.bit() == 0 || batch.is_some())
                {
                    self.latest[resource as usize] = Some(Sample {
                        at,
                        ranking: Ranking::Unavailable,
                    });
                }
            }
            return;
        };
        let mut store = |resource: Resource, ranking| {
            self.latest[resource as usize] = Some(Sample { at, ranking });
        };
        if mask & Ram.bit() != 0 {
            store(Ram, applications.rank(Ram));
        }
        if mask & Cpu.bit() != 0 {
            store(
                Cpu,
                if cpu_ready {
                    applications.rank(Cpu)
                } else {
                    Ranking::Pending
                },
            );
        }
        self.graphics.sample(mask, &mut applications, &mut store);
        if let Some(batch) = batch {
            batch.apply(io_mask, &mut applications, &mut store);
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Settings {
    mask: u8,
    interval: Duration,
    generation: u64,
}

struct Worker {
    settings: mpsc::Sender<Settings>,
    results: Arc<Mutex<Option<(Settings, Samples)>>>,
    handle: JoinHandle<()>,
}

impl Worker {
    fn start() -> Option<Self> {
        let (settings, receiver) = mpsc::channel::<Settings>();
        let results = Arc::new(Mutex::new(None));
        let output = Arc::clone(&results);
        let consumer = thread::current();
        let handle = thread::Builder::new()
            .name("argos-apps".into())
            .spawn(move || {
                let mut sampler = Sampler::default();
                let mut config = Settings::default();
                let mut deadline = Instant::now();
                loop {
                    let next = if config.mask == 0 {
                        match receiver.recv() {
                            Ok(v) => Some(v),
                            Err(_) => break,
                        }
                    } else {
                        match receiver
                            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        {
                            Ok(v) => Some(v),
                            Err(mpsc::RecvTimeoutError::Timeout) => None,
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    };
                    if let Some(next) = next {
                        // Do not skip a disable/re-enable between two samples.
                        // Clear that source's baseline, even if the final mask is identical.
                        for next in std::iter::once(next).chain(receiver.try_iter()) {
                            sampler.reconfigure(config.mask, next.mask);
                            config = next;
                        }
                        if config.mask == 0 {
                            continue;
                        }
                    }
                    let period = RESOURCES
                        .into_iter()
                        .filter(|r| config.mask & r.bit() != 0)
                        .map(|r| r.interval(config.interval))
                        .min()
                        .unwrap_or(config.interval);
                    deadline = Instant::now() + period;
                    sampler.sample(config.mask);
                    if let Ok(mut slot) = output.lock() {
                        *slot = Some((config, sampler.latest.clone()));
                    }
                    consumer.unpark();
                    if deadline <= Instant::now() {
                        deadline = Instant::now() + period;
                    }
                }
            })
            .ok()?;
        Some(Self {
            settings,
            results,
            handle,
        })
    }
}

#[derive(Default)]
pub(crate) struct Monitor {
    worker: Option<Worker>,
    config: Settings,
    pub(crate) latest: Samples,
}

impl Monitor {
    // Rankings have no history. Stop querying processes and ETW while the UI
    // is hidden, allowing a short grace period for dropdown animations.
    pub(crate) fn poll_on_demand(&mut self, mask: u8, interval: Duration, idle: Duration) -> bool {
        self.poll(
            if idle >= Duration::from_secs(3) {
                0
            } else {
                mask
            },
            interval,
        )
    }

    fn poll(&mut self, mask: u8, interval: Duration) -> bool {
        if mask == 0 && self.config.mask == 0 {
            return false;
        }
        let changed = self.config.mask != mask || self.config.interval != interval;
        if changed {
            for resource in RESOURCES {
                if (self.config.mask ^ mask) & resource.bit() != 0 {
                    self.latest[resource as usize] = None;
                }
            }
            self.config = Settings {
                mask,
                interval,
                generation: self.config.generation.wrapping_add(1),
            };
            if mask != 0 && self.worker.is_none() {
                self.worker = Worker::start();
            }
            if self
                .worker
                .as_ref()
                .is_none_or(|w| w.settings.send(self.config).is_err())
                && mask != 0
            {
                for resource in RESOURCES {
                    if mask & resource.bit() != 0 {
                        self.latest[resource as usize] = Some(Sample {
                            at: Instant::now(),
                            ranking: Ranking::Unavailable,
                        });
                    }
                }
            }
        }
        if let Some(worker) = &self.worker
            && let Some((settings, latest)) =
                worker.results.lock().ok().and_then(|mut slot| slot.take())
            && settings == self.config
        {
            self.latest = latest;
            return true;
        }
        changed
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            drop(worker.settings);
            let _ = worker.handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_apps_rank_by_current_use_and_never_fill_with_idle_entries() {
        let mut apps = Applications::default();
        for (pid, name, ram, cpu) in [
            (1, "A", 4., 1.),
            (2, "a", 4., 2.),
            (3, "B", 7., 0.),
            (4, "C", 6., 4.),
            (5, "D", 5., 0.),
        ] {
            let id = apps.register(pid, name.to_owned());
            apps.apps[id].usage[Ram as usize] += ram;
            apps.apps[id].usage[Cpu as usize] += cpu;
        }
        let rows = |r| {
            let Ranking::Ready(rows) = apps.rank(r) else {
                panic!()
            };
            rows.iter()
                .map(|v| (v.name.clone(), v.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(Ram),
            vec![("A".into(), 8.), ("B".into(), 7.), ("C".into(), 6.)]
        );
        assert_eq!(rows(Cpu), vec![("C".into(), 4.), ("A".into(), 3.)]);
        assert!(rows(Gpu).is_empty());
    }

    #[test]
    fn top_three_match_a_full_sort_with_ties_and_invalid_measurements() {
        let mut apps = Applications::default();
        for pid in (1..=500).rev() {
            let index = apps.register(pid, format!("App{pid:03}.exe"));
            for resource in RESOURCES {
                apps.apps[index].usage[resource as usize] = match pid {
                    1 => f64::NAN,
                    2 => f64::INFINITY,
                    3 => -1.0,
                    _ => ((pid * 97 + resource as u32 * 3) % 89) as f64,
                };
            }
        }
        for resource in RESOURCES {
            let mut expected: Vec<_> = apps
                .apps
                .iter()
                .map(|a| (&a.name, a.usage[resource as usize]))
                .filter(|(_, value)| value.is_finite() && *value > 0.0)
                .collect();
            expected.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let Ranking::Ready(rows) = apps.rank(resource) else {
                panic!()
            };
            let result: Vec<_> = rows.iter().map(|e| (&e.name, e.value)).collect();
            assert_eq!(result, expected[..3]);
        }
    }

    #[test]
    fn reactivating_cpu_rejects_old_results_and_primes_a_new_delta() {
        let interval = Duration::from_millis(100);
        let mask = Cpu.bit() | Ram.bit();
        let mut sampler = Sampler::default();
        sampler.sample(mask);
        sampler.reconfigure(mask, Ram.bit());
        assert!(sampler.latest[Cpu as usize].is_none());
        assert!(sampler.latest[Ram as usize].is_some());
        sampler.reconfigure(Ram.bit(), mask);
        sampler.sample(mask);
        assert!(matches!(
            sampler.latest[Cpu as usize].as_ref().unwrap().ranking,
            Ranking::Pending
        ));

        // Simulate a delayed reply from the same mask two changes ago.
        let (settings, receiver) = mpsc::channel();
        let old = Settings {
            mask,
            interval,
            generation: 1,
        };
        let mut monitor = Monitor {
            config: Settings {
                mask: Ram.bit(),
                interval,
                generation: 2,
            },
            worker: Some(Worker {
                settings,
                results: Arc::new(Mutex::new(Some((old, sampler.latest)))),
                handle: thread::spawn(|| ()),
            }),
            latest: Samples::default(),
        };
        assert!(monitor.poll(mask, interval));
        assert_eq!(receiver.try_recv().unwrap().generation, 3);
        assert!(monitor.latest[Cpu as usize].is_none());
    }

    #[test]
    fn sampling_interval_respects_the_source_and_panel() {
        let interval = Duration::from_millis(200);
        for r in [Ram, Vram, Cpu, Gpu] {
            assert_eq!(r.interval(interval), interval);
        }
        for r in [Disk, Network] {
            assert_eq!(r.interval(interval), Duration::from_secs(1));
        }
    }

    #[test]
    fn only_selected_resources_run_and_disabling_clears_results() {
        let mut monitor = Monitor::default();
        let interval = Duration::from_millis(100);
        monitor.poll(0, interval);
        assert!(monitor.worker.is_none());
        let limit = Instant::now() + Duration::from_secs(4);
        while monitor.latest[Ram as usize].is_none() {
            assert!(Instant::now() < limit);
            monitor.poll(Ram.bit(), interval);
            thread::sleep(Duration::from_millis(10));
        }
        for r in RESOURCES {
            assert_eq!(monitor.latest[r as usize].is_some(), r == Ram);
        }
        assert!(monitor.poll_on_demand(Ram.bit(), interval, Duration::from_secs(3)));
        assert_eq!(monitor.config.mask, 0);
        assert!(monitor.latest.iter().all(Option::is_none));
        assert!(!monitor.poll_on_demand(Ram.bit(), interval, Duration::from_secs(4)));
        assert!(monitor.poll_on_demand(Ram.bit(), interval, Duration::ZERO));
        let limit = Instant::now() + Duration::from_secs(4);
        while monitor.latest[Ram as usize].is_none() {
            assert!(Instant::now() < limit);
            monitor.poll_on_demand(Ram.bit(), interval, Duration::ZERO);
            thread::sleep(Duration::from_millis(10));
        }
        monitor.poll(0, interval);
        assert!(monitor.latest.iter().all(Option::is_none));
    }

    #[test]
    #[ignore = "diagnóstico com os contadores e permissões do computador local"]
    fn live_rankings() {
        let mut sampler = Sampler::default();
        let mut cost = Duration::ZERO;
        for i in 0..21 {
            let start = Instant::now();
            sampler.sample(63);
            cost += start.elapsed();
            if i % 5 == 0 {
                for r in RESOURCES {
                    let sample = &sampler.latest[r as usize];
                    let Some(s) = sample else {
                        continue;
                    };
                    let info = match &s.ranking {
                        Ranking::Ready(rows) => format!(
                            "{} apps, maior leitura {:.3}",
                            rows.len(),
                            rows.first().map_or(0., |v| v.value)
                        ),
                        state => format!("{state:?}"),
                    };
                    println!("{r:?} {info} ({:?})", s.at.elapsed());
                }
            }
            thread::sleep(Duration::from_millis(200).saturating_sub(start.elapsed()));
        }
        println!("Média por coleta incluindo inicialização: {:?}", cost / 21);
        assert!(
            matches!(&sampler.latest[Ram as usize], Some(Sample {ranking:Ranking::Ready(rows),..}) if !rows.is_empty())
        );
        assert!(matches!(
            &sampler.latest[Cpu as usize],
            Some(Sample {
                ranking: Ranking::Ready(_),
                ..
            })
        ));
    }
}
