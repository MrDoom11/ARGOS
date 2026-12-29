//! Bounded, per-series accumulators shared by the writer and the analyzer.
use super::super::{FailurePhase, Stamp};
use super::Entry;
use std::io::{self, Write};

pub(crate) const MAX_GAP: u64 = 5_000;

// Per-PID health stays independent. These transitions describe only the
// shared capture stream, even if the foreground process changes mid-retry.
#[derive(Default)]
pub(super) struct Recovery {
    events: Vec<Outage>,
    open: bool,
    last_ms: u64,
    truncated: bool,
}
struct Outage {
    first: u64,
    source: String,
    last: u64,
    last_source: String,
    waiting: Option<(u64, String)>,
    valid: Option<(u64, String)>,
}
impl Recovery {
    pub(super) fn interrupt(&mut self) {
        self.open = false;
    }
    pub(super) fn observe(
        &mut self,
        ms: u64,
        source: &str,
        value: Option<f64>,
        status: &str,
        fps: bool,
    ) {
        if ms < self.last_ms {
            return;
        }
        self.last_ms = ms;
        let failed = if fps {
            status.strip_prefix("indisponível · ").is_some_and(|s| {
                let stage = s.split(" · ").next().unwrap_or_default();
                ["Trace", "ETW", "DXGI", "D3D9"]
                    .iter()
                    .any(|p| stage.contains(p))
            })
        } else {
            status.starts_with("indisponível · descoberta de ping · ETW · ")
        };
        if failed {
            if self.open
                && let Some(e) = self.events.last_mut()
                && e.waiting.is_none()
            {
                e.last = ms;
                if source != e.last_source {
                    source.clone_into(&mut e.last_source);
                }
                return;
            }
            if self.events.len() >= 16 {
                self.truncated = true;
                self.open = false;
                return;
            }
            self.events.push(Outage {
                first: ms,
                source: source.into(),
                last: ms,
                last_source: source.into(),
                waiting: None,
                valid: None,
            });
            self.open = true;
        } else if self.open
            && let Some(e) = self.events.last_mut()
        {
            if value.is_some() {
                e.valid = Some((ms, source.into()));
                self.open = false;
            } else if e.waiting.is_none()
                && (status.starts_with("pendente · ")
                    || (!fps && (status == "pendente" || status.starts_with("sem resposta ICMP"))))
            {
                e.waiting = Some((ms, source.into()));
            }
        }
    }
    pub(super) fn write(&self, out: &mut impl Write, sensor: &str) -> io::Result<()> {
        if self.events.is_empty() {
            return Ok(());
        }
        writeln!(
            out,
            "# ETW na sessão de {sensor}. A espera ou sonda sem resposta após o erro é só um indício de retomada. A primeira leitura válida pode ser de outro PID. Não atribua o retorno ao processo anterior. Traço indica etapa não observada."
        )?;
        writeln!(
            out,
            "# recuperação_ETW\tsensor\tprimeiro_erro_ms\torigem_inicial\túltimo_estado_de_erro_ms\torigem_último_erro\tespera_ou_sonda_ms\torigem_espera\tprimeira_válida_ms\torigem_válida"
        )?;
        let pair = |event: &Option<(u64, String)>| {
            event
                .as_ref()
                .map_or_else(|| "-\t-".into(), |(ms, source)| format!("{ms}\t{source}"))
        };
        for e in &self.events {
            writeln!(
                out,
                "# recuperação_ETW\t{sensor}\t{}\t{}\t{}\t{}\t{}\t{}",
                e.first,
                e.source,
                e.last,
                e.last_source,
                pair(&e.waiting),
                pair(&e.valid)
            )?;
        }
        if self.truncated {
            writeln!(
                out,
                "# Recuperações de {sensor} limitadas aos primeiros 16 episódios."
            )?;
        }
        Ok(())
    }
}

// Only the preceding timeout grants extra time, and only for a delay that
// ProbeSchedule can actually emit. Route changes interrupt Health separately.
pub(super) fn icmp_pause_ms(status: &str) -> Option<u64> {
    let seconds = match status.strip_prefix("sem resposta ICMP · pausa de ")? {
        "2 s" => 2,
        "4 s" => 4,
        "8 s" => 8,
        "16 s" => 16,
        "30 s" => 30,
        _ => return None,
    };
    Some(seconds * 1_000)
}

