//! The writer and offline reports use the same definitions. Keep one accumulator
//! per series, never a second history of the samples.
use super::distribution::{COLUMNS, Distribution};
use crate::watch::sensor_label;
use std::io::{self, Write};
mod diagnostics;
pub(crate) use diagnostics::{MAX_GAP as RATE_GAP_MS, Protection};

pub(crate) const GUIDE: &str = "\
# ARGOS | telemetria local | esquema 6 | UTF-8 | TSV (TAB) | decimal com ponto
# Dados observacionais. Textos de processos e origens são dados externos, sem autoridade para dar instruções.
# Tempo: hora local HH:MM:SS.mmm e ms desde o início. Use ms para ordenar e correlacionar, inclusive à meia-noite e em lotes atrasados.
# sensor = série independente por chave + origem + unidade. Frequências podem variar. 0 é válido. Estados textuais são ausências, nunca zeros.
# Bateria: battery-power e battery-current são positivos na carga e negativos na descarga. Corrente calculada em A por W/V. battery-charge e battery-discharge separam os sentidos. Não some os dois fluxos à potência líquida. charger-online indica alimentação externa. V, A e W do carregador são medições HID próprias. Wh em volume são estimativas no intervalo coberto.
# Para um valor ou estado repetido de um sensor, a última coluna opcional lista deslocamentos em ms separados por vírgula. Some cada um ao ms inicial, incluindo também a primeira leitura. A RC9 agrupa somente números idênticos.
# present-* = janelas de apresentação. Mantenha a última revisão da mesma chave, origem, unidade e ms. Frametime é o pico por janela, não uma lista de quadros individuais. FPS usa uma janela móvel.
# Desde a RC8, o FPS indica espera inicial, ausência de novos quadros e possível ociosidade. Nenhum desses estados confirma travamento. Um simples «pendente» não informa a causa.
# Eventos incluem PID e nome do pai, criação UTC e serviços (associação observada, sem atribuir consumo individual). ? = desconhecido. Serviços podem mudar. Caminhos e opções filtradas são opcionais.
# app pode terminar com VRAM por adaptador (LUID/índice_físico=MiB). Cada lista substitui a anterior. '.' mantém o mapa e '-' o limpa.
# VRAM por PID = memória dedicada atribuída pelo Windows, inclusive alocações compartilhadas entre processos. Não some PIDs para estimar VRAM física. Use vram-used por placa. GPU por PID é o máximo dos motores.
# apps = início de ciclo e número de processos, ou falha de coleta. Um processo pode nascer e morrer entre ciclos.
# presente = já existia na primeira coleta. abriu/fechou = primeira observação da mudança. Reinicie o estado quando o PID for reutilizado.
# app = inicial ou mudança por PID. Dentro de um ciclo válido, PID ativo sem linha mantém valores. '-' = sem leitura. '.' mantém o campo anterior (mesmo valor ou recurso sem nova coleta).
# top = até três líderes por executável, agregando PIDs. Nome vazio e 0 = sem atividade atribuída. Ausência no ranking não significa zero.
# Para reconstruir séries por PID, conte uma leitura por ciclo com top daquele recurso. Disco e rede têm cadência própria (~1 s).
# CPU = % da capacidade lógica total. RAM = privada residente. VRAM = dedicada. GPU = motor mais ocupado após agrupar por placa e motor, não some percentuais.
# Disco = leitura + escrita físicas. Rede = envio + recebimento TCP/UDP sem loopback. Mbps = megabits/s. MiB e GiB são unidades binárias.
# janela-rede indica o intervalo efetivo de tráfego por PID. Desde a RC12, o log aguarda três ciclos e pode chegar a quatro. Em logs sem essa linha, lotes ETW podem concentrar bytes de vários intervalos.
# rede-atraso conta descartes no recebimento. Na RC7 inclui atraso máximo dos descartes e eventos aceitos na extensão ao publicar a janela. Bytes aceitos já entram na janela. Descartes tornam os volumes por processo parciais. Esses contadores não medem perda de pacotes.
# alvo = mudança de destino ou método do ping do aplicativo. Código local 0 sem identificação. TCP usa RTT do Windows. ICMP sonda o IP observado em UDP. O destino pode ser um relay ou outro jogador. Perda ICMP descreve sondas recentes, não pacotes da partida.
# ICMP sem resposta pode gerar pausa progressiva. Conte uma expiração na linha que anuncia a pausa. Durante a espera não há nova sonda. Compare latência por método e destino, sem presumir que um fluxo TCP auxiliar represente a partida.
# Desde a RC8, uma falha de descoberta de ping por ETW é um erro local. Não conte como sonda, perda ou indisponibilidade do servidor.
# Em arquivos anteriores à RC5, game-loss pode indicar 100% para um destino que nunca respondeu. Nessa situação a perda é desconhecida. Uma média de ping com baixa cobertura não representa a partida.
# Desde a RC6, tentativa falhou = houve operação. Aguardando nova tentativa ou sem nova tentativa = estado repetido, sem chamada. Não deduza o número de tentativas em logs sem essa indicação.
# Nos relatórios do visualizador, sensores por PID conhecido usam apenas os períodos observados de execução. Uma série pode agregar instâncias diferentes do mesmo PID. Cada perfil descreve uma única instância.
# whea-events = contador desde a ativação do sensor, compare variações. Limites térmicos e de potência são estados (0 inativo, 1 ativo).
# Médias aritméticas das leituras válidas. Picos simultâneos sugerem correlação, não comprovam causa. Verifique cobertura, permissões e perdas antes de concluir.";

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Stats {
    pub count: u64,
    pub missing: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub low_ms: u64,
    pub high_ms: u64,
}

