//! Export-only analysis. Pick a bounded set of instants on the statistics pass,
//! then correlate them and rebuild sparse PID values in one streaming replay.
use super::{Log, Query, Row, Stats, number, resource};
use std::io::{self, Write};

const INTERVAL: u64 = 500;
const LIMIT: usize = 20;
const PROFILE_LIMIT: usize = 16;

fn pid(source: &str) -> Option<u32> {
    source.strip_prefix("PID ")?.parse().ok()
}
fn fmt(x: Option<f64>) -> String {
    x.map_or_else(|| "-".into(), |x| format!("{x:.2}"))
}
fn peak(s: &Stats) -> String {
    fmt((s.count > 0).then_some(s.max))
}
fn mean(s: &Stats) -> String {
    fmt((s.count > 0).then_some(s.mean))
}

#[derive(Clone)]
struct Peak {
    key: String,
    source: String,
    unit: String,
    priority: u8,
    ms: u64,
    value: f64,
}
struct Transfer {
    ms: u64,
    start: u64,
    end: u64,
    timed: bool,
    app: String,
    mbps: f64,
    interfaces: std::collections::BTreeMap<String, [Stats; 2]>,
}
impl Transfer {
    fn sensor(&mut self, r: &Row) {
        if r.kind != "sensor" || r.ms <= self.start || r.ms > self.end || r.unit != "Mbps" {
            return;
        }
        let i = match r.key {
            "network-download" => 0,
            "network-upload" => 1,
            _ => return,
        };
        if self.interfaces.len() < 8 || self.interfaces.contains_key(r.source) {
            self.interfaces.entry(r.source.into()).or_default()[i].push(r.ms, number(r.value));
        }
    }
    fn write(&self, out: &mut impl Write, hour: &str) -> io::Result<()> {
        if self.interfaces.is_empty() {
            return Ok(());
        }
        writeln!(
            out,
            "# Pico por aplicativo soma envio e recebimento em todas as interfaces. Médias independentes por interface no trecho observado (até 8 interfaces). Janela aproximada em logs antigos, sujeita ao atraso de entrega do ETW. Não use o pico do aplicativo como velocidade do link."
        )?;
        writeln!(
            out,
            "# pico_rede\thora_publicação\tpublicação_ms\texecutável\tapp_Mbps\tjanela\tinício_ms\tfim_ms\tinterface\tdownload_médio_Mbps\tn_download\tupload_médio_Mbps\tn_upload"
        )?;
        for (source, [down, up]) in &self.interfaces {
            writeln!(
                out,
                "# pico_rede\t{hour}\t{}\t{}\t{:.2}\t{}\t{}\t{}\t{source}\t{}\t{}\t{}\t{}",
                self.ms,
                self.app,
                self.mbps,
                if self.timed { "ETW" } else { "aproximada" },
                self.start,
                self.end,
                mean(down),
                down.count,
                mean(up),
                up.count
            )?;
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Highlights {
    games: Vec<(u32, u64)>,
    peaks: Vec<Peak>,
    whea: Option<f64>,
    last_network: Option<u64>,
    transfer: Option<Transfer>,
}

impl Highlights {
    pub(super) fn network(&mut self, q: Query, r: &Row, span: Option<(u64, u64)>) {
        let prev = self.last_network.replace(r.ms);
        let Some((start, end)) = span.or_else(|| prev.map(|ms| (ms, r.ms))) else {
            return;
        };
        let Some(mbps) = number(r.value) else { return };
        if !q.includes(r.ms)
            || end <= start.max(q.from)
            || end - start > 5000
            || r.source.is_empty()
            || mbps <= 0.
            || self.transfer.as_ref().is_some_and(|p| p.mbps >= mbps)
        {
            return;
        }
        self.transfer = Some(Transfer {
            ms: r.ms,
            start: start.max(q.from),
            end,
            timed: span.is_some(),
            app: r.source.into(),
            mbps,
            interfaces: Default::default(),
        });
    }

    pub(super) fn sensor(&mut self, r: &Row) {
        // A game with denied capture still needs a profile. Give measured
        // sessions priority over idle desktop windows.
        let value = number(r.value);
        if r.key == "present-fps" {
            if (value.is_some() || r.value.starts_with("indisponível"))
                && let Some(id) = pid(r.source)
            {
                if let Some(game) = self.games.iter_mut().find(|x| x.0 == id) {
                    game.1 += 1;
                } else if self.games.len() < 512 {
                    self.games.push((id, 1));
                }
            }
            return;
        }
        let Some(mut v) = value else { return };
        let (priority, limit) = match r.key {
            "whea-events" => {
                let Some(prev) = self.whea.replace(v) else {
                    return;
                };
                if v <= prev {
                    return;
                }
                v -= prev;
                (0, 2)
            }
            "cpu-thermal-cap" | "gpu-thermal-cap" | "gpu-power-cap" if v > 0. => (0, 1),
            "present-frametime" if v >= 33.33 => (1, 6),
            "cpu-usage" if v >= 90. => (2, 2),
            "cpu-temperature" | "gpu-temperature" => (3, 1),
            "storage-read-ms" | "storage-write-ms" if v >= 50. => (4, 1),
            "network-download" | "network-upload" if v >= 10. => (5, 1),
            "game-server-latency" if v >= 100. => (6, 1),
            "custom-loss" if v > 0. => (7, 1),
            "gpu-activity" if v >= 90. => (8, 1),
            _ => return,
        };
        // Prefer the maximum per incident. Repeated samples spanning the same
        // stall should not crowd out the next transition or a different game.
        let mut count = 0;
        for p in &mut self.peaks {
            if p.key != r.key || p.source != r.source {
                continue;
            }
            if p.ms.abs_diff(r.ms) < 10_000 {
                if v > p.value {
                    p.ms = r.ms;
                    p.value = v;
                }
                return;
            }
            count += 1;
        }
        let replace = if count >= limit {
            let i = self
                .peaks
                .iter()
                .enumerate()
                .filter(|(_, p)| p.key == r.key && p.source == r.source)
                .min_by(|a, b| a.1.value.total_cmp(&b.1.value))
                .map(|x| x.0)
                .unwrap();
            if v <= self.peaks[i].value {
                return;
            }
            Some(i)
        } else {
            None
        };
        let next = Peak {
            key: r.key.into(),
            source: r.source.into(),
            unit: r.unit.into(),
            priority,
            ms: r.ms,
            value: v,
        };
        if let Some(i) = replace {
            self.peaks[i] = next;
        } else if self.peaks.len() < 512 {
            self.peaks.push(next);
        }
    }

    pub(super) fn write(
        mut self,
        log: &mut Log,
        q: Query,
        leaders: &[u32],
        out: &mut impl Write,
        cancel: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let mut replay = Replay::default();
        self.games.sort_by_key(|x| std::cmp::Reverse(x.1));
        let focus = q.app.map(|i| log.info.apps[i].1);
        let own_pid = log.info.environment.iter().find_map(|s| {
            s.strip_prefix("# ambiente\tARGOS\tPID\t")?
                .parse::<u32>()
                .ok()
        });
        // Older logs lack an explicit PID. Do not guess between instances.
        let mut candidates = log
            .info
            .apps
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("argos.exe"));
        let legacy = candidates
            .next()
            .map(|x| x.1)
            .filter(|_| candidates.next().is_none());
        let argos = own_pid.or(legacy);
        for id in focus
            .into_iter()
            .chain(argos)
            .chain(self.games.iter().map(|x| x.0))
            .chain(leaders.iter().copied())
        {
            if !replay.ids.contains(&id) && replay.ids.len() < PROFILE_LIMIT {
                replay.ids.push(id);
            }
        }
        self.peaks.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then(b.value.total_cmp(&a.value))
                .then(a.ms.cmp(&b.ms))
        });
        // Give each sensor/source pair its strongest example before extras.
        let mut firsts = std::collections::BTreeSet::new();
        let mut ordered = Vec::new();
        self.peaks.retain(|p| {
            if firsts.insert((p.key.clone(), p.source.clone())) {
                ordered.push(p.clone());
                false
            } else {
                true
            }
        });
        ordered.append(&mut self.peaks);
        self.peaks = ordered;
        self.peaks.truncate(LIMIT);
        self.peaks.sort_by_key(|p| p.ms);
        replay.points = self.peaks.into_iter().map(Point::new).collect();
        if replay.points.is_empty() && replay.ids.is_empty() && self.transfer.is_none() {
            return Ok(());
        }
        log.scan(Query { from: 0, ..q }, cancel, |r| {
            if let Some(p) = &mut self.transfer {
                p.sensor(r);
            }
            replay.push(q, r);
            Ok(())
        })?;
        if let Some(p) = &self.transfer {
            p.write(out, &log.info.time(p.ms))?;
        }
        if !replay.apps.is_empty() {
            if let Some(app) = replay
                .apps
                .iter()
                .find(|a| Some(a.pid) == argos && a.name.eq_ignore_ascii_case("argos.exe"))
            {
                let [cpu, ram, ..] = &app.usage;
                let method = if own_pid.is_some() {
                    "PID do coletor"
                } else {
                    "inferido pelo nome único em log anterior"
                };
                writeln!(
                    out,
                    "# Consumo do ARGOS | processo principal, sem serviço auxiliar | {method}"
                )?;
                writeln!(
                    out,
                    "# argos\tPID\tCPU_média_%\tCPU_pico_%\tRAM_privada_média_MiB\tRAM_privada_pico_MiB\tleituras_CPU\tleituras_RAM"
                )?;
                writeln!(
                    out,
                    "# argos\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    app.pid,
                    mean(cpu),
                    peak(cpu),
                    mean(ram),
                    peak(ram),
                    cpu.count,
                    ram.count
                )?;
                let [first, last] = &app.memory;
                if first.count > 0 && last.count > 0 {
                    writeln!(
                        out,
                        "# RAM privada do ARGOS no primeiro e no último minuto do recorte, mesma instância. A variação entre médias não comprova vazamento."
                    )?;
                    writeln!(
                        out,
                        "# memória_argos\tPID\tinício_MiB\tfim_MiB\tvariação_MiB\tleituras_início\tleituras_fim"
                    )?;
                    writeln!(
                        out,
                        "# memória_argos\t{}\t{:.2}\t{:.2}\t{:+.2}\t{}\t{}",
                        app.pid,
                        first.mean,
                        last.mean,
                        last.mean - first.mean,
                        first.count,
                        last.count
                    )?;
                }
            }
            writeln!(
                out,
                "# Até 16 instâncias em destaque por PID monitorado em FPS, filtro e principais consumidores. Médias aritméticas somente das leituras válidas durante a instância no recorte. Valores de processo atribuídos pelo Windows. Temperaturas do sistema."
            )?;
            writeln!(
                out,
                "# perfil\texecutável\tPID\tinício_ms\tfim_ms\tCPU_média_%\tCPU_pico_%\tRAM_média_MiB\tRAM_pico_MiB\tGPU_média_%\tVRAM_atribuída_pico_MiB\tCPU_°C_pico\tGPU_°C_pico\tFPS_média\tFPS_mín\tpior_intervalo_ms\tmétodo_e_destino\tlatência_média_ms\tcobertura_ping_%"
            )?;
            for app in &replay.apps {
                app.write(out)?;
            }
        }
        if !replay.points.is_empty() {
            writeln!(
                out,
                "# Até {LIMIT} destaques. Máximos observados em ±{INTERVAL} ms, limitados ao recorte. GPU e disco usam o maior valor entre dispositivos. A coluna de FPS traz o mínimo do PID em foco. Use os horários para testar hipóteses. Sem inferência de causa."
            )?;
            writeln!(
                out,
                "# destaque\thora\tms\tmotivo\torigem\tvalor\tunidade\texecutável\tPID_em_foco\tFPS_mín\tintervalo_pico_ms\tCPU_sistema_%\tCPU_PID_%\tCPU_°C\tGPU_%\tGPU_°C\tRAM_GiB\tVRAM_física_MiB\tdisco_%\tmaior_CPU_por_app\tpico_%\tinstante_ms"
            )?;
            for point in replay.points {
                let p = &point.peak;
                let name = point
                    .focus()
                    .and_then(|id| replay.apps.iter().find(|a| a.contains(id, p.ms)))
                    .map_or("-", |a| a.name.as_str());
                point.write(out, &log.info.time(p.ms), name)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Profile {
    pid: u32,
    name: String,
    start: u64,
    end: u64,
    active: bool,
    current: [Option<f64>; 4],
    usage: [Stats; 4],
    memory: [Stats; 2],
    cpu_temp: Stats,
    gpu_temp: Stats,
    fps: Stats,
    frame: Stats,
    ping: Stats,
    route: Option<(&'static str, usize)>,
    mixed: bool,
}
impl Profile {
    fn contains(&self, id: u32, ms: u64) -> bool {
        self.pid == id && (self.start..=self.end).contains(&ms)
    }
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let [cpu, ram, gpu, vram] = &self.usage;
        let pct = fmt((self.ping.count + self.ping.missing > 0).then(|| self.ping.coverage()));
        let (route, latency) = if self.mixed {
            ("múltiplos, ver rede_alvo".to_owned(), "-".to_owned())
        } else {
            (
                self.route
                    .map_or_else(|| "-".to_owned(), |(method, id)| format!("{method} {id}")),
                mean(&self.ping),
            )
        };
        writeln!(
            out,
            "# perfil\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{route}\t{latency}\t{}",
            self.name,
            self.pid,
            self.start,
            self.end,
            mean(cpu),
            peak(cpu),
            mean(ram),
            peak(ram),
            mean(gpu),
            peak(vram),
            peak(&self.cpu_temp),
            peak(&self.gpu_temp),
            mean(&self.fps),
            fmt((self.fps.count > 0).then_some(self.fps.min)),
            peak(&self.frame),
            pct
        )
    }
}

#[derive(Default)]
struct Nearby {
    cpu: Stats,
    fps: Stats,
    frame: Stats,
}
struct Point {
    peak: Peak,
    route: Option<(&'static str, usize)>,
    // System CPU, PID CPU, temperature, physical GPU, temperature, RAM,
    // physical VRAM and disk activity.
    values: [Option<f64>; 8],
    nearby: std::collections::BTreeMap<u32, Nearby>,
    leader: Option<(u64, String, f64)>,
}
impl Point {
    fn new(peak: Peak) -> Self {
        Self {
            peak,
            route: None,
            values: [None; 8],
            nearby: Default::default(),
            leader: None,
        }
    }
    fn set(&mut self, i: usize, value: f64) {
        self.values[i] = Some(self.values[i].map_or(value, |v| v.max(value)));
    }
    fn focus(&self) -> Option<u32> {
        pid(&self.peak.source).or_else(|| {
            self.nearby
                .iter()
                .filter(|(_, a)| a.frame.count > 0)
                .max_by(|a, b| a.1.frame.max.total_cmp(&b.1.frame.max))
                .map(|(&id, _)| id)
        })
    }
    fn write(&self, out: &mut impl Write, hour: &str, name: &str) -> io::Result<()> {
        let p = &self.peak;
        let label;
        let key = if let Some((method, id)) = self.route {
            label = format!("{} ({method} {id})", p.key);
            &label
        } else if p.key == "whea-events" {
            "variação_whea"
        } else {
            &p.key
        };
        let id = self.focus();
        let nearby = id.and_then(|id| self.nearby.get(&id));
        let mut values = self.values;
        values[1] = nearby.filter(|a| a.cpu.count > 0).map(|a| a.cpu.max);
        write!(
            out,
            "# destaque\t{hour}\t{}\t{key}\t{}\t{:.3}\t{}\t{name}\t{}\t{}\t{}",
            p.ms,
            p.source,
            p.value,
            p.unit,
            id.map_or_else(|| "-".into(), |id| id.to_string()),
            fmt(nearby.filter(|a| a.fps.count > 0).map(|a| a.fps.min)),
            fmt(nearby.filter(|a| a.frame.count > 0).map(|a| a.frame.max))
        )?;
        for v in values {
            write!(out, "\t{}", fmt(v))?;
        }
        if let Some((ms, app, value)) = &self.leader {
            writeln!(out, "\t{app}\t{value:.2}\t{ms}")
        } else {
            writeln!(out, "\t-\t-\t-")
        }
    }
}

#[derive(Default)]
struct Replay {
    ids: Vec<u32>,
    apps: Vec<Profile>,
    points: Vec<Point>,
    seen: [bool; 4],
    route: Option<(u32, &'static str, usize)>,
}
impl Replay {
    fn push(&mut self, q: Query, r: &Row) {
        let ms = r.ms;
        let inside = q.includes(ms);
        match r.kind {
            "alvo" => {
                let method = match r.value {
                    "ICMP" => "ICMP",
                    "TCP" => "TCP",
                    _ => "espera",
                };
                self.route =
                    pid(r.key).map(|id| (id, method, r.source.parse().unwrap_or_default()));
            }
            "apps" => self.seen.fill(false),
            "presente" | "abriu" | "fechou" => {
                let Ok(id) = r.key.parse() else { return };
                if !self.ids.contains(&id) {
                    return;
                }
                if let Some(i) = self.apps.iter().position(|a| a.pid == id && a.active) {
                    if ms < q.from {
                        self.apps.remove(i);
                    } else {
                        self.apps[i].end = ms;
                        self.apps[i].active = false;
                    }
                }
                if r.kind != "fechou" && self.apps.len() < PROFILE_LIMIT {
                    self.apps.push(Profile {
                        pid: id,
                        name: r.source.into(),
                        start: ms.max(q.from),
                        end: q.to,
                        active: true,
                        ..Default::default()
                    });
                }
            }
            "app" => {
                let Ok(id) = r.key.parse::<u32>() else { return };
                if let Some(app) = self.apps.iter_mut().find(|a| a.pid == id && a.active) {
                    for (i, current) in app.current.iter_mut().enumerate() {
                        let raw = r.app_value(i);
                        if raw != "." {
                            *current = number(raw);
                        }
                    }
                }
            }
            "top" if inside => {
                let Some(i) = resource(r.key).filter(|i| *i < 4) else {
                    return;
                };
                if std::mem::replace(&mut self.seen[i], true) {
                    return;
                }
                let top = number(r.value);
                for app in self.apps.iter_mut().filter(|a| a.active) {
                    let reading = top.and(app.current[i]);
                    app.usage[i].push(ms, reading);
                    if i == 1
                        && q.to.saturating_sub(q.from) >= 120_000
                        && app.name.eq_ignore_ascii_case("argos.exe")
                    {
                        if ms - q.from < 60_000 {
                            app.memory[0].push(ms, reading);
                        } else if q.to - ms < 60_000 {
                            app.memory[1].push(ms, reading);
                        }
                    }
                }
                if i == 0
                    && let Some(v) = top
                {
                    for point in self
                        .points
                        .iter_mut()
                        .filter(|p| ms.abs_diff(p.peak.ms) <= INTERVAL)
                    {
                        if !r.source.is_empty()
                            && point.leader.as_ref().is_none_or(|last| last.2 < v)
                        {
                            point.leader = Some((ms, r.source.into(), v));
                        }
                        for app in self
                            .apps
                            .iter()
                            .filter(|a| a.active && a.start <= point.peak.ms)
                        {
                            point
                                .nearby
                                .entry(app.pid)
                                .or_default()
                                .cpu
                                .push(ms, app.current[0]);
                        }
                    }
                }
            }
            "sensor" if inside => self.sensor(r),
            _ => (),
        }
    }
    fn sensor(&mut self, r: &Row) {
        let ms = r.ms;
        let v = number(r.value);
        if matches!(
            r.key,
            "present-fps" | "present-frametime" | "game-server-latency"
        ) {
            if let Some(id) = pid(r.source)
                && let Some(app) = self.apps.iter_mut().rev().find(|a| a.contains(id, ms))
            {
                match r.key {
                    "present-fps" => app.fps.push(ms, v),
                    "present-frametime" => app.frame.push(ms, v),
                    _ => {
                        app.ping.push(ms, v);
                        if let Some((_, method, code)) =
                            self.route.filter(|&(process, _, _)| process == id)
                            && method != "espera"
                        {
                            let route = (method, code);
                            app.mixed |= app.route.is_some_and(|last| last != route);
                            app.route = Some(route);
                            if v.is_some() {
                                for point in self.points.iter_mut().filter(|p| {
                                    p.peak.ms == ms
                                        && p.peak.key == r.key
                                        && p.peak.source == r.source
                                }) {
                                    point.route = Some(route);
                                }
                            }
                        }
                    }
                }
            }
            if r.key.starts_with("present-")
                && let Some(id) = pid(r.source)
                && v.is_some()
            {
                for point in self
                    .points
                    .iter_mut()
                    .filter(|p| p.peak.ms.abs_diff(ms) <= INTERVAL)
                {
                    let nearby = point.nearby.entry(id).or_default();
                    if r.key == "present-fps" {
                        nearby.fps.push(ms, v);
                    } else {
                        nearby.frame.push(ms, v);
                    }
                }
            }
            return;
        }
        let Some(x) = v else { return };
        let i = match r.key {
            "cpu-usage" => 0,
            "cpu-temperature" => 2,
            "gpu-activity" => 3,
            "gpu-temperature" => 4,
            "ram-used" => 5,
            "vram-used" => 6,
            "storage-activity" => 7,
            _ => return,
        };
        if i == 2 || i == 4 {
            for app in self
                .apps
                .iter_mut()
                .filter(|a| a.start <= ms && a.end >= ms)
            {
                if i == 2 {
                    app.cpu_temp.push(ms, v);
                } else {
                    app.gpu_temp.push(ms, v);
                }
            }
        }
        for point in self
            .points
            .iter_mut()
            .filter(|p| p.peak.ms.abs_diff(ms) <= INTERVAL)
        {
            point.set(i, x);
        }
    }
}