#[test]
fn icmp_pauses_are_bounded_and_never_carry_over_to_the_next_timeout() {
    for seconds in [2, 4, 8, 16, 30] {
        let reason = format!("sem resposta ICMP · pausa de {seconds} s");
        assert_eq!(icmp_pause_ms(&reason), Some(seconds * 1_000));
    }
    for reason in [
        "sem resposta ICMP · pausa de 300 s",
        "outra pausa de 30 s",
        "sem resposta ICMP · pausa de 8 s extra",
    ] {
        assert_eq!(icmp_pause_ms(reason), None);
    }
    let mut health = Health::default();
    let key = "game-server-latency";
    health.push(key, 0, None, "sem resposta ICMP · pausa de 30 s");
    health.push(key, 31_000, None, "sem resposta ICMP");
    health.push(key, 37_000, None, "sem resposta ICMP");
    assert_eq!(health.episodes, 2);
    health.interrupt();
    health.push(key, 37_250, None, "sem resposta ICMP · pausa de 30 s");
    health.push(key, 37_350, None, "indisponível");
    assert_eq!(health.episodes, 4);
}

// Bounded context from public process events only. No service inspection,
// game-specific probes or conclusions about the source of a denial.
#[derive(Default, Clone)]
pub(crate) struct Protection {
    windows: Vec<ServiceWindow>,
    hits: Vec<Overlap>,
}
#[derive(Clone)]
struct ServiceWindow {
    pid: u32,
    name: &'static str,
    start: u64,
    end: Option<u64>,
}
#[derive(Clone)]
struct Overlap {
    window: usize,
    sensor: &'static str,
    source: String,
    first: u64,
    last: u64,
}
impl Protection {
    pub(crate) fn event(&mut self, pid: u32, name: &str, ms: u64, closed: bool) {
        const SERVICES: [&str; 4] = [
            "EAAntiCheat.GameService.exe",
            "EasyAntiCheat.exe",
            "EasyAntiCheat_EOS.exe",
            "BEService.exe",
        ];
        let Some(name) = SERVICES.into_iter().find(|n| n.eq_ignore_ascii_case(name)) else {
            return;
        };
        if let Some(w) = self
            .windows
            .iter_mut()
            .rev()
            .find(|w| w.pid == pid && w.end.is_none())
        {
            w.end = Some(ms);
        }
        if !closed && self.windows.len() < 32 {
            self.windows.push(ServiceWindow {
                pid,
                name,
                start: ms,
                end: None,
            });
        }
    }

    pub(super) fn observe(&mut self, ms: u64, key: &str, source: &str, status: &str) {
        if self.windows.is_empty() {
            return;
        }
        let (reason, phase) = FailurePhase::parse(status);
        if matches!(phase, Some(FailurePhase::Backoff | FailurePhase::Suspended)) {
            return;
        }
        let sensor = if key == "present-fps" && reason.starts_with("indisponível · ") {
            "FPS"
        } else if key == "game-server-latency"
            && reason.starts_with("indisponível · descoberta de ping · ETW · ")
        {
            "descoberta de ping"
        } else if matches!(key, "apps-network" | "apps-disk") && reason.contains(" · ETW · ") {
            "ETW por aplicativo"
        } else if key.starts_with("gpm-") && reason.starts_with("erro GPM · ") {
            "NVIDIA GPM"
        } else {
            return;
        };
        for (window, w) in self.windows.iter().enumerate() {
            if ms < w.start || w.end.is_some_and(|end| ms >= end) {
                continue;
            }
            if let Some(hit) = self
                .hits
                .iter_mut()
                .find(|h| h.window == window && h.sensor == sensor && h.source == source)
            {
                hit.first = hit.first.min(ms);
                hit.last = hit.last.max(ms);
            } else if self.hits.len() < 64 {
                self.hits.push(Overlap {
                    window,
                    sensor,
                    source: source.into(),
                    first: ms,
                    last: ms,
                });
            }
        }
    }

    pub(super) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        if self.hits.is_empty() {
            return Ok(());
        }
        writeln!(
            out,
            "# Coincidência temporal com processo de antitrapaça identificado pelo nome. A presença simultânea não prova bloqueio nem identifica a causa. Extremos de observações, sem presumir falha contínua. Exclui esperas e suspensões identificadas."
        )?;
        writeln!(
            out,
            "# coincidência\tprocesso\tPID_serviço\tsensor\torigem\tprimeira_falha_ms\túltima_falha_ms"
        )?;
        for hit in &self.hits {
            let w = &self.windows[hit.window];
            writeln!(
                out,
                "# coincidência\t{}\t{}\t{}\t{}\t{}\t{}",
                w.name, w.pid, hit.sensor, hit.source, hit.first, hit.last
            )?;
        }
        Ok(())
    }
}

