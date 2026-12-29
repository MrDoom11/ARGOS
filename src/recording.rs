//! A session belongs to the panel. Producers never touch the filesystem and
//! closing the shared sender drains accepted batches, even with worker clones.
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::apps::{RESOURCES, Ranking, Resource};
use crate::watch::Reading;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

mod context;
pub(crate) mod distribution;
mod inventory;
pub(crate) mod summary;
mod totals;
use summary::Summary;
const QUEUE: usize = 32;
const MAX_EVENTS: usize = 64;
const FLUSH: Duration = Duration::from_secs(1);

// Keep the phase in the existing status field so repeated observations can
// still be compressed. Older statuses have no phase and cannot imply retries.
#[derive(Clone, Copy)]
pub(crate) enum FailurePhase {
    Attempt,
    Backoff,
    Suspended,
}

impl FailurePhase {
    pub(crate) fn new(attempted: bool, retryable: bool) -> Self {
        match (attempted, retryable) {
            (true, _) => Self::Attempt,
            (false, true) => Self::Backoff,
            (false, false) => Self::Suspended,
        }
    }
    fn suffix(self) -> &'static str {
        match self {
            Self::Attempt => " · tentativa falhou",
            Self::Backoff => " · aguardando nova tentativa",
            Self::Suspended => " · sem nova tentativa",
        }
    }
    pub(crate) fn detail(self, reason: &str) -> Arc<str> {
        format!("{reason}{}", self.suffix()).into()
    }
    fn parse(status: &str) -> (&str, Option<Self>) {
        for phase in [Self::Attempt, Self::Backoff, Self::Suspended] {
            if let Some(reason) = status.strip_suffix(phase.suffix()) {
                return (reason, Some(phase));
            }
        }
        (status, None)
    }
}

pub(crate) struct Metric {
    pub detail: Option<Arc<str>>,
    pub at: Instant,
    pub key: &'static str,
    pub unit: &'static str,
    pub source: Arc<str>,
    pub reading: Reading,
}

#[derive(Default)]
pub(crate) struct Process {
    pub name: String,
    pub born: u64,
    pub parent: u32,
    pub adapters: Vec<(u64, u32, f64)>,
    pub usage: [Option<f64>; RESOURCES.len()],
}

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct NetworkDelay {
    pub dropped: (u64, u64),
    pub retained: (u64, u64),
    pub max_ms: u64,
    pub periods: u64,
}

pub(crate) struct Processes {
    pub at: Instant,
    pub network_span: Option<(Instant, Instant)>,
    pub network_delay: NetworkDelay,
    pub io_error: Option<(u8, Arc<str>)>,
    pub rows: HashMap<u32, Process>,
    // None means this resource has a slower cadence and did not run this tick.
    pub rankings: [Option<Ranking>; RESOURCES.len()],
}

pub(crate) enum Batch {
    Context(&'static str, String),
    Sensors(Vec<Metric>),
    Routed(Vec<Metric>, Route),
    Processes(Box<Processes>),
    Missing(Instant),
}

// An IP is only used in memory to give each destination a session-local code.
pub(crate) struct Route {
    pub at: Instant,
    pub source: Arc<str>,
    pub remote: Option<(std::net::IpAddr, &'static str)>,
    pub timeout: bool,
}

#[derive(Default)]
struct Targets {
    addresses: HashMap<std::net::IpAddr, usize>,
    last: Option<(Arc<str>, usize, &'static str)>,
    timeout: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub interval_ms: u32,
    pub sensors_only: bool,
    pub details: bool,
    pub limit_minutes: u16,
}

struct Pipe {
    options: Options,
    sender: Mutex<Option<mpsc::SyncSender<Batch>>>,
    lost: AtomicU64,
}

#[derive(Clone)]
pub(crate) struct Producer(Arc<Pipe>);

impl PartialEq for Producer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Producer {}

impl Producer {
    pub fn includes_apps(&self) -> bool {
        !self.0.options.sensors_only
    }