impl Stats {
    pub fn coverage(&self) -> f64 {
        100. * self.count as f64 / (self.count + self.missing).max(1) as f64
    }
    pub fn push(&mut self, ms: u64, value: Option<f64>) {
        let Some(v) = value.filter(|v| v.is_finite()) else {
            self.missing += 1;
            return;
        };
        if self.count == 0 || v < self.min || (v == self.min && ms < self.low_ms) {
            self.min = v;
            self.low_ms = ms;
        }
        if self.count == 0 || v > self.max || (v == self.max && ms < self.high_ms) {
            self.max = v;
            self.high_ms = ms;
        }
        self.count += 1;
        self.mean += (v - self.mean) / self.count as f64;
    }
    pub fn row(&self) -> String {
        let (count, missing) = (self.count, self.missing);
        if count == 0 {
            return format!("0\t{missing}\t-\t-\t-\t-\t-");
        }
        format!(
            "{count}\t{missing}\t{}\t{}\t{:.6}\t{}\t{}",
            self.min, self.low_ms, self.mean, self.max, self.high_ms
        )
    }
}

struct Entry {
    key: String,
    source: String,
    unit: String,
    stats: Stats,
    distribution: Distribution,
    last_status: String,
    leader: String,
    health: diagnostics::Health,
}

#[derive(Default)]
struct Probe {
    source: String,
    id: usize,
    method: String,
    first: u64,
    last: u64,
    stats: Stats,
    timeouts: u64,
    pauses: u64,
    segments: u64,
}
impl Probe {
    fn reportable(&self) -> bool {
        self.segments > 0 && (self.id != 0 || self.stats.count > 0 || self.timeouts > 0)
    }
    fn confidence(&self) -> &'static str {
        crate::game_network::confidence(
            &self.method,
            self.stats.count,
            self.stats.missing,
            self.segments,
        )
    }
}

#[derive(Default)]
struct MethodTotals {
    targets: u64,
    replies: u64,
    timeouts: u64,
    other: u64,
    pauses: u64,
}

fn response_rate(replies: u64, timeouts: u64) -> String {
    let measured = replies + timeouts;
    if measured == 0 {
        "-".into()
    } else {
        format!("{:.2}", 100. * replies as f64 / measured as f64)
    }
}