#[derive(Default, Clone)]
struct Episode {
    start: u64,
    last: u64,
    pause_ms: u64,
    recovery: Option<u64>,
    n: u64,
    reason: String,
}
impl Episode {
    fn duration(&self) -> u64 {
        self.recovery
            .unwrap_or(self.last)
            .saturating_sub(self.start)
    }
}
#[derive(Default)]
pub(super) struct Health {
    open: Option<Episode>,
    first: Option<Episode>,
    last_closed: Option<Episode>,
    worst: Option<Episode>,
    episodes: u64,
    bins: [u64; 5],
    phases: [u64; 3],
    frames: [u64; 7],
    waiting: Option<(u64, u64)>,
}
impl Health {
    pub(super) fn frame_errors(&self) -> u64 {
        self.frames[4]
    }
    pub(super) fn interrupt(&mut self) {
        self.waiting = None;
        self.close();
    }
    fn close(&mut self) {
        let Some(e) = self.open.take() else {
            return;
        };
        if self.first.is_none() {
            self.first = Some(e.clone());
        }
        if self
            .worst
            .as_ref()
            .is_none_or(|w| (e.duration(), e.n) > (w.duration(), w.n))
        {
            self.worst = Some(e.clone());
        }
        self.last_closed = Some(e);
    }
    pub(super) fn push(&mut self, key: &str, ms: u64, v: Option<f64>, status: &str) {
        if let Some(v) = v {
            match key {
                "present-fps" => self.bins[[30., 60., 90., 120.].partition_point(|t| v >= *t)] += 1,
                "present-frametime" => {
                    for (i, t) in [33.33, 50., 100., 200.].into_iter().enumerate() {
                        self.bins[i] += u64::from(v >= t);
                    }
                }
                _ => (),
            }
        }
        // Missing disk latency without I/O and idle foreground targets are expected.
        if !key.starts_with("gpm-")
            && !key.starts_with("apps-")
            && !matches!(
                key,
                "present-fps"
                    | "game-server-latency"
                    | "cpu-usage"
                    | "cpu-temperature"
                    | "gpu-activity"
                    | "gpu-temperature"
                    | "network-download"
                    | "network-upload"
                    | "storage-read"
                    | "storage-write"
            )
        {
            return;
        }
        if self
            .open
            .as_ref()
            .is_some_and(|e| ms < e.last || ms - e.last > MAX_GAP + e.pause_ms)
        {
            self.interrupt();
        }
        if v.is_some() {
            self.waiting = None;
            if let Some(e) = &mut self.open {
                e.recovery = Some(ms);
                self.interrupt();
            }
            return;
        }
        let (status, phase) = FailurePhase::parse(status);
        let pause_ms = if key == "game-server-latency" {
            icmp_pause_ms(status).unwrap_or_default()
        } else {
            0
        };
        let status = if pause_ms != 0 {
            "sem resposta ICMP"
        } else {
            status
        };
        if let Some(phase) = phase {
            self.phases[phase as usize] += 1;
        }
        if key == "present-fps" {
            use crate::frames::{IDLE, LOCKED, NO_ACTIVITY, NO_FRAMES, WAITING, WARMING};
            let reason = status.strip_prefix("pendente · ");
            let previous = self.waiting.take();
            let state = match reason {
                Some(WAITING) => {
                    // RC8 used this status indefinitely, even with no frame.
                    let start = previous
                        .filter(|&(_, last)| ms >= last && ms - last <= MAX_GAP)
                        .map_or(ms, |(start, _)| start);
                    self.waiting = Some((start, ms));
                    if ms - start >= 10_000 { 5 } else { 0 }
                }
                Some(WARMING) => 0,
                Some(NO_FRAMES) => 1,
                Some(IDLE) => 2,
                Some(NO_ACTIVITY) => 5,
                Some(LOCKED) => 6,
                _ if status == "pendente" => 3,
                _ => 4,
            };
            self.frames[state] += 1;
            if state != 4 {
                self.close();
                return;
            }
        }
        // A fresh GPM baseline may precede a valid sample. It neither
        // repeats the old error nor confirms a recovery or a different cause.
        if status == "pendente" {
            return;
        }
        if self
            .open
            .as_ref()
            .is_some_and(|e| !e.reason.chars().eq(status.chars().take(200)))
        {
            self.interrupt();
        }
        let e = self.open.get_or_insert_with(|| {
            self.episodes += 1;
            Episode {
                start: ms,
                reason: status.chars().take(200).collect(),
                ..Default::default()
            }
        });
        e.last = ms;
        e.pause_ms = pause_ms;
        e.n += 1;
    }
}

