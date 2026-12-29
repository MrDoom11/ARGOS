//! Read a fixed, newline-terminated snapshot. Small time/offset blocks allow
//! delayed sensor rows to overlap. Never map the file or keep per-sample history.
use crate::apps::Resource::*;
use crate::recording::distribution::{COLUMNS, Distribution};
use crate::recording::summary::{GUIDE, Protection, RATE_GAP_MS, Stats, Summary};
use crate::watch::{app_metric, sensor_label};
use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
mod insights;

pub(super) const RES: [(&str, &str); 6] = [
    ("CPU", "%"),
    ("RAM", "MiB"),
    ("GPU", "%"),
    ("VRAM atribuída", "MiB"),
    ("Disco", "MiB/s"),
    ("Rede", "Mbps"),
];
fn resource(key: &str) -> Option<usize> {
    [Cpu, Ram, Gpu, Vram, Disk, Network]
        .iter()
        .position(|&r| app_metric(r).0 == key)
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub(super) struct Sensor {
    pub key: String,
    pub source: String,
    pub unit: String,
}
impl Sensor {
    pub fn name(&self) -> String {
        format!("{}  ·  {}", sensor_label(&self.key), self.source)
    }
}
#[derive(Default, Debug)]
pub(super) struct Catalog {
    pub header: String,
    pub environment: Vec<String>,
    pub devices: Vec<String>,
    pub sensors: Vec<Sensor>,
    pub apps: Vec<(String, u32)>,
    pub end: u64,
    pub lost: Option<u64>,
    pub base: u64,
    pub warnings: usize,
}
impl Catalog {
    pub fn metric(&self, index: usize) -> Option<(String, &'static str)> {
        if let Some(&(key, unit)) = RES.get(index) {
            return Some((key.to_owned(), unit));
        }
        let device = self.devices.get(index - RES.len())?;
        let (luid, physical) = device.split_once('/')?;
        let name = self
            .environment
            .iter()
            .find_map(|line| {
                let mut f = line.strip_prefix("# ambiente\tGPU\t")?.split('\t');
                (f.next()? == luid).then(|| f.next()).flatten()
            })
            .unwrap_or(luid);
        Some((
            format!("VRAM atribuída · {name} · {physical} [{luid}]"),
            "MiB",
        ))
    }
    pub fn metric_label(&self, index: usize) -> Option<String> {
        let (name, unit) = self.metric(index)?;
        Some(format!("{name}  ·  {unit}"))
    }
    pub fn quality(&self) -> String {
        let mut status = match self.lost {
            None => "Parcial ou em curso".to_owned(),
            Some(0) => "Encerrado · sem perdas de fila".into(),
            Some(n) => format!("Incompleto · {n} lotes perdidos"),
        };
        if self.warnings > 0 {
            status.push_str(&format!(" · {} avisos de leitura", self.warnings));
        }
        status
    }
    pub fn time(&self, ms: u64) -> String {
        let ms = self.base + ms;
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            ms / 3600000 % 24,
            ms / 60000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    }
    pub fn initial(&self) -> Query {
        Query {
            from: 0,
            to: self.end,
            cursor: self.end,
            sensor: self
                .sensors
                .iter()
                .position(|s| s.key == "cpu-usage")
                .unwrap_or(0),
            app: if self.sensors.is_empty() {
                Some(0)
            } else {
                None
            },
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Query {
    pub from: u64,
    pub to: u64,
    pub cursor: u64,
    pub sensor: usize,
    pub app: Option<usize>,
}
impl Query {
    pub fn zoom(&mut self, end: u64, focus: u64, new_span: u64) {
        let span = new_span.clamp(1, end.max(1)).min(end);
        self.from = focus.saturating_sub(span / 2).min(end - span);
        self.to = self.from + span;
        self.cursor = focus.clamp(self.from, self.to);
    }
    pub fn series(&self, c: &Catalog) -> Sensor {
        if let Some(i) = self.app {
            let (name, pid) = &c.apps[i];
            let (key, unit) = c.metric(self.sensor).expect("valid process metric");
            Sensor {
                key,
                source: format!("{name} · PID {pid}"),
                unit: unit.into(),
            }
        } else {
            c.sensors[self.sensor].clone()
        }
    }
    fn slot(&self, ms: u64, n: usize) -> usize {
        (((ms - self.from) * (n as u64)) / (self.to - self.from + 1)) as usize
    }
    fn includes(&self, ms: u64) -> bool {
        (self.from..=self.to).contains(&ms)
    }
}
#[derive(Default)]
struct Block {
    offset: u64,
    size: u64,
    low: u64,
    high: u64,
}
pub(super) struct Log {
    file: File,
    blocks: Vec<Block>,
    max_network_lag: u64,
    lifetimes: Lifetimes,
    protection: Protection,
    pub info: std::sync::Arc<Catalog>,
}

// A compressed sensor row can straddle an exit, be written after it, or be
// read in a zoom that excludes both lifecycle events. Index once and apply
// the same timestamp test to the chart, CSV, summaries and profile replay.
#[derive(Default)]
struct Lifetimes {
    by_pid: HashMap<u32, Vec<(u64, u64)>>,
    count: usize,
}
impl Lifetimes {
    fn event(&mut self, pid: u32, ms: u64, closed: bool) -> io::Result<()> {
        if let Some(last) = self.by_pid.get_mut(&pid).and_then(|v| v.last_mut())
            && last.1 == u64::MAX
        {
            last.1 = ms;
        }
        if !closed {
            if self.count >= 65536 {
                return Err(invalid("Limite de 65.536 instâncias por sessão atingido."));
            }
            self.by_pid.entry(pid).or_default().push((ms, u64::MAX));
            self.count += 1;
        }
        Ok(())
    }
    fn accepts(&self, r: &Row) -> bool {
        let source = match r.kind {
            "sensor" => r.source,
            "alvo" => r.key,
            _ => return true,
        };
        let Some(pid) = source
            .strip_prefix("PID ")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            return true;
        };
        // Sensor-only recordings have no process inventory.
        self.by_pid.get(&pid).is_none_or(|spans| {
            let n = spans.partition_point(|&(start, _)| start <= r.ms);
            n > 0 && r.ms <= spans[n - 1].1
        })
    }
}
#[derive(Clone, Copy)]
struct Row<'a> {
    ms: u64,
    hour: &'a str,
    kind: &'a str,
    key: &'a str,
    source: &'a str,
    value: &'a str,
    unit: &'a str,
    extra: &'a str,
}
impl<'a> Row<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        if line.starts_with("# Fila cheia.") {
            // Only used in replay. The index and sample counts ignore comments.
            return Some(Self {
                kind: "perda",
                ms: 0,
                hour: "",
                key: "",
                source: "",
                value: "",
                unit: "",
                extra: "",
            });
        }
        let mut f = line.splitn(8, '\t');
        let hour = f.next()?;
        let ms = f.next()?.parse::<u64>().ok()?;
        // Reject corrupt time values before any time/pixel arithmetic.
        if ms > 315_576_000_000 || !valid_time(hour) {
            return None;
        }
        let kind = f.next()?;
        let key = f.next()?;
        let source = f.next().unwrap_or_default();
        let value = f.next().unwrap_or_default();
        let unit = f.next().unwrap_or_default();
        let extra = f.next().unwrap_or_default();
        match kind {
            "app" if !extra.is_empty() => (),
            "sensor" | "top" if !value.is_empty() => (),
            "serviços" if !source.is_empty() => (),
            "presente" | "abriu" | "fechou" if !source.is_empty() => (),
            "apps" => (),
            "rede-atraso" if key.parse::<u64>().is_ok() && source.parse::<u64>().is_ok() => (),
            "alvo"
                if source.parse::<usize>().is_ok()
                    && matches!(value, "TCP" | "ICMP" | "espera") => {}
            "janela-rede" if matches!((key.parse::<u64>(), source.parse::<u64>()), (Ok(start), Ok(end)) if start <= end && end <= ms) =>
                {}
            _ => return None,
        }
        Some(Self {
            ms,
            hour,
            kind,
            key,
            source,
            value,
            unit,
            extra,
        })
    }
    fn base(&self) -> Option<u64> {
        let mut parts = self.hour.split([':', '.']);
        let mut next = || parts.next()?.parse::<u16>().ok().map(u64::from);
        let local = ((next()? * 60 + next()?) * 60 + next()?) * 1000 + next()?;
        Some((local + 86_400_000 - self.ms % 86_400_000) % 86_400_000)
    }
    fn offsets(&self) -> impl Iterator<Item = u64> + '_ {
        let raw = if self.kind == "sensor" && !self.extra.is_empty() {
            self.extra
        } else {
            ""
        };
        raw.split(',')
            .filter_map(|v| v.parse::<u64>().ok())
            .filter(|x| *x <= 315_576_000_000 - self.ms)
            .take(63)
    }
    fn last_ms(&self) -> io::Result<u64> {
        if self.kind != "sensor" || self.extra.is_empty() {
            return Ok(self.ms);
        }
        // Validate the complete run in one pass when indexing. Older logs
        // can store repeated *statuses* out of order.
        let mut high = 0;
        for (i, raw) in self.extra.split(',').enumerate() {
            let offset = raw
                .parse::<u64>()
                .ok()
                .filter(|&v| i < 63 && v <= 315_576_000_000 - self.ms)
                .ok_or_else(|| invalid("Repetições de sensor inválidas."))?;
            if offset < high && number(self.value).is_some() {
                return Err(invalid("Repetições de sensor fora de ordem."));
            }
            high = high.max(offset);
        }
        Ok(self.ms + high)
    }
    fn split(&self) -> &str {
        self.extra.split('\t').nth(4).unwrap_or("-")
    }
    // Event fields after the service list may contain private diagnostic data.
    fn relation(&self) -> String {
        let mut fields = self.extra.split('\t');
        let created = fields.next().unwrap_or_default();
        let Some(services) = fields.next() else {
            return String::new();
        };
        format!("{}\t{}\t{created}\t{services}", self.value, self.unit)
    }
    fn app_value(&self, i: usize) -> &str {
        match i {
            0 => self.value,
            1 => self.unit,
            _ => self.extra.split('\t').nth(i - 2).unwrap_or("-"),
        }
    }
}
fn valid_time(hour: &str) -> bool {
    let [h, u, b':', m, v, b':', s, w, b'.', a, b, c] = *hour.as_bytes() else {
        return false;
    };
    (b'0'..=b'2').contains(&h)
        && (h != b'2' || u <= b'3')
        && (b'0'..=b'5').contains(&m)
        && (b'0'..=b'5').contains(&s)
        && [u, v, w, a, b, c].iter().all(u8::is_ascii_digit)
}
fn number(field: &str) -> Option<f64> {
    field
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && v.abs() <= 1e100)
}
fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn lines(
    file: &mut File,
    size: u64,
    cancel: &dyn Fn() -> bool,
    mut visit: impl FnMut(&str, u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut input = BufReader::with_capacity(128 * 1024, file.take(size));
    let mut text = Vec::with_capacity(384);
    loop {
        text.clear();
        let bytes = (&mut input).take(16385).read_until(b'\n', &mut text)?;
        if bytes > 16384 {
            return Err(invalid("Linha longa demais para um log do ARGOS."));
        }
        if bytes == 0 || text.last() != Some(&b'\n') {
            break;
        }
        if cancel() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let line = std::str::from_utf8(&text)
            .map_err(|_| invalid("O log contém uma linha que não está em UTF-8."))?;
        visit(line.trim_end_matches(['\r', '\n']), bytes as u64)?;
    }
    Ok(())
}

// Older logs may contain partial revisions of a Present window. The window
// timestamp stays fixed until the next bucket. Keep one value per series,
// across index blocks, shared by charts, CSV and exported statistics.
#[derive(Default)]
struct FrameRows {
    pending: Vec<(String, String, String, u64, String)>,
}
impl FrameRows {
    fn push(&mut self, r: &Row, visit: &mut impl FnMut(&Row) -> io::Result<()>) -> io::Result<()> {
        if r.kind != "sensor" || !r.key.starts_with("present-") {
            if r.kind == "perda" {
                self.finish(visit)?;
            }
            return visit(r);
        }
        if let Some((key, source, unit, ms, value)) = self
            .pending
            .iter_mut()
            .find(|(k, _, u, _, _)| k == r.key && u == r.unit)
        {
            // The writer has one active target per frame sensor. Deliver
            // its last row on retarget, before the next PID's recovery.
            if *ms != r.ms || source != r.source {
                visit(&Row {
                    hour: "",
                    ms: *ms,
                    kind: "sensor",
                    key,
                    source,
                    unit,
                    value,
                    extra: "",
                })?;
            }
            *ms = r.ms;
            if source != r.source {
                r.source.clone_into(source);
            }
            r.value.clone_into(value);
        } else {
            self.pending.push((
                r.key.into(),
                r.source.into(),
                r.unit.into(),
                r.ms,
                r.value.into(),
            ));
        }
        Ok(())
    }
    fn finish(&mut self, visit: &mut impl FnMut(&Row) -> io::Result<()>) -> io::Result<()> {
        for (key, source, unit, ms, value) in self.pending.drain(..) {
            visit(&Row {
                hour: "",
                ms,
                kind: "sensor",
                key: &key,
                source: &source,
                unit: &unit,
                value: &value,
                extra: "",
            })?;
        }
        Ok(())
    }
}

impl Log {
    pub fn open(path: &Path, cancel: &dyn Fn() -> bool) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut info = Catalog::default();
        let mut apps = BTreeSet::new();
        let mut lifetimes = Lifetimes::default();
        let mut protection = Protection::default();
        let mut max_network_lag = 0;
        let mut blocks = Vec::new();
        let mut block = Block {
            low: u64::MAX,
            ..Default::default()
        };
        let mut first = true;
        lines(&mut file, len, cancel, |line, bytes| {
            if block.size == 0 && block.offset == 0 {
                if !line.starts_with("# ARGOS ") || !line.contains(" | ") {
                    return Err(invalid("Selecione o log.txt de uma sessão do ARGOS."));
                }
                info.header = line.to_owned();
            }
            if (line.starts_with("# ambiente\t") || line.starts_with("# Intervalo inicial"))
                && info.environment.len() < 100
            {
                info.environment.push(line.chars().take(1024).collect());
            }
            if let Some(n) = line.strip_prefix("# Fim | lotes perdidos: ") {
                info.lost = n.parse().ok();
            } else if !line.starts_with('#') {
                if let Some(r) = Row::parse(line) {
                    if first {
                        info.base = r.base().ok_or_else(|| invalid("Hora inválida no log."))?;
                        first = false;
                    }
                    if block.size >= 256 * 1024 && matches!(r.kind, "apps" | "sensor") {
                        let offset = block.offset + block.size;
                        blocks.push(std::mem::replace(
                            &mut block,
                            Block {
                                offset,
                                low: u64::MAX,
                                ..Default::default()
                            },
                        ));
                    }
                    block.low = block.low.min(r.ms);
                    let last = r.last_ms()?;
                    block.high = block.high.max(last);
                    info.end = info.end.max(last);
                    match r.kind {
                        "janela-rede" => {
                            if let Ok(begin) = r.key.parse::<u64>() {
                                max_network_lag = max_network_lag.max(r.ms.saturating_sub(begin));
                            }
                        }
                        "sensor"
                            if !info.sensors.iter().any(|s| {
                                s.key == r.key && s.source == r.source && s.unit == r.unit
                            }) =>
                        {
                            if info.sensors.len() >= 512 {
                                return Err(invalid("Limite de 512 séries por arquivo atingido."));
                            }
                            info.sensors.push(Sensor {
                                key: r.key.into(),
                                source: r.source.into(),
                                unit: r.unit.into(),
                            });
                        }
                        "app" => {
                            for device in r
                                .split()
                                .split(',')
                                .filter_map(|item| item.split_once('=').map(|x| x.0))
                            {
                                if device.len() <= 32
                                    && device.contains('/')
                                    && !info.devices.iter().any(|s| s == device)
                                    && info.devices.len() < 64
                                {
                                    info.devices.push(device.into());
                                }
                            }
                        }
                        "presente" | "abriu" | "fechou" => {
                            if let Ok(pid) = r.key.parse() {
                                let closed = r.kind == "fechou";
                                lifetimes.event(pid, r.ms, closed)?;
                                protection.event(pid, r.source, r.ms, closed);
                                if !closed {
                                    apps.insert((r.source.to_owned(), pid));
                                }
                                if apps.len() > 32768 {
                                    return Err(invalid(
                                        "Limite de 32.768 processos por sessão atingido.",
                                    ));
                                }
                            }
                        }
                        _ => (),
                    }
                } else {
                    info.warnings += 1;
                }
            }
            block.size += bytes;
            Ok(())
        })?;
        if info.sensors.is_empty() && apps.is_empty() {
            return Err(invalid(
                "Sem amostras completas. Abra log.txt ou atualize após a próxima coleta.",
            ));
        }
        blocks.push(block);
        info.apps = apps.into_iter().collect();
        info.apps
            .sort_by_cached_key(|(name, pid)| (name.to_lowercase(), *pid));
        info.sensors.sort_by_cached_key(Sensor::name);
        Ok(Self {
            file,
            blocks,
            max_network_lag,
            lifetimes,
            protection,
            info: std::sync::Arc::new(info),
        })
    }

    fn scan(
        &mut self,
        q: Query,
        cancel: &dyn Fn() -> bool,
        mut visit: impl FnMut(&Row) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut frames = FrameRows::default();
        let mut visit = |r: &Row| {
            if self.lifetimes.accepts(r) {
                visit(r)?;
            }
            Ok(())
        };
        for b in &self.blocks {
            // Deltas for an individual PID need the preceding state. Sensor
            // queries can seek directly to the overlapping blocks.
            if b.low > q.to || (q.app.is_none() && b.high < q.from) {
                continue;
            }
            self.file.seek(SeekFrom::Start(b.offset))?;
            lines(&mut self.file, b.size, cancel, |line, _| {
                if let Some(r) = Row::parse(line)
                    && r.ms <= q.to
                {
                    frames.push(&r, &mut visit)?;
                    if r.kind == "sensor" && !r.extra.is_empty() {
                        for offset in r.offsets() {
                            if r.ms + offset <= q.to {
                                frames.push(
                                    &Row {
                                        ms: r.ms + offset,
                                        ..r
                                    },
                                    &mut visit,
                                )?;
                            }
                        }
                    }
                }
                Ok(())
            })?;
        }
        frames.finish(&mut visit)
    }
}