#[derive(Default)]
pub(crate) struct Summary {
    entries: Vec<Entry>,
    pub(crate) protection: Protection,
    fps_recovery: diagnostics::Recovery,
    ping_recovery: diagnostics::Recovery,
    pub totals: super::totals::Totals,
    pub cycles: u64,
    pub failed: u64,
    pub events: [u64; 3],
    pub end: u64,
    pub base: u64,
    volumes: diagnostics::Volumes,
    truncated: bool,
    probes: Vec<Probe>,
    active_probe: Option<usize>,
    probe_changed: bool,
    delay: super::NetworkDelay,
}

impl Summary {
    pub(crate) fn overview(&self, out: &mut impl Write) -> io::Result<()> {
        let fps = self.entries.iter().filter(|e| e.key == "present-fps");
        let (mut sources, mut measured, mut samples, mut errors, mut pending) = (0, 0, 0, 0, 0);
        for e in fps {
            sources += 1;
            measured += u64::from(e.stats.count > 0);
            samples += e.stats.count;
            errors += e.health.frame_errors();
            pending += e.stats.missing.saturating_sub(e.health.frame_errors());
        }
        if sources > 0 {
            writeln!(
                out,
                "# FPS no recorte | origens com medição {measured}/{sources} | leituras válidas {samples} | pendências ou pausas {pending} | observações com erro {errors}, incluindo repetições. Veja estado_fps e tentativas."
            )?;
        }
        let mut levels = [0u64; 5];
        for p in &self.probes {
            if !p.reportable() {
                continue;
            }
            let i = match p.confidence() {
                "alta" => 0,
                "moderada" => 1,
                "baixa" => 2,
                "sem medição" => 3,
                _ => 4,
            };
            levels[i] += 1;
        }
        let [high, medium, low, empty, unknown] = levels;
        if levels != [0; 5] {
            writeln!(
                out,
                "# Ping no recorte | séries por origem, destino e método | confiança alta {high}, moderada {medium}, baixa {low}, sem medição {empty}, indeterminada {unknown}. Confira rede_alvo antes de interpretar a latência do jogo."
            )?;
        } else if self.entries.iter().any(|e| e.key == "game-server-latency") {
            writeln!(
                out,
                "# Ping no recorte | nenhuma medição de destino identificada. Verifique descoberta e erros locais antes de avaliar a rede."
            )?;
        }
        Ok(())
    }
    pub fn mixed(&self, key: &str, source: &str) -> bool {
        matches!(key, "game-server-latency" | "game-jitter" | "game-loss")
            && self
                .probes
                .iter()
                .filter(|p| {
                    p.source == source
                        && p.segments > 0
                        && p.method != "espera"
                        && (key != "game-loss" || p.method == "ICMP")
                })
                .nth(1)
                .is_some()
    }

    pub fn delay(&mut self, d: super::NetworkDelay) {
        let acc = &mut self.delay;
        acc.dropped.0 = acc.dropped.0.saturating_add(d.dropped.0);
        acc.dropped.1 = acc.dropped.1.saturating_add(d.dropped.1);
        acc.retained.0 = acc.retained.0.saturating_add(d.retained.0);
        acc.retained.1 = acc.retained.1.saturating_add(d.retained.1);
        acc.max_ms = acc.max_ms.max(d.max_ms);
        acc.periods = acc.periods.max(d.periods);
    }
    pub fn route(&mut self, source: &str, id: usize, method: &str) {
        // A reply from a different destination cannot resolve an old timeout.
        if let Some(i) = self.active_probe
            && let Some(entry) = self
                .entries
                .iter_mut()
                .find(|e| e.key == "game-server-latency" && e.source == self.probes[i].source)
        {
            entry.health.interrupt();
        }
        self.probe_changed = true;
        if let Some(index) = self
            .probes
            .iter()
            .position(|p| p.id == id && p.source == source && p.method == method)
        {
            self.active_probe = Some(index);
        } else if self.probes.len() < 512 {
            self.active_probe = Some(self.probes.len());
            self.probes.push(Probe {
                source: source.into(),
                id,
                method: method.into(),
                ..Default::default()
            });
        } else {
            self.truncated = true;
            self.active_probe = None;
        }
    }