    pub fn send(&self, batch: Batch) {
        if !self.includes_apps()
            && !matches!(
                batch,
                Batch::Sensors(_) | Batch::Routed(..) | Batch::Context(..)
            )
        {
            return;
        }
        if let Some(tx) = self.0.sender.lock().unwrap().as_ref()
            && let Err(mpsc::TrySendError::Full(_)) = tx.try_send(batch)
        {
            self.0.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn close(&self) {
        self.0.sender.lock().unwrap().take();
    }
}

#[derive(Clone)]
pub(crate) struct Event {
    pub time: String,
    pub pid: u32,
    pub name: String,
    pub opened: bool,
}

#[derive(Default)]
pub(crate) struct Timeline {
    pub events: VecDeque<Event>,
    pub revision: u64,
}

impl Timeline {
    fn push(&mut self, event: Event) {
        if self.events.len() == MAX_EVENTS {
            self.events.pop_back();
        }
        self.events.push_front(event);
        self.revision = self.revision.wrapping_add(1);
    }
}

pub(crate) struct Session {
    pub producer: Producer,
    pub timeline: Arc<Mutex<Timeline>>,
    pub directory: PathBuf,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl Session {
    pub fn start(root: &Path, options: Options) -> io::Result<Self> {
        let mut local = SYSTEMTIME::default();
        let start = Instant::now();
        unsafe { GetLocalTime(&mut local) };
        let name = format!(
            "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}-{:03}",
            local.wYear,
            local.wMonth,
            local.wDay,
            local.wHour,
            local.wMinute,
            local.wSecond,
            local.wMilliseconds
        );
        let clock = Clock {
            start,
            local_ms: ((u64::from(local.wHour) * 60 + u64::from(local.wMinute)) * 60
                + u64::from(local.wSecond))
                * 1000
                + u64::from(local.wMilliseconds),
        };
        fs::create_dir_all(root)?;
        let mut directory = root.join(&name);
        for suffix in 1.. {
            match fs::create_dir(&directory) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && suffix <= 100 => {
                    directory = root.join(format!("{name}-{suffix}"));
                }
                Err(e) => return Err(e),
            }
        }
        let log = File::create_new(directory.join("log.txt"))?;
        let timeline_file = File::create_new(directory.join("timeline.txt"))?;
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let producer = Producer(Arc::new(Pipe {
            options,
            sender: Mutex::new(Some(tx)),
            lost: AtomicU64::new(0),
        }));
        let timeline = Arc::new(Mutex::new(Timeline::default()));
        let mut writer = Writer {
            log: BufWriter::with_capacity(64 * 1024, log),
            events: BufWriter::new(timeline_file),
            recent: timeline.clone(),
            clock,
            previous: None,
            summary: Summary::default(),
            context: context::Context::default(),
            frames: Vec::new(),
            targets: Targets::default(),
            gaps: Vec::new(),
        };
        let pipe = producer.0.clone();
        let worker = thread::Builder::new()
            .name("argos-log".into())
            .spawn(move || writer.run(rx, &pipe, &name))?;
        Ok(Self {
            producer,
            timeline,
            directory,
            worker: Some(worker),
        })
    }

    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn request_stop(&self) {
        self.producer.close();
    }

    pub fn stop(&mut self) -> io::Result<()> {
        self.request_stop();
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| io::Error::other("Falha interna ao escrever o log"))??;
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct Clock {
    start: Instant,
    local_ms: u64,
}

impl Clock {
    fn stamp(&self, at: Instant) -> Option<Stamp> {
        let ms = at.checked_duration_since(self.start)?.as_millis() as u64;
        Some(Stamp {
            ms,
            local: self.local_ms + ms,
        })
    }
}

struct Stamp {
    ms: u64,
    local: u64,
}

impl std::fmt::Display for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let t = self.local;
        write!(
            f,
            "{:02}:{:02}:{:02}.{:03}",
            t / 3_600_000 % 24,
            t / 60_000 % 60,
            t / 1000 % 60,
            t % 1000
        )
    }
}

fn field(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains(['\r', '\n', '\t']) {
        s.replace(['\r', '\n', '\t'], " ").into()
    } else {
        s.into()
    }
}

// One bounded run per series within a flush interval. Only identical values
// share a row. Each additional timestamp retains its exact offset.
struct Gap {
    first: Stamp,
    key: &'static str,
    source: Arc<str>,
    unit: &'static str,
    value: Option<f64>,
    status: String,
    offsets: Vec<u64>,
}
impl Gap {
    fn write(self, out: &mut impl Write) -> io::Result<()> {
        write!(
            out,
            "{}\t{}\tsensor\t{}\t{}\t",
            self.first, self.first.ms, self.key, self.source
        )?;
        if let Some(v) = self.value {
            write!(out, "{v}\t{}", self.unit)?;
        } else {
            write!(out, "{}\t{}", self.status, self.unit)?;
        }
        for (i, dt) in self.offsets.iter().enumerate() {
            write!(out, "{}{dt}", if i == 0 { "\t" } else { "," })?;
        }
        writeln!(out)
    }
}
struct Writer<L: Write, E: Write> {
    log: L,
    events: E,
    recent: Arc<Mutex<Timeline>>,
    clock: Clock,
    previous: Option<HashMap<u32, Process>>,
    summary: Summary,
    context: context::Context,
    // The panel upserts the current ETW bucket as more Presents arrive.
    // Keep just the last revision of each frame metric until it advances.
    frames: Vec<Metric>,
    targets: Targets,
    gaps: Vec<Gap>,
}

impl<L: Write, E: Write> Writer<L, E> {
    fn run(&mut self, rx: mpsc::Receiver<Batch>, pipe: &Pipe, name: &str) -> io::Result<()> {
        for file in [&mut self.log as &mut dyn Write, &mut self.events] {
            writeln!(
                file,
                "# ARGOS {} | {name} | hora local e ms desde o início",
                env!("CARGO_PKG_VERSION")
            )?;
        }
        writeln!(self.log, "{}", summary::GUIDE)?;
        self.summary.base = self.clock.local_ms;
        inventory::write(&mut self.log)?;
        let opts = pipe.options;
        self.context.details = opts.details && !opts.sensors_only;
        if !opts.sensors_only {
            writeln!(self.log, "# ambiente\tARGOS\tPID\t{}", std::process::id())?;
        }
        let apps = if opts.sensors_only {
            "desativados"
        } else {
            "ativados"
        };
        writeln!(
            self.log,
            "# Intervalo inicial do painel: {} ms | processos: {apps} | limite em minutos: {} (0 = manual)",
            opts.interval_ms, opts.limit_minutes
        )?;
        writeln!(
            self.log,
            "# No final, procure '# Resumo' e '# Fim' para estatísticas e perdas. Sem '# Fim', trate como parcial ou em andamento."
        )?;
        writeln!(self.log, "# hora\tms\tapps\tquantidade_ou_estado")?;
        writeln!(self.log, "# hora\tms\tjanela-rede\tinício_ms\tfim_ms")?;
        writeln!(
            self.log,
            "# hora\tms\trede-atraso\teventos_fora_da_janela\tbytes_excluídos\tatraso_máximo_excluído_ms\tciclos_de_espera\teventos_aceitos_na_extensão\tbytes_aceitos_na_extensão"
        )?;
        writeln!(self.log, "# hora\tms\talvo\torigem\tcódigo_local\tmétodo")?;
        writeln!(
            self.log,
            "# hora\tms\tsensor\tchave\torigem\tvalor\tunidade\trepetições_ms_opcionais"
        )?;
        writeln!(
            self.log,
            "# hora\tms\ttop\tchave\taplicativo\tvalor\tunidade"
        )?;
        writeln!(
            self.log,
            "# hora\tms\tapp\tPID\texecutável\tCPU %\tRAM MiB\tGPU %\tVRAM atribuída MiB\tdisco MiB/s\trede Mbps\tVRAM_atribuída_por_GPU_MiB"
        )?;
        writeln!(
            self.log,
            "# Cada linha 'apps' inicia uma coleta. As linhas 'app' registram valores iniciais e mudanças. '-' sem leitura, '.' mantém o campo anterior do PID. Conte leituras pelo 'top' de cada recurso."
        )?;
        let columns = "PPID\tpai\tcriação_UTC\tserviços";
        let extras = if self.context.details {
            "\tcaminho\topções_filtradas"
        } else {
            ""
        };
        writeln!(
            self.log,
            "# hora\tms\tpresente/abriu/fechou\tPID\texecutável\t{columns}{extras}"
        )?;
        writeln!(
            self.log,
            "# hora\tms\tserviços\tPID\texecutável\tserviços_atualizados"
        )?;
        writeln!(
            self.events,
            "hora\tms\tevento\tPID\texecutável\t{columns}{extras}"
        )?;
        let mut flushed = Instant::now();
        let mut losses = 0;
        let mut limit = (opts.limit_minutes > 0)
            .then(|| Duration::from_secs(u64::from(opts.limit_minutes) * 60));
        self.flush()?;
        loop {
            let mut wait = FLUSH.saturating_sub(flushed.elapsed());
            if let Some(duration) = limit {
                let remaining = duration.saturating_sub(self.clock.start.elapsed());
                if remaining.is_zero() {
                    pipe.sender.lock().unwrap().take();
                    limit = None;
                } else {
                    wait = wait.min(remaining);
                }
            }
            match rx.recv_timeout(wait) {
                Ok(batch) => self.batch(batch)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if flushed.elapsed() >= FLUSH {
                losses += self.report_loss(pipe)?;
                self.flush()?;
                flushed = Instant::now();
            }
        }
        losses += self.report_loss(pipe)?;
        self.finish_frames()?;
        self.flush()?;
        self.summary.write(&mut self.log)?;
        self.log.flush()?;
        writeln!(self.log, "# Fim | lotes perdidos: {losses}")?;
        self.log.flush()?;
        if losses != 0 {
            return Err(io::Error::other(format!(
                "Log incompleto. {losses} lotes perdidos."
            )));
        }
        Ok(())
    }

    fn finish_gaps(&mut self) -> io::Result<()> {
        for gap in self.gaps.drain(..) {
            gap.write(&mut self.log)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Give each file a chance to persist accepted data, even if its peer failed.
        let result = self.finish_gaps();
        result.and(self.log.flush()).and(self.events.flush())
    }

    fn report_loss(&mut self, pipe: &Pipe) -> io::Result<u64> {
        let lost = pipe.lost.swap(0, Ordering::Relaxed);
        if lost != 0 {
            self.finish_frames()?;
            self.finish_gaps()?;
            self.summary.interrupt(true);
            writeln!(self.log, "# Fila cheia. {lost} lotes perdidos.")?;
            writeln!(
                self.events,
                "# Fila cheia. A linha do tempo pode ter lacunas."
            )?;
        }
        Ok(lost)
    }

    fn finish_frames(&mut self) -> io::Result<()> {
        for metric in std::mem::take(&mut self.frames) {
            self.metric(metric)?;
        }
        Ok(())
    }

    fn sensors(&mut self, values: Vec<Metric>) -> io::Result<()> {
        for metric in values {
            if !metric.key.starts_with("present-") {
                self.metric(metric)?;
                continue;
            }
            if let Some(last) = self.frames.iter_mut().find(|m| m.key == metric.key) {
                let changed = last.at != metric.at || last.source != metric.source;
                let previous = std::mem::replace(last, metric);
                if changed {
                    self.metric(previous)?;
                }
            } else {
                self.frames.push(metric);
            }
        }
        Ok(())
    }

    fn metric(&mut self, metric: Metric) -> io::Result<()> {
        let Some(t) = self.clock.stamp(metric.at) else {
            return Ok(());
        };
        let source = field(&metric.source);
        let unit = metric.unit.trim();
        let (value, status) = match metric.reading {
            Reading::Value(v) if v.is_finite() => (Some(v), ""),
            Reading::Pending => (None, "pendente"),
            Reading::Unavailable if metric.key == "game-server-latency" && self.targets.timeout => {
                (None, "sem resposta ICMP")
            }
            Reading::Unavailable if metric.key == "game-loss" && self.targets.timeout => {
                (None, "sem resposta ICMP na janela, perda desconhecida")
            }
            Reading::Unavailable => (None, "indisponível"),
            _ => (None, "erro"),
        };
        let extra = metric.detail.as_deref().map(field);
        let status = if value.is_none() {
            extra.as_deref().unwrap_or(status)
        } else {
            status
        };
        self.summary.end = self.summary.end.max(t.ms);
        self.summary
            .sample(t.ms, metric.key, &source, unit, value, status);
        if let Some(i) = self
            .gaps
            .iter()
            .position(|g| g.key == metric.key && *g.source == source && g.unit == unit)
        {
            let gap = &mut self.gaps[i];
            if status == gap.status
                && gap.value.map(f64::to_bits) == value.map(f64::to_bits)
                && t.ms >= gap.first.ms + gap.offsets.last().copied().unwrap_or(0)
                && gap.offsets.len() < 63
            {
                gap.offsets.push(t.ms - gap.first.ms);
                return Ok(());
            }
            self.gaps.swap_remove(i).write(&mut self.log)?;
        }
        // Frame revisions and game measurements must remain adjacent to
        // their original target. Other runs end at the next periodic flush.
        if let Some(v) = value
            && (metric.key.starts_with("present-") || metric.key.starts_with("game-"))
        {
            writeln!(
                self.log,
                "{t}\t{}\tsensor\t{}\t{source}\t{v}\t{unit}",
                t.ms, metric.key
            )?;
        } else {
            if self.gaps.len() >= 512 {
                self.finish_gaps()?;
            }
            self.gaps.push(Gap {
                first: t,
                key: metric.key,
                source: match source {
                    std::borrow::Cow::Borrowed(_) => metric.source,
                    std::borrow::Cow::Owned(s) => s.into(),
                },
                unit,
                value,
                status: status.into(),
                offsets: Vec::new(),
            });
        }
        Ok(())
    }

    fn route(&mut self, route: Route) -> io::Result<()> {
        let Some(t) = self.clock.stamp(route.at) else {
            return Ok(());
        };
        let (id, method) = if let Some((ip, method)) = route.remote {
            let known = &mut self.targets.addresses;
            let id = if let Some(&id) = known.get(&ip) {
                id
            } else if known.len() < 256 {
                let id = known.len() + 1;
                known.insert(ip, id);
                id
            } else {
                0
            };
            (id, method)
        } else {
            (0, "espera")
        };
        self.targets.timeout = route.timeout;
        let current = (route.source, id, method);
        if self.targets.last.as_ref() != Some(&current) {
            // Close missing runs before changing the method or destination.
            self.finish_gaps()?;
            let source = field(&current.0);
            writeln!(self.log, "{t}\t{}\talvo\t{source}\t{id}\t{method}", t.ms)?;
            self.summary.route(&source, id, method);
            self.targets.last = Some(current);
        }
        Ok(())
    }

    fn batch(&mut self, batch: Batch) -> io::Result<()> {
        match batch {
            Batch::Context(key, value) => writeln!(
                self.log,
                "# ambiente\tinício do log\t{key}\t{}",
                field(&value)
            )?,
            Batch::Sensors(values) => self.sensors(values)?,
            Batch::Routed(values, route) => {
                self.route(route)?;
                self.sensors(values)?;
            }
            Batch::Processes(batch) => self.processes(*batch)?,
            Batch::Missing(at) => {
                if let Some(t) = self.clock.stamp(at) {
                    self.summary.end = self.summary.end.max(t.ms);
                    self.summary.failed += 1;
                    self.summary.interrupt(false);
                    writeln!(self.log, "{t}\t{}\tapps\tindisponível", t.ms)?;
                    writeln!(self.events, "{t}\t{}\tcoleta indisponível", t.ms)?;
                }
            }
        }
        Ok(())
    }

    fn event(&mut self, t: &Stamp, kind: &str, pid: u32, name: &str) -> io::Result<()> {
        let name = field(name);
        self.summary
            .protection
            .event(pid, &name, t.ms, kind == "fechou");
        for file in [&mut self.log as &mut dyn Write, &mut self.events] {
            let context = self
                .context
                .active
                .get(&pid)
                .map_or("?\t?\t?\t?", String::as_str);
            writeln!(file, "{t}\t{}\t{kind}\t{pid}\t{name}\t{context}", t.ms)?;
        }
        self.summary.events[match kind {
            "presente" => 0,
            "abriu" => 1,
            _ => 2,
        }] += 1;
        if kind != "presente" {
            self.recent.lock().unwrap().push(Event {
                time: t.to_string(),
                pid,
                name: name.into_owned(),
                opened: kind == "abriu",
            });
        }
        Ok(())
    }

    fn processes(&mut self, mut sample: Processes) -> io::Result<()> {
        use Resource::*;
        let Some(t) = self.clock.stamp(sample.at) else {
            return Ok(());
        };
        writeln!(self.log, "{t}\t{}\tapps\t{}", t.ms, sample.rows.len())?;
        let network_span = sample.network_span.map(|(start, end)| {
            let ms =
                |at: Instant| at.saturating_duration_since(self.clock.start).as_millis() as u64;
            (ms(start), ms(end))
        });
        if let Some((start, end)) = network_span {
            writeln!(self.log, "{t}\t{}\tjanela-rede\t{start}\t{end}", t.ms)?;
        }
        let delay = sample.network_delay;
        let (late, bytes) = delay.dropped;
        let (retained, included) = delay.retained;
        if late > 0 || retained > 0 {
            writeln!(
                self.log,
                "{t}\t{}\trede-atraso\t{late}\t{bytes}\t{}\t{}\t{retained}\t{included}",
                t.ms, delay.max_ms, delay.periods
            )?;
            self.summary.delay(delay);
        }
        self.summary.end = self.summary.end.max(t.ms);
        self.summary.cycles += 1;
        let baseline = self.previous.is_none();
        let mut previous = self.previous.take().unwrap_or_default();
        for (&pid, old) in &previous {
            if sample.rows.get(&pid).is_none_or(|p| p.born != old.born) {
                self.event(&t, "fechou", pid, &old.name)?;
                self.context.exit(pid);
                self.summary.totals.exit(pid);
            }
        }
        let new_process = sample
            .rows
            .iter()
            .any(|(pid, p)| previous.get(pid).is_none_or(|old| old.born != p.born));
        let refresh = self.context.refresh(t.ms, new_process);
        for (&pid, row) in &sample.rows {
            if previous.get(&pid).is_none_or(|old| old.born != row.born) {
                self.context.start(pid, row, &sample.rows);
                self.summary
                    .totals
                    .start(pid, &field(&row.name), &self.context.active[&pid]);
                self.event(
                    &t,
                    if baseline { "presente" } else { "abriu" },
                    pid,
                    &row.name,
                )?;
            } else if refresh && let Some(hosted) = self.context.update(pid) {
                let name = field(&row.name);
                writeln!(self.log, "{t}\t{}\tserviços\t{pid}\t{name}\t{hosted}", t.ms)?;
                writeln!(
                    self.events,
                    "{t}\t{}\tserviços\t{pid}\t{name}\t{}",
                    t.ms, self.context.active[&pid]
                )?;
            }
        }
        let mut decimal = String::with_capacity(24);
        for (&pid, row) in &mut sample.rows {
            let mut old = previous.get_mut(&pid).filter(|p| p.born == row.born);
            for (i, ranking) in sample.rankings.iter().enumerate() {
                match ranking {
                    None => row.usage[i] = old.as_ref().and_then(|p| p.usage[i]),
                    Some(Ranking::Ready(_)) => {}
                    _ => row.usage[i] = None,
                }
            }
            let same_split = if sample.rankings[Vram as usize].is_none() {
                row.adapters = old
                    .as_mut()
                    .map(|p| std::mem::take(&mut p.adapters))
                    .unwrap_or_default();
                old.is_some()
            } else {
                if row.usage[Vram as usize].is_none() {
                    row.adapters.clear();
                }
                row.adapters.sort_unstable_by_key(|x| (x.0, x.1));
                old.as_ref().is_some_and(|p| p.adapters == row.adapters)
            };
            let old = old.as_deref();
            if same_split && old.is_some_and(|p| p.usage == row.usage && p.name == row.name) {
                continue;
            }
            // Read the same decimal as replay, including halfway cases.
            let mut fields = [None; 6];
            write!(self.log, "{t}\t{}\tapp\t{pid}\t{}", t.ms, field(&row.name))?;
            for (dest, resource) in fields.iter_mut().zip([Cpu, Ram, Gpu, Vram, Disk, Network]) {
                let i = resource as usize;
                let unchanged = old.is_some_and(|p| {
                    row.usage[i].is_some()
                        && p.usage[i].map(f64::to_bits) == row.usage[i].map(f64::to_bits)
                });
                if sample.rankings[i].is_none() || unchanged {
                    write!(self.log, "\t.")?;
                } else if let Some(v) = row.usage[i].filter(|v| v.is_finite()) {
                    use std::fmt::Write as _;
                    decimal.clear();
                    write!(&mut decimal, "{v:.4}").unwrap();
                    *dest = Some(decimal.parse().ok());
                    write!(
                        self.log,
                        "\t{}",
                        decimal.trim_end_matches('0').trim_end_matches('.')
                    )?;
                } else {
                    *dest = Some(None);
                    write!(self.log, "\t-")?;
                }
            }
            self.summary.totals.change(pid, fields.into_iter());
            if same_split {
                write!(self.log, "\t.")?;
            } else if row.adapters.is_empty() {
                write!(self.log, "\t-")?;
            } else {
                for (j, (luid, physical, value)) in row.adapters.iter().enumerate() {
                    let sep = if j == 0 { "\t" } else { "," };
                    write!(self.log, "{sep}{luid:016x}/{physical}={value:.4}")?;
                }
            }
            writeln!(self.log)?;
        }
        self.previous = Some(sample.rows);
        for (resource, ranking) in RESOURCES.into_iter().zip(sample.rankings) {
            let Some(ranking) = ranking else { continue };
            let index = match resource {
                Cpu => 0,
                Ram => 1,
                Gpu => 2,
                Vram => 3,
                Disk => 4,
                Network => 5,
            };
            let ready = matches!(ranking, Ranking::Ready(_));
            if index == 5
                && let Some(span) = network_span
            {
                self.summary.totals.network(span, ready);
            } else {
                self.summary.totals.tick(index, t.ms, ready);
            }
            let (key, unit) = crate::watch::app_metric(resource);
            let unit = unit.trim();
            match ranking {
                Ranking::Ready(rows) if !rows.is_empty() => {
                    let top = &rows[0];
                    self.summary
                        .leader(t.ms, key, &field(&top.name), unit, Some(top.value), "");
                    for row in rows.iter() {
                        writeln!(
                            self.log,
                            "{t}\t{}\ttop\t{key}\t{}\t{}\t{unit}",
                            t.ms,
                            field(&row.name),
                            row.value
                        )?;
                    }
                }
                state => {
                    let status = if let Some((mask, detail)) = &sample.io_error
                        && mask & resource.bit() != 0
                        && matches!(state, Ranking::Denied | Ranking::Unavailable)
                    {
                        detail.as_ref()
                    } else {
                        match state {
                            Ranking::Ready(_) => "0",
                            Ranking::Denied => "sem permissão",
                            Ranking::Unavailable => "indisponível",
                            Ranking::Pending => "pendente",
                        }
                    };
                    self.summary
                        .leader(t.ms, key, "", unit, status.parse().ok(), status);
                    writeln!(self.log, "{t}\t{}\ttop\t{key}\t\t{status}\t{unit}", t.ms)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // Use the real writer without recording the host inventory as a fictitious notebook.
    pub(crate) fn simulated_log(start: Instant, batches: Vec<Vec<Metric>>) -> Vec<u8> {
        let mut w = writer(start);
        w.summary.base = w.clock.local_ms;
        writeln!(
            w.log,
            "# ARGOS {} | SIMULAÇÃO | dados sintéticos, sem hardware real",
            env!("CARGO_PKG_VERSION")
        )
        .unwrap();
        writeln!(w.log, "{}", summary::GUIDE).unwrap();
        writeln!(
            w.log,
            "# ambiente\tSIMULAÇÃO\tBateria, carregador HID e duas GPUs Intel simuladas"
        )
        .unwrap();
        for batch in batches {
            w.batch(Batch::Sensors(batch)).unwrap();
        }
        w.flush().unwrap();
        w.summary.write(&mut w.log).unwrap();
        writeln!(w.log, "# Fim | lotes perdidos: 0").unwrap();
        w.log
    }

    fn writer(start: Instant) -> Writer<Vec<u8>, Vec<u8>> {
        writer_with(start, Vec::new(), Vec::new())
    }

    fn writer_with<L: Write, E: Write>(start: Instant, log: L, events: E) -> Writer<L, E> {
        Writer {
            log,
            events,
            recent: Arc::default(),
            clock: Clock {
                start,
                local_ms: 86_399_990,
            },
            previous: None,
            summary: Summary::default(),
            context: context::Context::default(),
            frames: Vec::new(),
            targets: Targets::default(),
            gaps: Vec::new(),
        }
    }

    fn snapshot(at: Instant, pids: &[(u32, u64)]) -> Processes {
        Processes {
            at,
            network_span: None,
            network_delay: NetworkDelay::default(),
            io_error: None,
            rows: pids
                .iter()
                .map(|&(pid, born)| {
                    let mut p = Process {
                        name: "app.exe".into(),
                        born,
                        ..Default::default()
                    };
                    p.usage[Resource::Ram as usize] = Some(8.);
                    (pid, p)
                })
                .collect(),
            rankings: std::array::from_fn(|_| Some(Ranking::Ready(Arc::default()))),
        }
    }

    #[test]
    fn route_changes_are_local_codes_and_timeouts_keep_their_meaning() {
        let start = Instant::now();
        let mut w = writer(start);
        for (ms, address, method) in [
            (0, "192.0.2.1", "ICMP"),
            (200, "192.0.2.1", "ICMP"),
            (400, "192.0.2.2", "TCP"),
        ] {
            let at = start + Duration::from_millis(ms);
            let route = Route {
                at,
                source: "PID 42".into(),
                remote: Some((address.parse().unwrap(), method)),
                timeout: method == "ICMP",
            };
            let metric = Metric {
                detail: None,
                at,
                key: "game-server-latency",
                unit: "ms",
                source: route.source.clone(),
                reading: if route.timeout {
                    Reading::Unavailable
                } else {
                    Reading::Value(15.)
                },
            };
            w.batch(Batch::Routed(vec![metric], route)).unwrap();
        }
        w.flush().unwrap();
        let log = String::from_utf8(w.log).unwrap();
        assert_eq!(log.matches("\talvo\t").count(), 2);
        assert!(log.contains("PID 42\t1\tICMP") && log.contains("PID 42\t2\tTCP"));
        assert!(log.contains("sem resposta ICMP\tms\t200"));
        assert!(!log.contains("192.0.2."));
    }
    #[test]
    fn failure_details_survive_compression_and_do_not_corrupt_columns() {
        let start = Instant::now();
        let mut w = writer(start);
        for ms in [0, 200, 400] {
            w.sensors(vec![Metric {
                at: start + Duration::from_millis(ms),
                source: "PID 42".into(),
                key: "present-fps",
                unit: "FPS",
                reading: if ms == 400 {
                    Reading::Value(65.)
                } else {
                    Reading::Unavailable
                },
                detail: (ms != 400).then(|| Arc::from("indisponível · DXGI\tWin32 1450")),
            }])
            .unwrap();
        }
        w.finish_frames().unwrap();
        let mut sample = snapshot(start + Duration::from_secs(1), &[]);
        sample.network_delay.dropped = (7, 1024);
        w.processes(sample).unwrap();
        w.summary.write(&mut w.log).unwrap();
        let text = String::from_utf8(w.log).unwrap();
        assert!(text.contains("indisponível · DXGI Win32 1450\tFPS\t200"));
        assert!(text.contains("\trede-atraso\t7\t1024"));
        assert!(text.contains("7 eventos fora da janela\t1024 bytes excluídos"));
        assert!(text.contains("# falha\tpresent-fps\tPID 42\t1"));
    }

    #[test]
    fn only_the_last_frame_revision_reaches_the_log_and_the_summary() {
        let start = Instant::now();
        let mut w = writer(start);
        for (ms, fps) in [(12, 5.949), (12, 7.368), (210, 75.)] {
            w.sensors(vec![Metric {
                detail: None,
                at: start + Duration::from_millis(ms),
                key: "present-fps",
                unit: "FPS",
                source: "PID 7".into(),
                reading: Reading::Value(fps),
            }])
            .unwrap();
            w.flush().unwrap();
        }
        w.finish_frames().unwrap();
        w.summary.write(&mut w.log).unwrap();
        let data = String::from_utf8(w.log).unwrap();
        assert_eq!(data.matches("\tsensor\tpresent-fps\t").count(), 2);
        assert!(!data.contains("5.949"));
        assert!(data.contains("FPS\t2\t0\t7.368\t12"));
    }

    #[test]
    fn numeric_runs_preserve_bits_and_stop_at_flush_or_state_change() {
        let now = Instant::now();
        let mut w = writer(now);
        for (ms, reading) in [
            (0, Reading::Value(0.)),
            (13, Reading::Value(0.)),
            (32, Reading::Value(-0.)),
            (55, Reading::Pending),
            (70, Reading::Value(1.25)),
            (101, Reading::Value(1.25)),
            (110, Reading::Value(1.25)),
            (120, Reading::Value(1.2500000000000002)),
        ] {
            w.batch(Batch::Sensors(vec![Metric {
                at: now + Duration::from_millis(ms),
                key: "cpu-usage",
                unit: "%",
                source: Arc::from("CPU"),
                detail: None,
                reading,
            }]))
            .unwrap();
            if ms == 101 {
                w.flush().unwrap();
            }
        }
        w.flush().unwrap();
        let log = String::from_utf8(w.log).unwrap();
        let rows: Vec<_> = log
            .lines()
            .map(|l| l.split_once("\tCPU\t").unwrap().1)
            .collect();
        assert_eq!(
            rows,
            [
                "0\t%\t13",
                "-0\t%",
                "pendente\t%",
                "1.25\t%\t31",
                "1.25\t%",
                "1.2500000000000002\t%"
            ]
        );
    }

    #[test]
    fn sensor_repetitions_preserve_timing_status_and_recovery() {
        let now = Instant::now();
        let mut w = writer(now);
        let mut send = |ms, reading| {
            w.batch(Batch::Sensors(vec![Metric {
                detail: None,
                at: now + Duration::from_millis(ms),
                key: "present-fps",
                unit: "FPS",
                source: Arc::from("Teste"),
                reading,
            }]))
            .unwrap();
        };
        for i in 0..65 {
            send(i * 11, Reading::Pending);
        }
        send(750, Reading::Unavailable);
        send(887, Reading::Unavailable);
        send(920, Reading::Value(0.));
        send(979, Reading::Pending);
        w.finish_frames().unwrap();
        w.flush().unwrap();
        let log = String::from_utf8(w.log).unwrap();
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 5);
        let offsets: Vec<_> = lines[0]
            .split('\t')
            .nth(7)
            .unwrap()
            .split(',')
            .map(|s| s.parse::<u64>().unwrap())
            .collect();
        assert_eq!(offsets, (1..64).map(|i| i * 11).collect::<Vec<_>>());
        assert!(lines[1].contains("\t704\tsensor\t"));
        assert!(lines[2].ends_with("indisponível\tFPS\t137"));
        assert!(lines[3].ends_with("\t0\tFPS"));
        assert!(lines[4].ends_with("pendente\tFPS"));
    }

    #[test]
    fn dedicated_memory_can_move_between_gpus_without_changing_the_total() {
        let now = Instant::now();
        let mut w = writer(now);
        for (i, first) in [8., 3., 3.].into_iter().enumerate() {
            let mut sample = snapshot(now + Duration::from_millis(i as u64 * 200), &[(7, 1)]);
            let row = sample.rows.get_mut(&7).unwrap();
            row.usage[Resource::Vram as usize] = Some(10.);
            row.adapters = vec![(2, 0, 10. - first), (1, 0, first)];
            w.processes(sample).unwrap();
        }
        let log = String::from_utf8(w.log).unwrap();
        assert_eq!(log.matches("\tapp\t").count(), 2);
        assert!(log.contains("0000000000000001/0=8.0000,0000000000000002/0=2.0000"));
        assert!(log.contains("0000000000000001/0=3.0000,0000000000000002/0=7.0000"));
    }

    #[test]
    fn initial_processes_are_not_openings_and_reused_pids_close_first() {
        let now = Instant::now();
        let mut w = writer(now);
        w.processes(snapshot(now, &[(7, 1)])).unwrap();
        assert!(w.recent.lock().unwrap().events.is_empty());
        w.batch(Batch::Missing(now)).unwrap();
        let next = now + Duration::from_millis(20);
        w.processes(snapshot(next, &[(7, 2), (8, 3)])).unwrap();
        w.processes(snapshot(next, &[(7, 2), (8, 3)])).unwrap();
        w.processes(snapshot(next, &[(8, 3)])).unwrap();
        let timeline = String::from_utf8(w.events).unwrap();
        assert!(timeline.starts_with("23:59:59.990\t0\tpresente\t7\tapp.exe"));
        assert!(timeline.contains("00:00:00.010\t20\tfechou\t7\tapp.exe"));
        assert!(timeline.find("fechou\t7") < timeline.find("abriu\t7"));
        assert_eq!(timeline.matches("abriu\t").count(), 2);
        assert_eq!(timeline.matches("fechou\t").count(), 2);
        assert_eq!(w.recent.lock().unwrap().revision, 4);
        let log = String::from_utf8(w.log).unwrap();
        assert_eq!(log.matches("\tapp\t").count(), 3);
        assert_eq!(log.matches("\tapps\t").count(), 5);
    }

    #[test]
    fn unavailable_is_not_zero_and_slower_resources_keep_their_cadence() {
        let now = Instant::now();
        let mut w = writer(now);
        let mut sample = snapshot(now, &[(7, 1)]);
        sample.rows.get_mut(&7).unwrap().usage = [Some(0.); 6];
        sample.rankings[Resource::Disk as usize] = Some(Ranking::Denied);
        w.processes(sample).unwrap();
        let mut next = snapshot(now, &[(7, 1)]);
        next.rankings[Resource::Disk as usize] = None;
        w.processes(next).unwrap();
        let log = String::from_utf8(w.log).unwrap();
        assert!(log.contains("apps-disk\t\tsem permissão\tMiB/s"));
        assert!(log.contains("app.exe\t0\t0\t0\t0\t-\t0"));
        assert!(log.contains("app.exe\t-\t8\t-\t-\t.\t-"));
    }

    #[test]
    fn sensor_batches_keep_original_times_and_ignore_pre_session_data() {
        let start = Instant::now();
        let mut w = writer(start);
        let mut rows = Vec::new();
        for (offset, reading) in [
            (-1i64, Reading::Value(55.0)),
            (10, Reading::Unavailable),
            (2, Reading::Value(0.0)),
            (2, Reading::Failed),
            (2, Reading::Pending),
        ] {
            rows.push(Metric {
                detail: None,
                at: start + Duration::from_millis((offset + 1) as u64) - Duration::from_millis(1),
                key: "test",
                source: Arc::from("GPU\t1\n"),
                unit: " W",
                reading,
            });
        }
        w.batch(Batch::Sensors(rows)).unwrap();
        w.flush().unwrap();
        let log = String::from_utf8(w.log).unwrap();
        assert_eq!(log.lines().count(), 4);
        assert!(log.contains("00:00:00.000\t10\tsensor\ttest\tGPU 1 \tindisponível\tW"));
        assert!(log.contains("23:59:59.992\t2\tsensor\ttest\tGPU 1 \t0\tW"));
        assert!(log.contains("\terro\tW") && log.contains("\tpendente\tW"));
    }

    #[test]
    fn full_disk_in_either_output_preserves_the_prefix_and_prevents_a_false_end_marker() {
        #[derive(Default)]
        struct Sink {
            bytes: Vec<u8>,
            flushes: usize,
            fail_at: usize,
        }
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.bytes.write(bytes)
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                if self.flushes == self.fail_at {
                    return Err(io::Error::from_raw_os_error(112)); // ERROR_DISK_FULL
                }
                Ok(())
            }
        }
        for (log, timeline) in [(2, 0), (0, 2), (3, 0)] {
            let (tx, rx) = mpsc::sync_channel(1);
            let producer = Producer(Arc::new(Pipe {
                sender: Mutex::new(Some(tx)),
                lost: AtomicU64::new(0),
                options: Options::default(),
            }));
            let now = Instant::now();
            producer.send(Batch::Missing(now));
            producer.close();
            let mut w = writer_with(
                now,
                Sink {
                    fail_at: log,
                    ..Default::default()
                },
                Sink {
                    fail_at: timeline,
                    ..Default::default()
                },
            );
            assert_eq!(
                w.run(rx, &producer.0, "test").unwrap_err().raw_os_error(),
                Some(112)
            );
            assert!(w.log.flushes >= 2 && w.events.flushes >= 2);
            let prefix = String::from_utf8(w.log.bytes).unwrap();
            assert!(prefix.contains("\tapps\tindisponível\n"));
            assert!(!prefix.lines().any(|s| s.starts_with("# Fim |")));
        }
    }

    #[test]
    fn unchanged_process_fields_reuse_only_the_same_lifetime_and_keep_adapter_state() {
        let now = Instant::now();
        let mut w = writer(now);
        let mut pids: Vec<_> = (1..=500).map(|i| (100000 + i, u64::from(i))).collect();
        for step in 0..=10 {
            if step == 10 {
                pids[0].1 += 1000;
            }
            let mut batch = snapshot(now + Duration::from_millis(step * 200), &pids);
            if step == 1 {
                batch.rankings[Resource::Vram as usize] = None;
            }
            for row in batch.rows.values_mut() {
                row.usage[Resource::Cpu as usize] = Some((step % 2) as f64);
                if step != 1 {
                    row.usage[Resource::Vram as usize] = Some(21.25);
                    row.adapters = vec![(123, 0, 21.25)];
                }
            }
            w.processes(batch).unwrap();
        }
        let log = String::from_utf8(w.log).unwrap();
        assert_eq!(log.matches("\tapp\t").count(), 5500);
        assert_eq!(
            log.matches("\tapp.exe\t1\t.\t-\t.\t-\t-\t.\n").count(),
            2500
        );
        assert_eq!(
            log.matches("\tapp.exe\t0\t8\t-\t21.25\t-\t-\t000000000000007b/0=21.2500\n")
                .count(),
            501
        );
    }

    #[test]
    fn bounded_queue_exposes_loss_and_keeps_accepted_batches() {
        let (tx, rx) = mpsc::sync_channel(1);
        let producer = Producer(Arc::new(Pipe {
            sender: Mutex::new(Some(tx)),
            lost: AtomicU64::new(0),
            options: Options::default(),
        }));
        let now = Instant::now();
        producer.send(Batch::Missing(now));
        producer.send(Batch::Missing(now));
        producer.close();
        producer.send(Batch::Missing(now));
        let mut w = writer(now);
        assert!(w.run(rx, &producer.0, "test").is_err());
        let log = String::from_utf8(w.log).unwrap();
        assert!(log.contains("lotes perdidos: 1"));
        assert_eq!(log.matches("indisponível").count(), 1);
    }

    #[test]
    fn display_history_is_bounded_without_pruning_the_file() {
        let now = Instant::now();
        let mut w = writer(now);
        let t = w.clock.stamp(now).unwrap();
        for pid in 1..=100 {
            w.event(&t, "abriu", pid, "test.exe").unwrap();
        }
        let view = w.recent.lock().unwrap();
        assert_eq!(view.events.len(), MAX_EVENTS);
        assert_eq!(view.events[0].pid, 100);
        assert_eq!(String::from_utf8(w.events).unwrap().lines().count(), 100);
    }

    #[test]
    fn automatic_end_drains_the_queue_and_sensor_mode_skips_processes() {
        let (tx, rx) = mpsc::sync_channel(4);
        let producer = Producer(Arc::new(Pipe {
            options: Options {
                interval_ms: 200,
                sensors_only: true,
                details: false,
                limit_minutes: 1,
            },
            sender: Mutex::new(Some(tx)),
            lost: AtomicU64::new(0),
        }));
        let now = Instant::now();
        let mut output = writer(now - Duration::from_secs(61));
        producer.send(Batch::Processes(Box::new(snapshot(now, &[(10, 1)]))));
        producer.send(Batch::Sensors(vec![Metric {
            detail: None,
            at: now,
            key: "cpu-usage",
            unit: "%",
            source: Arc::from("Sensor"),
            reading: Reading::Value(2.5),
        }]));
        output.run(rx, &producer.0, "teste").unwrap();
        let text = String::from_utf8(output.log).unwrap();
        assert!(text.contains("processos: desativados"));
        assert!(text.contains("# série\tcpu-usage\tUso da CPU\tSensor\t%\t1\t0\t2.5\t61000"));
        assert!(!text.contains("app.exe"));
        assert!(text.ends_with("# Fim | lotes perdidos: 0\n"));
        assert!(producer.0.sender.lock().unwrap().is_none());
    }

    #[test]
    fn closing_with_live_producer_clones_drains_the_correct_session() {
        let root = std::env::temp_dir().join(format!("argos-log-test-{}", std::process::id()));
        let mut first = Session::start(&root, Options::default()).unwrap();
        let stale = first.producer.clone();
        stale.send(Batch::Processes(Box::new(snapshot(
            Instant::now(),
            &[(55, 1)],
        ))));
        first.stop().unwrap();
        stale.send(Batch::Missing(Instant::now()));
        let second = Session::start(&root, Options::default()).unwrap();
        assert_ne!(first.directory, second.directory);
        let dirs = [first.directory.clone(), second.directory.clone()];
        drop(second);
        for (i, dir) in dirs.into_iter().enumerate() {
            let text = fs::read_to_string(dir.join("log.txt")).unwrap();
            assert!(text.ends_with("lotes perdidos: 0\n"));
            assert_eq!(text.contains("app.exe"), i == 0);
            assert!(!text.contains("indisponível"));
            fs::remove_file(dir.join("log.txt")).unwrap();
            fs::remove_file(dir.join("timeline.txt")).unwrap();
            fs::remove_dir(dir).unwrap();
        }
        let _ = fs::remove_dir(root);
    }
}