#[derive(Default, Debug)]
pub(super) struct Rank {
    pub ms: Option<u64>,
    pub leaders: Vec<String>,
}
#[derive(Default, Debug)]
pub(super) struct Event {
    pub ms: u64,
    pub action: String,
    pub pid: u32,
    pub name: String,
    relation: String,
}
pub(super) const BINS: usize = 1200;
// Timeline, cursor rankings and process context are shared across all curves.
pub(super) struct View {
    pub primary: Trace,
    pub extra: Vec<(usize, Trace)>,
    pub markers: Vec<u8>,
    pub events: Vec<Event>,
    pub ranks: [Rank; 6],
    pub context: String,
}

impl Default for View {
    fn default() -> Self {
        Self {
            primary: Trace::default(),
            extra: Vec::new(),
            markers: vec![0; BINS],
            events: Vec::new(),
            ranks: Default::default(),
            context: String::new(),
        }
    }
}

pub(super) struct Trace {
    pub stats: Stats,
    pub bins: Vec<Stats>,
    pub nearest: Option<(u64, Option<f64>)>,
    pub status: String,
}

impl Default for Trace {
    fn default() -> Self {
        Self {
            stats: Stats::default(),
            bins: vec![Stats::default(); BINS],
            nearest: None,
            status: String::new(),
        }
    }
}

