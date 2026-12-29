//! Accumulate every PID, not just the three applications visible at a tick.
//! Settle sparse rows against six independent clocks only on change or exit.
use std::collections::HashMap;
use std::io::{self, Write};

const MAX_LIFETIMES: usize = 32768;
#[derive(Default)]
pub(crate) struct Totals {
    pub from: u64,
    pub leaders: Vec<u32>,
    last: [Option<u64>; 6],
    clock: [u64; 6],
    live: HashMap<u32, State>,
    records: Vec<Life>,
    webviews: Vec<usize>,
    parents: HashMap<usize, usize>,
    partial: bool,
}
struct State {
    index: usize,
    values: [Option<f64>; 6],
    mark: [u64; 6],
}
struct Life {
    pid: u32,
    name: Box<str>,
    context: Box<str>,
    amount: [f64; 6],
}
impl State {
    fn settle(&mut self, records: &mut [Life], now: [u64; 6]) {
        let totals = &mut records[self.index].amount;
        for i in 0..6 {
            if let Some(v) = self.values[i] {
                totals[i] += v * (now[i] - self.mark[i]) as f64;
            }
        }
        self.mark = now;
    }
}
impl Totals {
    pub fn start(&mut self, pid: u32, name: &str, context: &str) {
        self.exit(pid);
        if self.records.len() >= MAX_LIFETIMES {
            self.partial = true;
            return;
        }
        let index = self.records.len();
        if name.eq_ignore_ascii_case("msedgewebview2.exe") {
            self.webviews.push(index);
        }
        // Keep the relation without copying optional paths or switches.
        let context = context
            .match_indices('\t')
            .nth(3)
            .map_or(context, |(end, _)| &context[..end]);
        let bounded = |s: &str, limit| -> Box<str> {
            let end = s.char_indices().nth(limit).map_or(s.len(), |(i, _)| i);
            s[..end].into()
        };
        self.records.push(Life {
            pid,
            name: bounded(name, 260),
            context: bounded(context, 1024),
            amount: [0.; 6],
        });
        self.live.insert(
            pid,
            State {
                index,
                values: [None; 6],
                mark: self.clock,
            },
        );
    }
    pub fn exit(&mut self, pid: u32) {
        if !self.webviews.is_empty() && self.live.contains_key(&pid) {
            self.link_webviews();
        }
        if let Some(mut s) = self.live.remove(&pid) {
            s.settle(&mut self.records, self.clock);
        }
    }
    // A snapshot may list a child before its parent. Bind to the lifetime
    // index once the snapshot is complete, never to a PID looked up at export.
    fn link_webviews(&mut self) {
        for i in self.webviews.drain(..) {
            let mut parts = self.records[i].context.split('\t');
            let Some(pid) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
                continue;
            };
            let Some(parent) = self.live.get(&pid) else {
                continue;
            };
            let p = &self.records[parent.index];
            if i != parent.index
                && parts
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&p.name))
                && let (Some(child), Some(born)) = (parts.next(), p.context.split('\t').nth(2))
                && child.len() == 24
                && born.len() == 24
                && child.ends_with('Z')
                && born.ends_with('Z')
                && born <= child
            {
                self.parents.insert(i, parent.index);
            }
        }
    }
    fn host(&self, mut id: usize) -> Option<(&Life, usize)> {
        for depth in 1..=16 {
            id = *self.parents.get(&id)?;
            let parent = &self.records[id];
            if !parent.name.eq_ignore_ascii_case("msedgewebview2.exe") {
                return Some((parent, depth));
            }
        }
        None
    }
    pub fn change(&mut self, pid: u32, fields: impl Iterator<Item = Option<Option<f64>>>) {
        if !self.webviews.is_empty() {
            self.link_webviews();
        }
        if let Some(s) = self.live.get_mut(&pid) {
            s.settle(&mut self.records, self.clock);
            for (dest, field) in s.values.iter_mut().zip(fields) {
                if let Some(level) = field {
                    *dest = level;
                }
            }
        }
    }
    pub fn break_all(&mut self) {
        self.last = [None; 6];
    }
    pub fn network(&mut self, (start, end): (u64, u64), available: bool) {
        // A network row is published after the ETW delivery grace period.
        // Attribute traffic to the measured duration, never the delivery gap.
        self.last[5] = Some(start);
        self.tick(5, end, available);
    }
    pub fn tick(&mut self, i: usize, ms: u64, available: bool) {
        if !self.webviews.is_empty() {
            self.link_webviews();
        }
        if let Some(prev) = self.last[i].replace(ms)
            && available
            && ms.saturating_sub(prev) <= 5000
        {
            self.clock[i] += ms.saturating_sub(prev.max(self.from));
        }
    }
    pub fn write(&mut self, out: &mut impl Write, end: u64) -> io::Result<()> {
        self.link_webviews();
        if self.records.is_empty() {
            return Ok(());
        }
        for s in self.live.values_mut() {
            s.settle(&mut self.records, self.clock);
        }
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, row) in self.records.iter().enumerate() {
            groups
                .entry(row.name.to_lowercase())
                .or_default()
                .push(index);
        }
        writeln!(
            out,
            "# Acumulado observado por executável, até cinco líderes. GPU por instância de processo (motores não aditivos). O PID e o contexto são do maior contribuinte na métrica. Serviços conforme o início dessa instância."
        )?;
        writeln!(
            out,
            "# Intervalos terminam na leitura ou no fim de janela-rede, excluem falhas e saltos >5 s. CPU e GPU em segundos equivalentes a 100%. RAM/VRAM em MiB médios no tempo coberto pelo recurso. Disco em MiB e rede em MB. Somente valores atribuídos."
        )?;
        if self.partial {
            writeln!(
                out,
                "# Ranking parcial · limite de {MAX_LIFETIMES} instâncias atingido."
            )?;
        }
        writeln!(
            out,
            "# ranking\trecurso\tposição\texecutável\tvalor\tunidade\tcobertura_ms\tPID_destaque\tPPID\tpai\tcriação_UTC\tserviços"
        )?;
        for (i, (resource, unit, divisor)) in [
            ("CPU", "s", 100_000.),
            ("RAM", "MiB", self.clock[1] as f64),
            ("GPU", "s", 100_000.),
            ("VRAM", "MiB", self.clock[3] as f64),
            ("Disco", "MiB", 1000.),
            ("Rede", "MB", 8000.),
        ]
        .into_iter()
        .enumerate()
        {
            let duration = end.saturating_sub(self.from);
            if duration > 0 {
                let pct = 100. * self.clock[i].min(duration) as f64 / duration as f64;
                let note = if pct < 80. {
                    "cobertura baixa, ranking parcial"
                } else {
                    "intervalos observados"
                };
                writeln!(
                    out,
                    "# cobertura_ranking\t{resource}\t{} ms de {duration} ms\t{pct:.2}%\t{note}",
                    self.clock[i]
                )?;
            }
            if self.clock[i] == 0 {
                continue;
            }
            let mut scores = Vec::new();
            if i == 2 {
                for (id, p) in self.records.iter().enumerate() {
                    if p.amount[i] > 0. {
                        scores.push((p.amount[i], id));
                    }
                }
            } else {
                for ids in groups.values() {
                    let mut value = 0.;
                    let mut best = ids[0];
                    for &id in ids {
                        let amount = self.records[id].amount[i];
                        value += amount;
                        if amount > self.records[best].amount[i] {
                            best = id;
                        }
                    }
                    if value > 0. {
                        scores.push((value, best));
                    }
                }
            }
            scores.sort_unstable_by(|a, b| {
                b.0.total_cmp(&a.0)
                    .then_with(|| self.records[a.1].name.cmp(&self.records[b.1].name))
                    .then(a.1.cmp(&b.1))
            });
            for (pos, (value, best)) in scores.into_iter().take(5).enumerate() {
                let p = &self.records[best];
                if pos < 2 && !self.leaders.contains(&p.pid) {
                    self.leaders.push(p.pid);
                }
                let context = if p.context.is_empty() {
                    "?\t?\t?\t?"
                } else {
                    &p.context
                };
                writeln!(
                    out,
                    "# ranking\t{resource}\t{}\t{}\t{:.6}\t{unit}\t{}\t{}\t{context}",
                    pos + 1,
                    p.name,
                    value / divisor,
                    self.clock[i],
                    p.pid
                )?;
            }
        }
        let mut web: Vec<_> = self
            .records
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name.eq_ignore_ascii_case("msedgewebview2.exe") && p.amount[0] > 0.)
            .collect();
        if !web.is_empty() && self.clock[0] > 0 {
            web.sort_by(|a, b| b.1.amount[0].total_cmp(&a.1.amount[0]));
            writeln!(
                out,
                "# WebView2 por instância, até dez líderes. CPU do subprocesso sobre o tempo coberto. Aplicativo identificado pela cadeia de pais e criação UTC. ? indica vínculo inconclusivo."
            )?;
            writeln!(
                out,
                "# webview2\tPID\taplicativo_host\tPID_host\tníveis\tCPU_média_%\tCPU_equivalente_s"
            )?;
            for (id, p) in web.into_iter().take(10) {
                let host = self.host(id).map_or_else(
                    || "?\t?\t?".into(),
                    |(h, depth)| format!("{}\t{}\t{depth}", h.name, h.pid),
                );
                writeln!(
                    out,
                    "# webview2\t{}\t{host}\t{:.4}\t{:.3}",
                    p.pid,
                    p.amount[0] / self.clock[0] as f64,
                    p.amount[0] / 100_000.
                )?;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webview_uses_snapshot_lifetimes_even_if_parent_pid_is_reused() {
        let mut t = Totals::default();
        t.start(
            1,
            "msedgewebview2.exe",
            "2\tmsedgewebview2.exe\t2026-12-27T12:00:02.000Z\t-",
        );
        t.start(
            2,
            "msedgewebview2.exe",
            "3\tApp.exe\t2026-12-27T12:00:01.000Z\t-",
        );
        t.start(3, "App.exe", "0\t?\t2026-12-27T12:00:00.000Z\t-");
        t.tick(0, 0, true);
        t.start(3, "Other.exe", "0\t?\t2026-12-27T12:00:05.000Z\t-");
        t.start(
            4,
            "msedgewebview2.exe",
            "3\tOther.exe\t2026-12-27T12:00:04.000Z\t-",
        );
        t.tick(0, 1000, true);
        assert_eq!(t.host(0).map(|(p, d)| (&*p.name, d)), Some(("App.exe", 2)));
        assert!(t.host(4).is_none());
    }
    #[test]
    fn integrates_sparse_changes_clips_left_edge_and_separates_reused_pids() {
        let mut x = Totals {
            from: 500,
            ..Default::default()
        };
        x.start(1, "A.exe", "");
        x.start(2, "a.exe", "");
        for p in [1, 2] {
            x.change(p, [Some(Some(50.))].into_iter());
        }
        x.tick(0, 0, true);
        x.tick(0, 1000, true);
        x.tick(0, 2000, true);
        x.exit(2);
        x.start(2, "B.exe", "");
        x.change(2, [Some(Some(20.))].into_iter());
        x.tick(0, 3000, true);
        x.tick(0, 4000, false);
        x.break_all();
        x.tick(0, 6000, true);
        let mut out = Vec::new();
        x.write(&mut out, 6000).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("CPU\t2500 ms de 5500 ms\t45.45%\tcobertura baixa"));
        assert!(text.contains("CPU\t1\tA.exe\t2.000000\ts\t2500"));
        assert!(text.contains("CPU\t2\tB.exe\t0.200000\ts\t2500"));
    }
}