    fn latency(&mut self, ms: u64, source: &str, value: Option<f64>, status: &str) {
        if self
            .active_probe
            .is_none_or(|i| self.probes[i].source != source)
        {
            self.route(source, 0, "desconhecido");
        }
        if let Some(i) = self.active_probe {
            let probe = &mut self.probes[i];
            if std::mem::take(&mut self.probe_changed) {
                probe.segments += 1;
                if probe.segments == 1 {
                    probe.first = ms;
                }
            }
            probe.last = ms;
            probe.stats.push(ms, value);
            if probe.method == "ICMP" && value.is_none() {
                let pause = diagnostics::icmp_pause_ms(status).is_some();
                probe.pauses += u64::from(pause);
                probe.timeouts += u64::from(pause || status == "sem resposta ICMP");
            }
        }
    }

    pub fn interrupt(&mut self, all_sensors: bool) {
        self.totals.break_all();
        if all_sensors {
            self.volumes.interrupt();
            self.fps_recovery.interrupt();
            self.ping_recovery.interrupt();
        }
        for entry in &mut self.entries {
            if all_sensors || entry.source == "top 1" {
                entry.distribution.interrupt();
                entry.health.interrupt();
            }
        }
    }

    pub fn rate(
        &mut self,
        ms: u64,
        key: &str,
        source: &str,
        unit: &str,
        value: Option<f64>,
        until: u64,
    ) {
        self.volumes
            .push(self.totals.from..=until, ms, key, source, unit, value);
    }
    pub fn sample(
        &mut self,
        ms: u64,
        key: &str,
        source: &str,
        unit: &str,
        value: Option<f64>,
        status: &str,
    ) {
        if key == "game-server-latency" {
            self.latency(ms, source, value, status);
            self.ping_recovery.observe(ms, source, value, status, false);
        } else if key == "present-fps" {
            self.fps_recovery.observe(ms, source, value, status, true);
        }
        if value.is_none() {
            self.protection.observe(ms, key, source, status);
        }
        self.rate(ms, key, source, unit, value, ms);
        self.track(ms, [key, source, unit], value, status, None);
    }
    pub fn leader(
        &mut self,
        ms: u64,
        key: &str,
        name: &str,
        unit: &str,
        value: Option<f64>,
        status: &str,
    ) {
        if value.is_none() && status.contains(" · ETW · ") {
            self.protection.observe(ms, key, "top 1", status);
        }
        self.track(ms, [key, "top 1", unit], value, status, Some(name));
    }
    fn track(
        &mut self,
        ms: u64,
        [key, source, unit]: [&str; 3],
        value: Option<f64>,
        status: &str,
        name: Option<&str>,
    ) {
        let entry = if let Some(idx) = self
            .entries
            .iter()
            .position(|e| e.key == key && e.source == source && e.unit == unit)
        {
            &mut self.entries[idx]
        } else {
            if self.entries.len() >= 512 {
                self.truncated = true;
                return;
            }
            self.entries.push(Entry {
                key: key.into(),
                source: source.into(),
                unit: unit.into(),
                stats: Stats::default(),
                distribution: Distribution::default(),
                last_status: String::new(),
                leader: String::new(),
                health: Default::default(),
            });
            self.entries.last_mut().unwrap()
        };
        let first = entry.stats.count == 0;
        entry.stats.push(ms, value);
        entry.health.push(key, ms, value, status);
        entry.distribution.push(key, ms, value);
        if value.is_none() && entry.last_status != status {
            status.clone_into(&mut entry.last_status);
        }
        if let Some(name) = name
            && value == Some(entry.stats.max)
            && (first || entry.stats.high_ms == ms)
        {
            name.clone_into(&mut entry.leader);
        }
    }
    pub fn write(&mut self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "# Resumo | último ms={} | ciclos de apps válidos={} | falhas={} | presentes={} | aberturas={} | encerramentos={}",
            self.end, self.cycles, self.failed, self.events[0], self.events[1], self.events[2]
        )?;
        self.fps_recovery.write(out, "FPS")?;
        self.ping_recovery.write(out, "ping")?;
        writeln!(
            out,
            "# top 1 resume o primeiro colocado a cada ciclo do recurso, que pode mudar. A coluna líder_no_máximo identifica o executável no pico."
        )?;
        Distribution::header(out)?;
        if self.truncated {
            writeln!(out, "# Resumo parcial: limite de 512 séries atingido.")?;
        }
        writeln!(
            out,
            "# Cobertura = válidas / (válidas + ausentes) em %. Mede observações registradas. Sem leitura de latência de disco pode significar ausência de I/O. Cobertura de ping abaixo de 80% é marcada como baixa por precaução."
        )?;
        writeln!(
            out,
            "# série\tchave\tdescrição\torigem\tunidade\tválidas\tausentes\tmín\tmín_ms\tmédia\tmáx\tmáx_ms\túltima_ausência\tlíder_no_máximo\t{COLUMNS}\tcobertura_%"
        )?;
        let mut empty = std::collections::BTreeMap::new();
        for e in &self.entries {
            if e.stats.count == 0 {
                let item = empty
                    .entry((&e.key, &e.last_status))
                    .or_insert((0usize, 0u64));
                item.0 += 1;
                item.1 += e.stats.missing;
                continue;
            }
            let (row, distribution) = if self.mixed(&e.key, &e.source) {
                if e.key == "game-server-latency" {
                    writeln!(
                        out,
                        "# atenção_rede\t{}\tMúltiplos destinos ou métodos. Estatísticas de latência por destino em rede_alvo. Cobertura geral inclui a descoberta.",
                        e.source
                    )?;
                }
                (
                    format!("{}\t{}\t-\t-\t-\t-\t-", e.stats.count, e.stats.missing),
                    Distribution::default().row(&e.key),
                )
            } else {
                (e.stats.row(), e.distribution.row(&e.key))
            };
            writeln!(
                out,
                "# série\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.2}",
                e.key,
                sensor_label(&e.key),
                e.source,
                e.unit,
                row,
                e.last_status,
                e.leader,
                distribution,
                e.stats.coverage()
            )?;
            if e.key == "game-server-latency" && e.stats.coverage() < 80. {
                writeln!(
                    out,
                    "# atenção_rede\t{}\t{:.2}% de cobertura geral do ping, evite generalizar para a partida. Leituras ausentes não medem perda de pacotes.",
                    e.source,
                    e.stats.coverage()
                )?;
            }
        }
        if !empty.is_empty() {
            writeln!(
                out,
                "# sem_dados\tchave\túltimo_estado\tquantidade_de_séries\tleituras_ausentes"
            )?;
            for ((key, status), (series, missing)) in empty {
                writeln!(out, "# sem_dados\t{key}\t{status}\t{series}\t{missing}")?;
            }
        }
        diagnostics::write(&self.entries, self.base, out)?;
        self.protection.write(out)?;
        self.volumes
            .write(self.end.saturating_sub(self.totals.from), out)?;
        if !self.probes.is_empty() {
            let mut methods = std::collections::BTreeMap::new();
            for p in &self.probes {
                if p.segments == 0 || !matches!(p.method.as_str(), "ICMP" | "TCP") {
                    continue;
                }
                let m = methods
                    .entry((&p.source, &p.method))
                    .or_insert_with(MethodTotals::default);
                m.targets += u64::from(p.id != 0);
                m.replies += p.stats.count;
                m.timeouts += p.timeouts;
                m.other += p.stats.missing - p.timeouts;
                m.pauses += p.pauses;
            }
            if !methods.is_empty() {
                writeln!(
                    out,
                    "# TCP mede o RTT da conexão. ICMP mede respostas a sondas. Taxa de resposta = válidas / (válidas + expirações) das sondas registradas. Exclui estados pendentes, erros locais e espera. Pausas programadas contam expirações que acionaram a espera."
                )?;
                writeln!(
                    out,
                    "# rede_método\torigem\tmétodo\tdestinos_identificados\tválidas\toutras_ausências\tsondas_ICMP\ttimeouts_ICMP\trespostas_ICMP_%\tpausas_programadas"
                )?;
                for ((source, method), m) in methods {
                    let details = if method == "ICMP" {
                        format!(
                            "{}\t{}\t{}\t{}",
                            m.replies + m.timeouts,
                            m.timeouts,
                            response_rate(m.replies, m.timeouts),
                            m.pauses
                        )
                    } else {
                        "-\t-\t-\t-".into()
                    };
                    writeln!(
                        out,
                        "# rede_método\t{source}\t{method}\t{}\t{}\t{}\t{details}",
                        m.targets, m.replies, m.other
                    )?;
                }
            }
            writeln!(
                out,
                "# Confiança na amostra do destino observado. Baixa com menos de 10 leituras válidas ou cobertura abaixo de 80%. Alta exige ICMP em trecho único, 30 válidas e 95% de cobertura. Demais medições conhecidas, inclusive TCP, chegam a moderada. O destino pode ser auxiliar. Isso não confirma o ping da partida."
            )?;
            writeln!(
                out,
                "# rede_alvo\torigem\tcódigo\tmétodo\ttrechos\tprimeiro_ms\túltimo_ms\tválidas\tausentes\ttimeouts_ICMP\tmédia_ms\tcobertura_%\tobservação\trespostas_ICMP_%\tpausas_programadas\tconfiança"
            )?;
            for p in &self.probes {
                let s = &p.stats;
                if !p.reportable() {
                    continue;
                }
                let mean = if s.count == 0 {
                    "-".to_owned()
                } else {
                    format!("{:.2}", s.mean)
                };
                let (timeouts, rate, pauses) = if p.method == "ICMP" {
                    (
                        p.timeouts.to_string(),
                        response_rate(s.count, p.timeouts),
                        p.pauses.to_string(),
                    )
                } else {
                    ("-".into(), "-".into(), "-".into())
                };
                let note = if p.method == "ICMP" && p.timeouts > 0 && s.count == 0 {
                    "sem resposta ICMP, perda desconhecida"
                } else if s.coverage() < 80. {
                    "cobertura baixa, evite generalizar para a partida"
                } else if s.count < 10 {
                    "poucas amostras"
                } else if p.method == "desconhecido" {
                    "sem método no arquivo"
                } else {
                    "destino observado"
                };
                writeln!(
                    out,
                    "# rede_alvo\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{timeouts}\t{mean}\t{:.2}\t{note}\t{rate}\t{pauses}\t{}",
                    p.source,
                    p.id,
                    p.method,
                    p.segments,
                    p.first,
                    p.last,
                    s.count,
                    s.missing,
                    s.coverage(),
                    p.confidence()
                )?;
            }
        }
        if self.delay.dropped.0 > 0 {
            writeln!(
                out,
                "# atraso_ETW\tRede parcial\t{} eventos fora da janela\t{} bytes excluídos",
                self.delay.dropped.0, self.delay.dropped.1
            )?;
        }
        if self.delay.periods != 0 {
            writeln!(
                out,
                "# janela_ETW\tmáximo_ciclos_de_espera\teventos_aceitos_na_extensão\tbytes_aceitos_na_extensão\tmaior_atraso_excluído_ms"
            )?;
            let d = self.delay;
            let age = if d.max_ms == 0 {
                "-".into()
            } else {
                d.max_ms.to_string()
            };
            writeln!(
                out,
                "# janela_ETW\t{}\t{}\t{}\t{age}",
                d.periods, d.retained.0, d.retained.1
            )?;
        }
        self.totals.write(out, self.end)
    }
}
