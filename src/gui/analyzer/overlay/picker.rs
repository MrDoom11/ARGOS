//! Edit the comparison locally. The worker only receives the final selection.
use super::*;
use crate::watch::sensor_label;
mod ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    All,
    Application,
    Cpu,
    Gpu,
    Memory,
    Disk,
    Network,
    Frames,
    Power,
    System,
}

impl Group {
    fn of(key: &str) -> Self {
        match key.split('-').next().unwrap_or_default() {
            "cpu" => Self::Cpu,
            "gpu" | "gpm" | "vram" | "intel" | "radeon" => Self::Gpu,
            "ram" => Self::Memory,
            "storage" => Self::Disk,
            "network" | "custom" | "game" => Self::Network,
            "present" => Self::Frames,
            "charger" | "battery" => Self::Power,
            _ => Self::System,
        }
    }
    fn label(self) -> (&'static str, Icon) {
        match self {
            Self::All => ("Todos", Icon::Grid),
            Self::Application => ("Aplicativo", Icon::Application),
            Self::Cpu => ("CPU", Icon::Cpu),
            Self::Gpu => ("GPU", Icon::Gpu),
            Self::Memory => ("Memória", Icon::Memory),
            Self::Disk => ("Discos", Icon::Storage),
            Self::Network => ("Rede", Icon::Network),
            Self::Frames => ("FPS e quadros", Icon::Fps),
            Self::Power => ("Energia", Icon::Power),
            Self::System => ("Sistema", Icon::Monitor),
        }
    }
}