impl Trace {
    fn sample(&mut self, q: Query, ms: u64, value: Option<f64>, status: &str) {
        self.stats.push(ms, value);
        self.bins[q.slot(ms, BINS)].push(ms, value);
        if self
            .nearest
            .is_none_or(|(at, _)| (ms.abs_diff(q.cursor), ms) < (at.abs_diff(q.cursor), at))
        {
            self.nearest = Some((ms, value));
            status.clone_into(&mut self.status);
        }
    }
}

impl View {
    fn event(&mut self, q: Query, r: &Row) {
        if r.kind == "presente" {
            return;
        }
        self.markers[q.slot(r.ms, BINS)] |= if r.kind == "abriu" { 1 } else { 2 };
        if self.events.len() >= 8192 {
            return;
        }
        self.events.push(Event {
            ms: r.ms,
            action: r.kind.into(),
            pid: r.key.parse().unwrap_or_default(),
            name: r.source.into(),
            relation: r.relation(),
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Csv,
    Report,
}

fn csv_field(s: &str) -> String {
    let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", s.replace('"', "\"\""))
}

#[derive(Default)]
struct Report {
    all: Summary,
    highlights: insights::Highlights,
    trend: [Stats; 24],
    focus: Distribution,
    late_network: Option<(u64, u64)>,
}

impl Report {
    // ETW reports a completed window several cycles later. Only settle the
    // overlap for lifetimes already known at the cut. Never import future
    // processes, top entries, cursor readings or unrelated resource values.
    fn delayed_traffic(&mut self, r: &Row, until: u64) {
        let totals = &mut self.all.totals;
        match r.kind {
            "apps" => self.late_network = None,
            "presente" | "abriu" | "fechou" if let Ok(pid) = r.key.parse() => totals.exit(pid),
            "janela-rede" => {
                self.late_network = r
                    .key
                    .parse::<u64>()
                    .ok()
                    .zip(r.source.parse::<u64>().ok())
                    .filter(|&(start, end)| {
                        start < until && end.saturating_sub(start) <= RATE_GAP_MS
                    })
                    .map(|(start, end)| (start, end.min(until)));
            }
            "app"
                if self.late_network.is_some()
                    && let Ok(pid) = r.key.parse() =>
            {
                let raw = r.app_value(5);
                if raw != "." {
                    totals.change(
                        pid,
                        [None, None, None, None, None, Some(number(raw))].into_iter(),
                    );
                }
            }
            "top"
                if r.key == "apps-network"
                    && let Some(span) = self.late_network.take() =>
            {
                totals.network(span, number(r.value).is_some());
            }
            _ => {}
        }
    }
}

impl Log {
    pub fn view(&mut self, q: Query, cancel: &dyn Fn() -> bool) -> io::Result<View> {
        self.collect(q, &[], cancel, None, None)
    }

    pub fn compare(
        &mut self,
        q: Query,
        ids: &[usize],
        cancel: &dyn Fn() -> bool,
    ) -> io::Result<View> {
        self.collect(q, ids, cancel, None, None)
    }

    fn collect(
        &mut self,
        q: Query,
        ids: &[usize],
        cancel: &dyn Fn() -> bool,
        mut csv: Option<&mut dyn Write>,
        mut report: Option<&mut Report>,
    ) -> io::Result<View> {
        let info = self.info.clone();
        let series = q.series(&info);
        let selected = q.app.map(|i| &info.apps[i]);
        let mut view = View::default();
        // Use the same indexed scan, with a fixed number of bins per visible trace.
        for &i in ids {
            if i < info.sensors.len()
                && (q.app.is_some() || q.sensor != i)
                && !view.extra.iter().any(|(id, _)| *id == i)
                && view.extra.len() < super::overlay::LIMIT - 1
            {
                view.extra.push((i, Trace::default()));
            }
        }
        let mut process = None;
        let mut relation = String::new();
        let mut value = None;
        let mut seen = [false; 6];
        let mut network_span = None;
        let column = format!(
            "{};{};{}",
            csv_field(&series.key),
            csv_field(&series.source),
            csv_field(&series.unit)
        );
        if let Some(out) = csv.as_mut() {
            writeln!(out, "\u{feff}hora;ms;metrica;origem;unidade;valor;estado")?;
        }
        let mut scan = q;
        let network_lag = self.max_network_lag;
        if let Some(rep) = report.as_mut() {
            // Rebuild every live PID up to the left edge without retaining its history.
            rep.all.totals.from = q.from;
            rep.all.base = info.base;
            rep.all.protection = self.protection.clone();
            scan.from = 0;
            // A rate describes the preceding interval. Only report totals may
            // use the next timestamp, never graphs, events, ranks or CSV rows.
            scan.to =
                q.to.saturating_add(RATE_GAP_MS.max(network_lag))
                    .min(info.end);
        }
        self.scan(scan, cancel, |r| {
            let ms = r.ms;
            let inside = q.includes(ms);
            let mut reading = None;
            if let Some(rep) = report.as_mut() {
                if !inside
                    && r.kind == "sensor"
                    && ms.saturating_add(RATE_GAP_MS) >= q.from
                    && ms <= q.to.saturating_add(RATE_GAP_MS)
                {
                    rep.all
                        .rate(ms, r.key, r.source, r.unit, number(r.value), q.to);
                }
                if ms > q.to {
                    if network_lag > 0 {
                        rep.delayed_traffic(r, q.to);
                    }
                    return Ok(());
                }
                match r.kind {
                    "presente" | "abriu" if let Ok(pid) = r.key.parse() => {
                        rep.all.totals.start(pid, r.source, &r.relation());
                    }
                    "fechou" if let Ok(pid) = r.key.parse() => rep.all.totals.exit(pid),
                    "app" if let Ok(pid) = r.key.parse() => rep.all.totals.change(
                        pid,
                        [r.value, r.unit]
                            .into_iter()
                            .chain(r.extra.split('\t'))
                            .map(|v| (v != ".").then(|| number(v))),
                    ),
                    "apps" if r.key.parse::<u32>().is_err() => rep.all.interrupt(false),
                    "rede-atraso" if inside => {
                        let n = |s: &str| s.parse::<u64>().unwrap_or_default();
                        let (events, bytes) = r.extra.split_once('\t').unwrap_or_default();
                        rep.all.delay(crate::recording::NetworkDelay {
                            dropped: (n(r.key), n(r.source)),
                            retained: (n(events), n(bytes)),
                            max_ms: n(r.value),
                            periods: n(r.unit),
                        });
                    }
                    "alvo" => rep
                        .all
                        .route(r.key, r.source.parse().unwrap_or_default(), r.value),
                    "perda" => {
                        rep.all.interrupt(true);
                        rep.focus.interrupt();
                    }
                    _ => (),
                }
            }
            match r.kind {
                "sensor" if inside => {
                    for (i, trace) in &mut view.extra {
                        let s = &info.sensors[*i];
                        if s.key == r.key && s.source == r.source && s.unit == r.unit {
                            trace.sample(q, ms, number(r.value), r.value);
                            break;
                        }
                    }
                    if let Some(rep) = report.as_mut() {
                        rep.all
                            .sample(ms, r.key, r.source, r.unit, number(r.value), r.value);
                        rep.highlights.sensor(r);
                    }
                    if selected.is_none()
                        && series.key == r.key
                        && series.source == r.source
                        && series.unit == r.unit
                    {
                        reading = Some((number(r.value), r.value));
                    }
                }
                "apps" => {
                    seen.fill(false);
                    network_span = None;
                    let ok = r.key.parse::<u32>().is_ok();
                    if inside {
                        if !ok {
                            if process.is_some() {
                                reading = Some((None, "coleta indisponível"));
                            }
                            if ms <= q.cursor {
                                for rank in &mut view.ranks {
                                    rank.ms = Some(ms);
                                    rank.leaders = vec!["coleta indisponível".into()];
                                }
                            }
                        }
                        if let Some(rep) = report.as_mut() {
                            if ok {
                                rep.all.cycles += 1;
                            } else {
                                rep.all.failed += 1;
                            }
                        }
                    }
                }
                "janela-rede" => {
                    network_span = r.key.parse::<u64>().ok().zip(r.source.parse::<u64>().ok());
                }
                "presente" | "abriu" | "fechou" => {
                    let pid = r.key.parse::<u32>().ok();
                    if inside && let Some(rep) = report.as_mut() {
                        rep.all.events[match r.kind {
                            "presente" => 0,
                            "abriu" => 1,
                            _ => 2,
                        }] += 1;
                    }
                    let matches =
                        selected.is_none_or(|(name, id)| Some(*id) == pid && *name == r.source);
                    if inside && matches {
                        view.event(q, r);
                    }
                    if let Some((_, id)) = selected
                        && pid == Some(*id)
                    {
                        if inside && process.is_some() && r.kind == "fechou" {
                            // Do not draw a line across two unrelated lifetimes.
                            view.primary.bins[q.slot(ms, BINS)].missing += 1;
                            if let Some(rep) = report.as_mut() {
                                rep.focus.interrupt();
                            }
                        }
                        process = if matches && r.kind != "fechou" {
                            pid
                        } else {
                            None
                        };
                        if ms <= q.cursor {
                            relation = if process.is_some() {
                                r.relation()
                            } else {
                                String::new()
                            };
                        }
                        value = None;
                    }
                }
                "serviços"
                    if ms <= q.cursor
                        && process.is_some()
                        && r.key.parse::<u32>().ok() == process =>
                {
                    if let Some(pos) = relation.rfind('\t') {
                        relation.truncate(pos + 1);
                        relation.push_str(r.value);
                    }
                }
                "app"
                    if selected.is_some()
                        && process.is_some()
                        && r.key.parse::<u32>().ok() == process =>
                {
                    if let Some(device) = q
                        .sensor
                        .checked_sub(RES.len())
                        .and_then(|idx| info.devices.get(idx))
                    {
                        let map = r.split();
                        if map != "." {
                            value = map
                                .split(',')
                                .filter_map(|item| item.split_once('='))
                                .find_map(|(key, v)| if key == device { number(v) } else { None });
                        }
                    } else {
                        let field = r.app_value(q.sensor);
                        if field != "." {
                            value = number(field);
                        }
                    }
                }
                "top" if inside || report.is_some() => {
                    let Some(i) = resource(r.key) else {
                        return Ok(());
                    };
                    let first = !std::mem::replace(&mut seen[i], true);
                    let v = number(r.value);
                    if first {
                        if let Some(rep) = report.as_mut() {
                            if i == 5 {
                                rep.highlights.network(q, r, network_span);
                            }
                            if i == 5
                                && let Some(span) = network_span
                            {
                                rep.all.totals.network(span, v.is_some());
                            } else {
                                rep.all.totals.tick(i, ms, v.is_some());
                            }
                            if inside {
                                rep.all.leader(ms, r.key, r.source, r.unit, v, r.value);
                            }
                        }
                        if inside
                            && process.is_some()
                            && i == if q.sensor >= RES.len() { 3 } else { q.sensor }
                        {
                            reading = Some(if v.is_none() {
                                (None, r.value)
                            } else {
                                (value, "sem leitura")
                            });
                        }
                    }
                    if inside && ms <= q.cursor {
                        let rank = &mut view.ranks[i];
                        if first {
                            rank.ms = Some(ms);
                            rank.leaders.clear();
                        }
                        if rank.leaders.len() < 3 {
                            rank.leaders.push(match v {
                                Some(_) if r.source.is_empty() => "sem atividade".into(),
                                Some(v) => format!("{}  {v:.2} {}", r.source, r.unit),
                                None => r.value.to_owned(),
                            });
                        }
                    }
                }
                _ => (),
            }
            if let Some((v, reason)) = reading {
                let status = if v.is_some() { "" } else { reason };
                view.primary.sample(q, ms, v, status);
                if let Some(rep) = report.as_mut() {
                    rep.trend[q.slot(ms, 24)].push(ms, v);
                    rep.focus.push(&series.key, ms, v);
                }
                if let Some(out) = csv.as_mut() {
                    let raw = v
                        .map(|f| f.to_string().replace('.', ","))
                        .unwrap_or_default();
                    writeln!(
                        out,
                        "{};{ms};{column};{raw};{}",
                        csv_field(&info.time(ms)),
                        csv_field(status)
                    )?;
                }
            }
            Ok(())
        })?;
        if !relation.is_empty() {
            let mut fields = relation.split('\t');
            let [ppid, parent, created, services] =
                std::array::from_fn(|_| fields.next().unwrap_or("?"));
            view.context =
                format!("Pai {parent} (PID {ppid})  ·  Criação {created}  ·  Serviços {services}");
        }
        Ok(view)
    }

    pub fn export(
        &mut self,
        q: Query,
        format: Format,
        path: &Path,
        cancel: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let file = File::create_new(path).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                io::Error::other("O arquivo já existe. Escolha outro nome.")
            } else {
                e
            }
        })?;
        let mut out = BufWriter::new(file);
        let result = self
            .write(q, format, &mut out, cancel)
            .and_then(|_| out.flush());
        drop(out);
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    fn write(
        &mut self,
        q: Query,
        format: Format,
        out: &mut impl Write,
        cancel: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        if format == Format::Csv {
            self.collect(q, &[], cancel, Some(out), None)?;
            return Ok(());
        }
        let info = self.info.clone();
        let mut report = Report::default();
        let selected = self.collect(q, &[], cancel, None, Some(&mut report))?;
        let series = q.series(&info);
        writeln!(
            out,
            "# ARGOS | relatório de telemetria para análise | versão 6"
        )?;
        report.all.overview(out)?;
        writeln!(
            out,
            "{}\n# Origem: {} | {} \n# Intervalo inclusivo: {} a {} ms ({} a {}, hora local). O estado da fila vale para a sessão inteira. A integridade dos sensores considera o período selecionado.",
            GUIDE,
            info.header.trim_start_matches("# "),
            info.quality(),
            q.from,
            q.to,
            info.time(q.from),
            info.time(q.to)
        )?;
        writeln!(
            out,
            "# Recorte agregado, sem amostras brutas. Tendência e eventos da linha do tempo seguem o filtro. Séries, rankings e destaques automáticos consideram o conjunto do período."
        )?;
        for line in &info.environment {
            writeln!(out, "{line}")?;
        }
        report.all.end = q.to;
        report.all.write(out)?;
        report
            .highlights
            .write(self, q, &report.all.totals.leaders, out, cancel)?;
        if !selected.context.is_empty() {
            writeln!(
                out,
                "# Processo em foco no cursor\t{}\t{}",
                series.source, selected.context
            )?;
        }
        let mixed = report.all.mixed(&series.key, &series.source);
        if mixed {
            writeln!(
                out,
                "# Foco\t{}\t{}\t{}\tMúltiplos destinos ou métodos. Consulte rede_alvo para comparar as medições separadamente.",
                series.name(),
                series.key,
                series.unit
            )?;
        } else {
            writeln!(
                out,
                "# Foco\t{}\t{}\t{}\n# faixa\tinício_ms\tfim_ms\tválidas\tausentes\tmín\tmín_ms\tmédia\tmáx\tmáx_ms\nintervalo\t{}\t{}\t{}",
                series.name(),
                series.key,
                series.unit,
                q.from,
                q.to,
                selected.primary.stats.row()
            )?;
            writeln!(
                out,
                "# distribuição do foco\t{COLUMNS}\nfoco\t{}",
                report.focus.row(&series.key)
            )?;
            let edge = |i: u64| q.from + ((q.to - q.from + 1) * i).div_ceil(24);
            for (i, stat) in report.trend.iter().enumerate() {
                let left = edge(i as u64);
                let right = edge(i as u64 + 1);
                if right > left {
                    writeln!(out, "faixa\t{left}\t{}\t{}", right - 1, stat.row())?;
                }
            }
        }
        writeln!(
            out,
            "# Contexto: últimos rankings observados até o cursor e nos 5 s anteriores aos extremos, limitados ao recorte. Até 20 eventos mais próximos (±5 s) por instante."
        )?;
        let mut moments = vec![("cursor", q.cursor)];
        writeln!(
            out,
            "# evento\tms\tação\tPID\texecutável\tPPID\tpai\tcriação_UTC\tserviços"
        )?;
        if !mixed && selected.primary.stats.count != 0 {
            moments.extend([
                ("mínimo", selected.primary.stats.low_ms),
                ("máximo", selected.primary.stats.high_ms),
            ]);
        }
        for (label, ms) in moments {
            let near;
            let view = if ms == q.cursor {
                &selected
            } else {
                let at = Query {
                    from: ms.saturating_sub(5000).max(q.from),
                    to: (ms + 5000).min(q.to),
                    cursor: ms,
                    app: None,
                    sensor: 0,
                };
                // No PID replay is needed for the surrounding global rankings.
                near = self.view(
                    if info.sensors.is_empty() {
                        Query { app: q.app, ..at }
                    } else {
                        at
                    },
                    cancel,
                )?;
                &near
            };
            writeln!(out, "# {label}\t{ms}\t{}", info.time(ms))?;
            for (i, rank) in view.ranks.iter().enumerate() {
                if let Some(at) = rank.ms {
                    writeln!(
                        out,
                        "líderes\t{at}\t{}\t{}",
                        RES[i].0,
                        rank.leaders.join("\t")
                    )?;
                }
            }
            let mut events: Vec<_> = view
                .events
                .iter()
                .filter(|e| {
                    e.ms.abs_diff(ms) <= 5000
                        && q.app
                            .is_none_or(|i| info.apps[i].1 == e.pid && info.apps[i].0 == e.name)
                })
                .collect();
            events.sort_by_key(|e| e.ms.abs_diff(ms));
            events.truncate(20);
            events.sort_by_key(|e| e.ms);
            for event in events {
                writeln!(
                    out,
                    "evento\t{}\t{}\t{}\t{}\t{}",
                    event.ms, event.action, event.pid, event.name, event.relation
                )?;
            }
        }
        writeln!(out, "# Fim do relatório")
    }
}