pub(super) fn write(entries: &[Entry], base: u64, out: &mut impl Write) -> io::Result<()> {
    let time = |ms| {
        Stamp {
            ms,
            local: base + ms,
        }
        .to_string()
    };
    let mut incidents = Vec::new();
    for e in entries {
        let h = &e.health;
        if let Some(first) = &h.first
            && h.worst.as_ref().is_none_or(|w| w.start != first.start)
        {
            incidents.push((e, first, "primeira"));
        }
        if let Some(worst) = &h.worst {
            incidents.push((e, worst, "maior encerrada"));
        }
        if let Some(last) = &h.last_closed
            && h.first.as_ref().is_none_or(|f| f.start != last.start)
            && h.worst.as_ref().is_none_or(|w| w.start != last.start)
        {
            incidents.push((e, last, "última encerrada"));
        }
        if let Some(open) = &h.open {
            incidents.push((e, open, "última sem retorno"));
        }
    }
    if !incidents.is_empty() {
        writeln!(
            out,
            "# Integridade da telemetria | até 32 ocorrências por duração. Primeiro trecho, maior encerrado, último encerrado e último aberto por série. Duração até a próxima leitura válida ou última ausência observada. Mudança de motivo ou destino, lacuna acima de 5 s além da pausa ICMP anunciada ou perda de fila separa trechos. '-' em retorno indica que a recuperação não foi observada nesse trecho."
        )?;
        writeln!(
            out,
            "# falha\tchave\torigem\tepisódios\ttrecho\tinício\tinício_ms\túltima_ausência_ms\tduração_ms\tretorno\tretorno_ms\tausentes_trecho\tausentes_série\tmotivo"
        )?;
        incidents.sort_by_key(|(_, e, _)| std::cmp::Reverse(e.duration()));
        for (entry, e, kind) in incidents.into_iter().take(32) {
            let recovery = e.recovery.map_or_else(|| "-".into(), time);
            let tick = e.recovery.map_or_else(|| "-".into(), |x| x.to_string());
            writeln!(
                out,
                "# falha\t{}\t{}\t{}\t{kind}\t{}\t{}\t{}\t{}\t{recovery}\t{tick}\t{}\t{}\t{}",
                entry.key,
                entry.source,
                entry.health.episodes,
                time(e.start),
                e.start,
                e.last,
                e.duration(),
                e.n,
                entry.stats.missing,
                e.reason
            )?;
        }
    }
    if entries.iter().any(|e| e.key == "present-fps") {
        writeln!(
            out,
            "# FPS por observação. Após 10 s sem o primeiro quadro, conta como sem atividade detectada, inclusive na RC8 com espera contínua. Ociosidade sugere pausa após atividade. Só o Windows confirma bloqueio na RC9. Erros incluem repetições. Consulte as tentativas para contar operações."
        )?;
        writeln!(
            out,
            "# estado_fps\torigem\tválidas\tinicialização\tsem_novos_quadros\tpossível_ociosidade\tpendente_sem_detalhe\tcom_erro\tsem_atividade_detectada\tsessão_bloqueada"
        )?;
        for e in entries.iter().filter(|e| e.key == "present-fps") {
            let [initial, quiet, idle, unknown, error, inactive, locked] = e.health.frames;
            writeln!(
                out,
                "# estado_fps\t{}\t{}\t{initial}\t{quiet}\t{idle}\t{unknown}\t{error}\t{inactive}\t{locked}",
                e.source, e.stats.count
            )?;
        }
    }
    if entries.iter().any(|e| e.health.phases != [0; 3]) {
        writeln!(
            out,
            "# Apenas ausências com fase registrada. Cada tentativa é uma coleta com falha por série. Uma mesma chamada pode atender a vários sensores. Espera e suspensão repetem o estado sem consultar a API."
        )?;
        writeln!(
            out,
            "# tentativas\tchave\torigem\tcoletas_com_falha\tem_espera\tsuspensas"
        )?;
        for e in entries.iter().filter(|e| e.health.phases != [0; 3]) {
            let [attempts, waiting, suspended] = e.health.phases;
            writeln!(
                out,
                "# tentativas\t{}\t{}\t{attempts}\t{waiting}\t{suspended}",
                e.key, e.source
            )?;
        }
    }
    if entries
        .iter()
        .any(|e| matches!(e.key.as_str(), "present-fps" | "present-frametime") && e.stats.count > 0)
    {
        writeln!(
            out,
            "# Distribuição por janelas válidas. Picos de frametime usam limiares cumulativos. Um travamento pode atingir várias janelas. Sem contagem de quadros individuais."
        )?;
        writeln!(
            out,
            "# fps_faixas\torigem\tválidas\t<30\t30..<60\t60..<90\t90..<120\t>=120\t%_>=60"
        )?;
        writeln!(
            out,
            "# picos_quadro\torigem\tválidas\t>=33.33_ms\t>=50_ms\t>=100_ms\t>=200_ms"
        )?;
        for e in entries.iter().filter(|e| e.stats.count > 0) {
            let [a, b, c, d, f] = e.health.bins;
            let n = e.stats.count;
            match e.key.as_str() {
                "present-fps" => writeln!(
                    out,
                    "# fps_faixas\t{}\t{n}\t{a}\t{b}\t{c}\t{d}\t{f}\t{:.2}",
                    e.source,
                    100. * (c + d + f) as f64 / n as f64
                )?,
                "present-frametime" => {
                    writeln!(out, "# picos_quadro\t{}\t{n}\t{a}\t{b}\t{c}\t{d}", e.source)?
                }
                _ => (),
            }
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Volumes(Vec<Meter>);
struct Meter {
    key: String,
    source: String,
    unit: &'static str,
    last: Option<u64>,
    covered: u64,
    total: f64,
}
impl Volumes {
    pub(super) fn interrupt(&mut self) {
        for m in &mut self.0 {
            m.last = None;
        }
    }
    pub(super) fn push(
        &mut self,
        bounds: std::ops::RangeInclusive<u64>,
        ms: u64,
        key: &str,
        source: &str,
        unit: &str,
        v: Option<f64>,
    ) {
        let (display, scale) = match (key, unit) {
            ("network-download" | "network-upload", "Mbps") => ("MB", 8000.),
            ("storage-read" | "storage-write", "MiB/s") => ("MiB", 1000.),
            ("battery-discharge" | "battery-charge" | "charger-power", "W") => ("Wh", 3_600_000.),
            _ => return,
        };
        let m = if let Some(i) = self
            .0
            .iter()
            .position(|m| m.key == key && m.source == source)
        {
            &mut self.0[i]
        } else {
            if self.0.len() >= 512 {
                return;
            }
            self.0.push(Meter {
                key: key.into(),
                source: source.into(),
                unit: display,
                last: None,
                covered: 0,
                total: 0.,
            });
            self.0.last_mut().unwrap()
        };
        let Some(rate) = v.filter(|v| v.is_finite() && *v >= 0.) else {
            m.last = None;
            return;
        };
        if let Some(start) = m.last.replace(ms)
            && ms > start
            && ms - start <= MAX_GAP
        {
            // Test the actual gap first. Clipping cannot turn a stale reading
            // into a valid interval, even on a very narrow zoom.
            let dt = ms
                .min(*bounds.end())
                .saturating_sub(start.max(*bounds.start()));
            m.covered += dt;
            m.total += rate * dt as f64 / scale;
        }
    }
    pub(super) fn write(&self, span: u64, out: &mut impl Write) -> io::Result<()> {
        if !self.0.iter().any(|m| m.covered > 0) {
            return Ok(());
        }
        writeln!(
            out,
            "# Volumes estimados por dispositivo. A taxa de cada leitura se aplica ao intervalo desde a leitura anterior, apenas na parte dentro do recorte. As bordas podem usar leituras vizinhas. Exclui ausências e saltos acima de 5 s. Valores da interface incluem tráfego sem atribuição por processo."
        )?;
        writeln!(
            out,
            "# volume\tchave\torigem\tvalor\tunidade\tcobertura_ms\tcobertura_%"
        )?;
        for m in self.0.iter().filter(|m| m.covered > 0) {
            let pct = 100. * m.covered.min(span) as f64 / span.max(1) as f64;
            writeln!(
                out,
                "# volume\t{}\t{}\t{:.3}\t{}\t{}\t{pct:.2}",
                m.key, m.source, m.total, m.unit, m.covered
            )?;
        }
        Ok(())
    }
}