struct Entry {
    group: Group,
    name: String,
    origin: String,
    unit: String,
    search: String,
}
impl Entry {
    fn from_sensor(c: &Catalog, s: &data::Sensor, process: bool) -> Self {
        let group = if process {
            Group::Application
        } else {
            Group::of(&s.key)
        };
        let name = if process {
            s.key.clone()
        } else {
            sensor_label(&s.key).to_string()
        };
        let unit = s.unit.trim().to_string();
        let origin = s
            .source
            .strip_prefix("PID ")
            .and_then(|pid| pid.parse::<u32>().ok())
            .and_then(|pid| c.apps.iter().find(|(_, id)| *id == pid))
            .map_or_else(
                || s.source.clone(),
                |(exe, _)| format!("{exe} · {}", s.source),
            );
        let search = fold(&format!(
            "{} {name} {origin} {unit} {}",
            group.label().0,
            s.key
        ));
        // Keep the complete interface identifier searchable, even in narrow rows.
        let origin = match origin.strip_prefix("Interface ") {
            Some(id) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                format!("Interface {}…{}", &id[..8], &id[28..])
            }
            _ => origin,
        };
        Self {
            group,
            name,
            origin,
            unit,
            search,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Selection {
    ids: Vec<usize>,
    mb: bool,
}

struct Picker {
    catalog: Arc<Catalog>,
    initial: Query,
    entries: Vec<Entry>,
    order: Vec<usize>,
    groups: Vec<Group>,
    counts: Vec<usize>,
    group: Group,
    words: Vec<String>,
    visible: Vec<usize>,
    selected: Selection,
    feedback: Option<&'static str>,
}

impl Picker {
    fn new(catalog: Arc<Catalog>, initial: Query, extra: &[usize], mb: bool) -> Self {
        let mut entries: Vec<_> = catalog
            .sensors
            .iter()
            .map(|s| Entry::from_sensor(&catalog, s, false))
            .collect();
        // A process metric is scoped to the PID selected in the analyzer.
        let primary = if initial.app.is_some() {
            entries.push(Entry::from_sensor(
                &catalog,
                &initial.series(&catalog),
                true,
            ));
            entries.len() - 1
        } else {
            initial.sensor
        };
        let mut order: Vec<_> = (0..entries.len()).collect();
        order.sort_by_cached_key(|&i| {
            let item = &entries[i];
            let by_device = matches!(
                item.group,
                Group::Gpu | Group::Disk | Group::Frames | Group::Network
            );
            // Keep upload and download together before the per-endpoint probes.
            let probe =
                item.group == Group::Network && !catalog.sensors[i].key.starts_with("network-");
            (
                item.group,
                probe,
                if by_device {
                    fold(&item.origin)
                } else {
                    String::new()
                },
                fold(&item.name),
                fold(&item.origin),
            )
        });
        let mut groups = vec![Group::All];
        groups.extend(order.iter().map(|&i| entries[i].group));
        groups.dedup();
        let selected = Selection {
            ids: std::iter::once(primary)
                .chain(extra.iter().copied())
                .collect(),
            mb,
        };
        let mut picker = Self {
            catalog,
            initial,
            entries,
            order,
            groups,
            counts: vec![],
            group: Group::All,
            words: vec![],
            visible: vec![],
            selected,
            feedback: None,
        };
        picker.filter();
        picker
    }
    fn search(&mut self, text: &str) {
        self.words = fold(text).split_whitespace().map(str::to_string).collect();
        self.filter();
    }
    fn filter(&mut self) {
        self.visible.clear();
        self.feedback = None;
        self.counts = vec![0; self.groups.len()];
        for &i in &self.order {
            let e = &self.entries[i];
            if !self.words.iter().all(|w| e.search.contains(w)) {
                continue;
            }
            self.counts[0] += 1;
            if let Ok(pos) = self.groups.binary_search(&e.group) {
                self.counts[pos] += 1;
            }
            if self.group == Group::All || self.group == e.group {
                self.visible.push(i);
            }
        }
    }
    fn query(&self) -> Option<Query> {
        let &id = self.selected.ids.first()?;
        Some(if id == self.catalog.sensors.len() {
            self.initial
        } else {
            Query {
                app: None,
                sensor: id,
                ..self.initial
            }
        })
    }
    fn compatible(&self, mb: bool) -> bool {
        self.query()
            .is_none_or(|q| fits(q, &self.catalog, &self.selected.ids[1..], mb))
    }
    fn rates(&self) -> bool {
        self.selected.ids.len() > 1
            && self
                .selected
                .ids
                .iter()
                .any(|&i| matches!(self.entries[i].unit.as_str(), "Mbps" | "MiB/s"))
    }
    fn toggle(&mut self, id: usize) {
        self.feedback = None;
        if let Some(slot) = self.selected.ids.iter().position(|&x| id == x) {
            self.selected.ids.remove(slot);
            if !self.rates() {
                self.selected.mb = false;
            }
            return;
        }
        if self.selected.ids.len() == LIMIT {
            self.feedback = Some("Limite de 6 mostradores. Desmarque um para adicionar outro.");
            return;
        }
        let slot = if self.entries[id].group == Group::Application {
            0
        } else {
            self.selected.ids.len()
        };
        self.selected.ids.insert(slot, id);
        if !self.compatible(self.selected.mb) {
            if self.compatible(true) {
                self.selected.mb = true;
            } else {
                self.selected.ids.remove(slot);
                self.feedback =
                    Some("Essa unidade exige um terceiro eixo. Remova uma das unidades em uso.");
            }
        }
    }
    fn promote(&mut self, slot: usize) {
        self.feedback = None;
        if slot == 0 || slot >= self.selected.ids.len() {
            return;
        }
        if self.selected.ids[0] == self.catalog.sensors.len() {
            self.feedback = Some("Remova o mostrador do aplicativo para mudar o principal.");
            return;
        }
        let id = self.selected.ids.remove(slot);
        self.selected.ids.insert(0, id);
    }
    fn clear(&mut self) {
        self.selected.ids.clear();
        self.selected.mb = false;
        self.feedback = None;
    }
    fn summary(&self) -> String {
        if let Some(warning) = self.feedback {
            return warning.to_string();
        }
        if self.selected.ids.is_empty() {
            return "Escolha pelo menos um mostrador.".into();
        }
        let mut units = Vec::new();
        for &i in &self.selected.ids {
            let u = display(&self.entries[i].unit, self.selected.mb).0;
            let u = if u.is_empty() { "sem unidade" } else { u };
            if !units.contains(&u) {
                units.push(u);
            }
        }
        if let [left, right] = units.as_slice() {
            format!("Eixo esquerdo   {left}       ·       Eixo direito   {right}")
        } else {
            format!(
                "Eixo esquerdo   {}       ·       Eixo direito disponível",
                units[0]
            )
        }
    }
}

pub(in crate::gui::analyzer) fn show(cell: &RefCell<Viewer>) {
    let (owner, theme, mut picker) = {
        let Ok(v) = cell.try_borrow() else {
            return;
        };
        if v.loading || v.saving {
            return;
        }
        let Some(c) = v.info.clone() else {
            return;
        };
        (v.hwnd, v.theme, Picker::new(c, v.q, &v.extra, v.mb))
    };
    let confirmed = ui::choose(owner, theme, &mut picker);
    if HANDLE.get() != owner {
        return;
    }
    let Ok(mut v) = cell.try_borrow_mut() else {
        return;
    };
    if confirmed < 0 {
        v.error("Não foi possível abrir o seletor de mostradores.".into());
        return;
    }
    if confirmed != IDOK as isize
        || v.loading
        || v.saving
        || v.q != picker.initial
        || !v
            .info
            .as_ref()
            .is_some_and(|c| Arc::ptr_eq(c, &picker.catalog))
    {
        return;
    }
    apply(&mut v, &picker);
}

fn apply(v: &mut Viewer, picker: &Picker) {
    let Some(q) = picker.query() else {
        return;
    };
    let extra = &picker.selected.ids[1..];
    let changed = v.q != q || v.extra != extra;
    v.mb = picker.selected.mb;
    if !changed {
        invalidate(v.hwnd);
        return;
    }
    v.q = q;
    v.extra = extra.to_vec();
    v.hidden = 0;
    unsafe {
        SendDlgItemMessageW(
            v.hwnd,
            APP as i32,
            CB_SETCURSEL,
            q.app.map_or(0, |i| i + 1),
            0,
        );
    }
    v.sensors();
    v.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Picker {
        let mut c = Catalog::default();
        c.apps.push(("bf6.exe".into(), 42));
        for (key, source, unit) in [
            ("cpu-temperature", "CPU / PawnIO", "°C"),
            ("gpu-temperature", "NVIDIA 0 · RTX", "°C"),
            ("gpu-activity", "NVIDIA 0 · RTX", "%"),
            ("storage-read", "C:", "MiB/s"),
            ("storage-read", "Y: PNY", "MiB/s"),
            ("network-upload", "Ethernet", "Mbps"),
            ("present-fps", "PID 42", "FPS"),
            ("cpu-usage", "Sistema", "%"),
            ("gpu-power", "NVIDIA 0 · RTX", " W"),
            ("cpu-power", "CPU / PawnIO", " W"),
            ("storage-write", "C:", "MiB/s"),
            ("storage-write", "Y: PNY", "MiB/s"),
        ] {
            c.sensors.push(data::Sensor {
                key: key.into(),
                source: source.into(),
                unit: unit.into(),
            });
        }
        Picker::new(
            Arc::new(c),
            Query {
                from: 10,
                to: 400,
                cursor: 100,
                ..Default::default()
            },
            &[],
            false,
        )
    }
    #[test]
    fn search_matches_accents_device_units_and_executable_without_losing_checkmarks() {
        let mut p = sample();
        assert_eq!(p.selected.ids, [0]);
        p.search("tempEratura");
        assert_eq!(p.visible, [0, 1]);
        p.toggle(1);
        p.search("potencia gpu");
        assert_eq!(p.visible, [8]);
        p.search("Y: leitura");
        assert_eq!(p.visible, [4]);
        p.search("°C RTX");
        assert_eq!(p.visible, [1]);
        p.search("bf6.exe FPS");
        assert_eq!(p.visible, [6]);
        p.search("impossível");
        assert!(p.visible.is_empty());
        assert_eq!(p.selected.ids, [0, 1]);
        p.search("");
        p.group = Group::Disk;
        p.filter();
        assert_eq!(p.visible.len(), 4);
        p.search("Y:");
        assert_eq!(p.visible, [11, 4]);
        p.search("temperatura");
        assert!(p.visible.is_empty());
        assert_eq!(p.counts[0], 2);
        p.toggle(0);
        assert_eq!(p.query().unwrap().sensor, 1);
        p.clear();
        assert!(p.query().is_none());
    }
    #[test]
    fn arbitrary_selection_uses_two_axes_and_preserves_the_time_range() {
        let mut p = sample();
        p.clear();
        for i in [4, 5, 2, 7, 3, 10] {
            p.toggle(i);
        }
        assert!(p.selected.mb);
        assert_eq!(p.selected.ids, [4, 5, 2, 7, 3, 10]);
        p.toggle(11);
        assert!(p.feedback.is_some());
        assert_eq!(p.selected.ids.len(), 6);
        p.toggle(7);
        p.toggle(1);
        assert!(p.feedback.is_some());
        assert_eq!(p.selected.ids, [4, 5, 2, 3, 10]);
        p.promote(2);
        assert_eq!(p.selected.ids, [2, 4, 5, 3, 10]);
        assert_eq!(
            p.query(),
            Some(Query {
                sensor: 2,
                ..p.initial
            })
        );
        assert_eq!(p.initial.sensor, 0);
    }
    #[test]
    fn video_engines_and_network_probes_are_grouped_by_device() {
        let mut c = Catalog::default();
        for key in [
            "game-loss",
            "network-upload",
            "intel-video-encode",
            "radeon-video-codec",
            "network-download",
            "custom-ping",
        ] {
            c.sensors.push(data::Sensor {
                key: key.into(),
                ..Default::default()
            });
        }
        let mut p = Picker::new(Arc::new(c), Query::default(), &[], false);
        p.group = Group::Gpu;
        p.filter();
        assert_eq!(p.visible.len(), 2);
        p.group = Group::Network;
        p.filter();
        assert_eq!(&p.visible[..2], &[4, 1]);
        assert_eq!(p.visible.len(), 4);
    }
    #[test]
    fn process_metric_and_hardware_have_distinct_identities() {
        let c = sample().catalog;
        let q = Query {
            app: Some(0),
            sensor: 0,
            ..Default::default()
        };
        let mut p = Picker::new(c.clone(), q, &[7], false);
        assert_eq!(p.query(), Some(q));
        p.toggle(c.sensors.len());
        assert_eq!(
            p.query(),
            Some(Query {
                app: None,
                sensor: 7,
                ..q
            })
        );
        p.toggle(c.sensors.len());
        assert_eq!(p.query(), Some(q));
        assert_eq!(&p.selected.ids[1..], &[7]);
    }
}
