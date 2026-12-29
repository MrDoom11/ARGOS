use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

use super::PERIODS;
use super::appearance::{Appearance, Theme};
use super::ping_targets::normalize_target;
use crate::game_network::custom_ping::MAX_TARGETS;
use crate::storage;
#[cfg(test)]
use crate::watch::CUSTOM_PING_INDEX;
use crate::watch::{
    CPU_POWER_INDEX, CPU_TEMPERATURE_INDEX, CPU_USAGE_INDEX, CpuMetrics, DEFAULT_FPS_CEILING,
    FRAME_SENSOR_START, GUI_INTERVALS_MS, NETWORK_DOWNLOAD_INDEX, NETWORK_UPLOAD_INDEX,
    RAM_USED_INDEX, STORAGE_SENSOR_COUNT, STORAGE_SENSORS, sensor_catalog,
};
use crate::watch::{CUSTOM_METRICS, GAME_JITTER, GAME_LATENCY_INDEX, GAME_LOSS, WHEA_INDEX};

pub(super) const MAX_COLUMNS: usize = 10;
pub(super) const MAX_ROWS: usize = 10;
pub(super) const MAX_SLOTS: usize = MAX_COLUMNS * MAX_ROWS;
pub(super) const MAX_ALIAS: usize = 48;
pub(super) const INITIAL_SENSORS: [usize; 4] = [
    CPU_USAGE_INDEX,
    CPU_TEMPERATURE_INDEX,
    RAM_USED_INDEX,
    FRAME_SENSOR_START,
];

const VERSION: &str = "version=1";
const DASHBOARD_CONFIG: &str = "dashboard-multi.cfg";
const LEGACY_DASHBOARD_CONFIG: &str = "dashboard.cfg";
const DROPDOWN_CONFIG: &str = "dropdown.conf";
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_DROPDOWN_CONFIG_BYTES: u64 = 8192;
const MAX_GPU_BINDINGS: usize = MAX_SLOTS * CPU_USAGE_INDEX;
const MAX_STORAGE_BINDINGS: usize = MAX_SLOTS * STORAGE_SENSOR_COUNT;
const DEFAULT_REFRESH_MS: u32 = 1000;
const MAX_COLORREF: u32 = 0x00ff_ffff;
const MAX_MONITOR_ID_BYTES: usize = 512;
static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DropdownSettings {
    pub(super) enabled: bool,
    pub(super) monitor: Option<String>,
    pub(super) alignment: u8,
    pub(super) width: u8,
    pub(super) dwell_ms: u16,
    pub(super) hotkey: Option<DropdownHotkey>,
}

impl Default for DropdownSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            monitor: None,
            alignment: 50,
            width: 30,
            dwell_ms: Self::DEFAULT_DWELL_MS,
            hotkey: None,
        }
    }
}

impl DropdownSettings {
    pub(super) const MIN_WIDTH: u8 = 5;
    pub(super) const MAX_DWELL_MS: u16 = 1000;
    pub(super) const DEFAULT_DWELL_MS: u16 = 150;
    pub(super) const DWELL_STEP_MS: u16 = 50;
    fn encode(&self) -> String {
        let mut text = format!(
            "{VERSION}\nenabled={}\nalignment={}\nwidth={}\ndwell_ms={}\n",
            self.enabled, self.alignment, self.width, self.dwell_ms,
        );
        if let Some(monitor) = &self.monitor {
            let _ = writeln!(text, "monitor={}", hex::encode(monitor));
        }
        if let Some(DropdownHotkey { modifiers, key }) = self.hotkey {
            let _ = writeln!(text, "hotkey={modifiers},{key}");
        }
        text
    }

    fn decode(text: &str) -> Option<Self> {
        if text.len() as u64 > MAX_DROPDOWN_CONFIG_BYTES {
            return None;
        }
        let mut lines = text.trim_start_matches('\u{feff}').lines();
        if lines.next()?.trim() != VERSION {
            return None;
        }
        let mut settings = Self::default();
        for (key, value) in lines.filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "enabled" => {
                    if let Ok(enabled) = value.parse() {
                        settings.enabled = enabled;
                    }
                }
                "alignment" => {
                    if let Ok(alignment @ 0..=100) = value.parse() {
                        settings.alignment = alignment;
                    }
                }
                "width" => {
                    if let Ok(width @ Self::MIN_WIDTH..=100) = value.parse() {
                        settings.width = width;
                    }
                }
                "dwell_ms" => {
                    if let Ok(ms @ 0..=Self::MAX_DWELL_MS) = value.parse::<u16>()
                        && ms.is_multiple_of(Self::DWELL_STEP_MS)
                    {
                        settings.dwell_ms = ms;
                    }
                }
                "monitor" => {
                    if let Some(monitor) = decode_device_id(value) {
                        settings.monitor = Some(monitor);
                    }
                }
                "hotkey" => {
                    if let Some(hotkey) = DropdownHotkey::decode(value) {
                        settings.hotkey = Some(hotkey);
                    }
                }
                _ => {}
            }
        }
        Some(settings)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DropdownHotkey {
    pub(super) modifiers: u32,
    pub(super) key: u32,
}

impl DropdownHotkey {
    pub(super) fn new(modifiers: u32, key: u32) -> Option<Self> {
        const MODIFIERS: u32 = MOD_ALT | MOD_CONTROL | MOD_SHIFT | MOD_WIN;
        let vk = u16::try_from(key).ok()?;
        if modifiers == 0 || modifiers & !MODIFIERS != 0 {
            return None;
        }
        // A F12 é reservada pelo Windows para o depurador.
        let supported = matches!(
            vk,
            VK_0..=VK_9 | VK_A..=VK_Z | VK_F1..=VK_F11 | VK_F13..=VK_F24
                | VK_NUMPAD0..=VK_DIVIDE | VK_OEM_1..=VK_OEM_3 | VK_OEM_4..=VK_OEM_8
                | VK_OEM_102 | VK_BACK | VK_TAB | VK_RETURN | VK_ESCAPE | VK_SPACE
                | VK_PRIOR..=VK_DOWN | VK_INSERT | VK_DELETE
        );
        let reserved = match vk {
            VK_TAB => modifiers & (MOD_ALT | MOD_WIN) != 0,
            VK_ESCAPE => modifiers & (MOD_ALT | MOD_CONTROL | MOD_WIN) != 0,
            VK_DELETE => modifiers & (MOD_CONTROL | MOD_ALT) == (MOD_CONTROL | MOD_ALT),
            VK_F4 => modifiers & MOD_ALT != 0 || modifiers == (MOD_WIN | MOD_CONTROL),
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_0..=VK_9 => modifiers & MOD_WIN != 0,
            VK_SPACE => modifiers & (MOD_ALT | MOD_WIN) != 0,
            VK_D => modifiers == MOD_WIN || modifiers == (MOD_WIN | MOD_CONTROL),
            VK_E | VK_I | VK_L | VK_M | VK_P | VK_R | VK_S | VK_X => modifiers == MOD_WIN,
            _ => false,
        };
        (supported && !reserved).then_some(Self { modifiers, key })
    }

    pub(super) fn decode(text: &str) -> Option<Self> {
        let (modifiers, key) = text.split_once(',')?;
        Self::new(modifiers.trim().parse().ok()?, key.trim().parse().ok()?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GpuSensor {
    gpu_id: String,
    base: usize,
    persistent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DeviceSensor {
    Gpu(GpuSensor),
    Storage { id: String, metric: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Display {
    Graph,
    Value,
    Bar,
    State,
    Counter,
    List,
    Ranking,
}

impl Display {
    pub(super) const MODES: [(Self, &'static str); 7] = [
        (Self::Graph, "Gráfico"),
        (Self::Value, "Valor"),
        (Self::Bar, "Barra"),
        (Self::State, "Estado"),
        (Self::Counter, "Contador"),
        (Self::List, "Lista"),
        (Self::Ranking, "Ranking"),
    ];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Board {
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) period: usize,
    pub(super) refresh_ms: u32,
    pub(super) fps_ceiling: NonZeroU16,
    pub(super) panels: Vec<Vec<usize>>,
    pub(super) window_bounds: Option<[i32; 4]>,
    pub(super) gpu_ids: Vec<String>,
    pub(super) network_interface: Option<u128>,
    pub(super) ping_targets: Vec<String>,
    pub(super) appearance: Appearance,
    pub(super) dropdown: DropdownSettings,
    pub(super) always_on_top: bool,
    pub(super) run_as_admin: bool,
    // The leading sensor is unique across the board and travels with its panel.
    displays: BTreeMap<usize, Display>,
    aliases: BTreeMap<usize, String>,
    colors: Vec<Option<u32>>,
    device_sensors: Vec<DeviceSensor>,
}

impl Board {
    pub(super) fn history_window(&self) -> Duration {
        Duration::from_secs(PERIODS[self.period].0)
    }

    pub(super) fn new(active: impl IntoIterator<Item = usize>) -> Self {
        let mut board = Self {
            columns: INITIAL_SENSORS.len(),
            rows: 1,
            period: 1,
            refresh_ms: DEFAULT_REFRESH_MS,
            fps_ceiling: const { NonZeroU16::new(DEFAULT_FPS_CEILING).unwrap() },
            panels: Vec::new(),
            window_bounds: None,
            gpu_ids: Vec::new(),
            network_interface: None,
            ping_targets: Vec::new(),
            appearance: Appearance::default(),
            dropdown: DropdownSettings::default(),
            always_on_top: false,
            run_as_admin: false,
            displays: BTreeMap::new(),
            aliases: BTreeMap::new(),
            colors: vec![None; sensor_catalog().count()],
            device_sensors: Vec::new(),
        };
        board.reset_selection(active);
        board
    }

    pub(super) fn load() -> Option<Self> {
        let path = config_path()?;
        if !env!("CARGO_PKG_VERSION_PRE").is_empty() && !path.exists() {
            // Import the stable layout once without modifying the installed version.
            let stable = path.parent()?.parent()?.join(DASHBOARD_CONFIG);
            if let Some(mut board) = Self::load_from(&stable) {
                board.dropdown.enabled = false;
                board.run_as_admin = false;
                let _ = board.save();
                return Some(board);
            }
        }
        Self::load_from(&path)
    }

    fn load_from(path: &Path) -> Option<Self> {
        let mut board = Self::read_dashboard(path);
        if let Some(dropdown) = File::open(path.with_file_name(DROPDOWN_CONFIG))
            .ok()
            .and_then(|file| read_config(file, MAX_DROPDOWN_CONFIG_BYTES))
            .and_then(|text| DropdownSettings::decode(&text))
        {
            board
                .get_or_insert_with(|| Self::new(INITIAL_SENSORS))
                .dropdown = dropdown;
        }
        board
    }

    fn read_dashboard(path: &Path) -> Option<Self> {
        let file = match File::open(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                File::open(path.with_file_name(LEGACY_DASHBOARD_CONFIG))
            }
            result => result,
        }
        .ok()?;
        Self::decode(&read_config(file, MAX_CONFIG_BYTES)?)
    }

    pub(super) fn stable_layout() -> Option<Self> {
        if env!("CARGO_PKG_VERSION_PRE").is_empty() {
            return None;
        }
        let path = config_path()?;
        Self::read_dashboard(&path.parent()?.parent()?.join(DASHBOARD_CONFIG))
            .filter(|board| !board.panels.is_empty())
    }

    // Device slots are allocated monotonically. Discovery may have added more
    // slots since the edit, and an active menu can already refer to those IDs.
    pub(super) fn restore_edit(&mut self, mut previous: Self) {
        previous.window_bounds = self.window_bounds;
        previous.run_as_admin = self.run_as_admin;
        previous.device_sensors = std::mem::take(&mut self.device_sensors);
        previous.colors.resize(self.colors.len(), None);
        *self = previous;
    }

    // Stable and preview profiles may register the same devices in a different
    // order. Translate their slots by device ID before checking for duplicates.
    pub(super) fn recovered_layout(&self, stable: &Self) -> Option<Self> {
        if stable.panels.is_empty() {
            return None;
        }
        let mut result = self.clone();
        result.panels.clear();
        result.displays.clear();
        let mut restored = HashSet::new();
        for (index, panel) in stable.panels.iter().enumerate() {
            let mut translated = Vec::with_capacity(panel.len());
            for &id in panel {
                let slot = match stable.device_sensor(id) {
                    Some(DeviceSensor::Gpu(gpu)) => {
                        result.register_gpu_sensor(&gpu.gpu_id, gpu.persistent, gpu.base)
                    }
                    Some(DeviceSensor::Storage { id, metric }) => {
                        result.register_storage_sensor(id, *metric)
                    }
                    None => id,
                };
                if restored.insert(slot) {
                    translated.push(slot);
                    result.set_color(slot, stable.color(id));
                }
            }
            result.panels.push(translated);
            result.set_display(index, stable.display(index));
        }
        for (index, panel) in self.panels.iter().enumerate() {
            let extra: Vec<_> = panel
                .iter()
                .copied()
                .filter(|id| !restored.contains(id))
                .collect();
            if extra.is_empty() {
                continue;
            }
            if result.panels.len() >= MAX_SLOTS {
                return None;
            }
            let target = result.panels.len();
            result.panels.push(extra);
            result.set_display(target, self.display(index));
        }
        Some(result)
    }

    pub(super) fn save(&self) -> io::Result<()> {
        let path = config_path().ok_or_else(|| io::Error::other("LOCALAPPDATA indisponível"))?;
        let text = self.encode();
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(io::Error::other(
                "configuração do painel excede o limite de tamanho",
            ));
        }
        replace_file(&path, text.as_bytes())
    }

    pub(super) fn save_dropdown(&self) -> io::Result<()> {
        let path = config_path().ok_or_else(|| io::Error::other("LOCALAPPDATA indisponível"))?;
        replace_file(
            &path.with_file_name(DROPDOWN_CONFIG),
            self.dropdown.encode().as_bytes(),
        )
    }

    pub(super) fn contains(&self, sensor: usize) -> bool {
        self.panels.iter().any(|panel| panel.contains(&sensor))
    }

    pub(super) fn gpu_history_mask(&self) -> u32 {
        const { assert!(CPU_USAGE_INDEX <= u32::BITS as usize) };
        self.panels.iter().flatten().fold(0, |mask, &slot| {
            let base = self
                .gpu_sensor(slot)
                .map(|(_, base)| base)
                .or_else(|| (slot < CPU_USAGE_INDEX).then_some(slot));
            base.map_or(mask, |base| mask | (1 << base))
        })
    }

    pub(super) fn gpu_sensor(&self, slot: usize) -> Option<(&str, usize)> {
        match self.device_sensor(slot)? {
            DeviceSensor::Gpu(binding) => Some((&binding.gpu_id, binding.base)),
            DeviceSensor::Storage { .. } => None,
        }
    }

    pub(super) fn gpu_sensor_slot(&self, gpu_id: &str, base: usize) -> Option<usize> {
        self.gpu_sensor_index(gpu_id, base)
            .map(|index| sensor_catalog().count() + index)
    }

    pub(super) fn register_gpu_sensor(
        &mut self,
        gpu_id: &str,
        persistent: bool,
        base: usize,
    ) -> usize {
        assert!(base < CPU_USAGE_INDEX);
        let persistent = persistent && is_persistent_gpu_id(gpu_id);
        if let Some(index) = self.gpu_sensor_index(gpu_id, base)
            && let DeviceSensor::Gpu(binding) = &mut self.device_sensors[index]
        {
            binding.persistent |= persistent;
            return sensor_catalog().count() + index;
        }
        self.add_device_sensor(DeviceSensor::Gpu(GpuSensor {
            gpu_id: gpu_id.to_owned(),
            base,
            persistent,
        }))
    }

    fn gpu_sensor_index(&self, gpu_id: &str, base: usize) -> Option<usize> {
        self.device_sensors.iter().position(|binding| {
            matches!(binding, DeviceSensor::Gpu(binding)
                    if binding.base == base && binding.gpu_id == gpu_id)
        })
    }

    fn device_sensor(&self, slot: usize) -> Option<&DeviceSensor> {
        self.device_sensors
            .get(slot.checked_sub(sensor_catalog().count())?)
    }

    fn add_device_sensor(&mut self, binding: DeviceSensor) -> usize {
        let slot = self.colors.len();
        self.device_sensors.push(binding);
        self.colors.push(None);
        slot
    }

    pub(super) fn storage_sensor(&self, slot: usize) -> Option<(&str, usize)> {
        match self.device_sensor(slot)? {
            DeviceSensor::Storage { id, metric } => Some((id, *metric)),
            DeviceSensor::Gpu(_) => None,
        }
    }

    pub(super) fn storage_sensor_slot(&self, id: &str, metric: usize) -> Option<usize> {
        self.device_sensors
            .iter()
            .position(|binding| {
                matches!(binding, DeviceSensor::Storage { id: disk, metric: stored }
                    if disk == id && *stored == metric)
            })
            .map(|index| sensor_catalog().count() + index)
    }

    pub(super) fn register_storage_sensor(&mut self, id: &str, metric: usize) -> usize {
        assert!(metric < STORAGE_SENSOR_COUNT && storage::valid_id(id));
        self.storage_sensor_slot(id, metric).unwrap_or_else(|| {
            self.add_device_sensor(DeviceSensor::Storage {
                id: id.to_owned(),
                metric,
            })
        })
    }

    pub(super) fn storage_selection(&self) -> Vec<(String, u8)> {
        let mut selections = BTreeMap::new();
        for &slot in self.panels.iter().flatten() {
            if let Some((id, metric)) = self.storage_sensor(slot) {
                *selections.entry(id).or_insert(0) |= 1 << metric;
            }
        }
        selections
            .into_iter()
            .map(|(id, mask)| (id.to_owned(), mask))
            .collect()
    }

    pub(super) fn bind_legacy_gpu(&mut self, gpu_id: &str) -> bool {
        if !is_persistent_gpu_id(gpu_id) {
            return false;
        }
        let mut changed = false;
        for base in 0..CPU_USAGE_INDEX {
            if !self.contains(base) && self.color(base).is_none() && self.alias(base).is_none() {
                continue;
            }
            let slot = self.register_gpu_sensor(gpu_id, true, base);
            self.move_gpu_sensor(base, slot);
            changed = true;
        }
        self.trim_empty_tail();
        changed
    }

    // Keep the same slot (including its undo history) when a PnP selection
    // acquires its driver ID. Older saved profiles may already own that ID.
    pub(super) fn bind_gpu_identity(&mut self, pnp: &str, id: &str) {
        if pnp == id || !is_persistent_gpu_id(id) {
            return;
        }
        for gpu in &mut self.gpu_ids {
            if gpu == pnp {
                id.clone_into(gpu);
            }
        }
        let first = sensor_catalog().count();
        for i in 0..self.device_sensors.len() {
            let Some((gpu, base)) = self.gpu_sensor(first + i) else {
                continue;
            };
            if gpu != pnp {
                continue;
            }
            if let Some(slot) = self.gpu_sensor_slot(id, base) {
                self.move_gpu_sensor(first + i, slot);
            } else if let DeviceSensor::Gpu(binding) = &mut self.device_sensors[i] {
                id.clone_into(&mut binding.gpu_id);
            }
        }
        self.trim_empty_tail();
    }

    fn move_gpu_sensor(&mut self, old: usize, slot: usize) {
        let already_bound = self.contains(slot);
        for panel in &mut self.panels {
            if already_bound {
                panel.retain(|&sensor| sensor != old);
            } else if let Some(sensor) = panel.iter_mut().find(|sensor| **sensor == old) {
                *sensor = slot;
            }
        }
        if let Some(view) = self.displays.remove(&old)
            && !already_bound
        {
            self.displays.insert(slot, view);
        }
        if let Some(color) = self.colors[old].take() {
            self.colors[slot].get_or_insert(color);
        }
        if let Some(alias) = self.aliases.remove(&old) {
            self.aliases.entry(slot).or_insert(alias);
        }
    }

    pub(super) fn sensor_unit(&self, slot: usize) -> Option<&'static str> {
        if let Some((_, metric)) = self.storage_sensor(slot) {
            return Some(STORAGE_SENSORS[metric].2);
        }
        let base = self.gpu_sensor(slot).map_or(slot, |(_, base)| base);
        sensor_catalog().nth(base).map(|(_, unit)| unit)
    }

    pub(super) fn cpu_metrics(&self) -> CpuMetrics {
        CpuMetrics {
            temperature: self.contains(CPU_TEMPERATURE_INDEX),
            power: self.contains(CPU_POWER_INDEX),
        }
    }

    pub(super) fn update_targets(&mut self, targets: Vec<String>) {
        self.ping_targets = targets;
        for id in CUSTOM_METRICS {
            if let Some(index) = self.panels.iter().position(|panel| panel.contains(&id))
                && !self.supports(index, self.display(index))
            {
                self.displays.remove(&id);
            }
        }
    }

    pub(super) fn active_ping_targets(&self) -> &[String] {
        if CUSTOM_METRICS.iter().any(|&id| self.contains(id)) {
            &self.ping_targets
        } else {
            &[]
        }
    }

    pub(super) fn game_enabled(&self) -> bool {
        [GAME_LATENCY_INDEX, GAME_JITTER, GAME_LOSS]
            .iter()
            .any(|&id| self.contains(id))
    }

    pub(super) fn network_enabled(&self) -> bool {
        self.contains(NETWORK_DOWNLOAD_INDEX) || self.contains(NETWORK_UPLOAD_INDEX)
    }

    pub(super) fn alias(&self, sensor: usize) -> Option<&str> {
        self.aliases.get(&sensor).map(String::as_str)
    }

    pub(super) fn set_alias(&mut self, sensor: usize, value: &str) -> bool {
        let name = value.trim();
        if name.is_empty() {
            return self.aliases.remove(&sensor).is_some();
        }
        if self.sensor_unit(sensor).is_none()
            || self.alias(sensor) == Some(name)
            || name.encode_utf16().count() > MAX_ALIAS
            || name.chars().any(char::is_control)
        {
            return false;
        }
        self.aliases.insert(sensor, name.to_owned());
        true
    }

    pub(super) fn clear_colors(&mut self) -> bool {
        let changed = self.colors.iter().any(Option::is_some);
        self.colors.fill(None);
        changed
    }

    pub(super) fn color(&self, sensor: usize) -> Option<u32> {
        self.colors.get(sensor).copied().flatten()
    }

    pub(super) fn set_color(&mut self, sensor: usize, color: Option<u32>) -> bool {
        let Some(current) = self.colors.get_mut(sensor) else {
            return false;
        };
        if *current == color || color.is_some_and(|color| color > MAX_COLORREF) {
            return false;
        }
        *current = color;
        true
    }

    pub(super) fn toggle(&mut self, sensor: usize, first_slot: usize) {
        if let Some(index) = self.panels.iter().position(|panel| panel.contains(&sensor)) {
            let old = self.displays.remove(&self.panels[index][0]);
            self.panels[index].retain(|&entry| entry != sensor);
            if let Some(view) = old {
                self.set_display(index, view);
            }
            if self.panels[index].is_empty() {
                self.remove_empty_panel(index);
            }
        } else if self.sensor_unit(sensor).is_some() {
            let first_slot = first_slot.min(self.panels.len());
            if let Some(slot) = (first_slot..MAX_SLOTS)
                .chain(0..first_slot)
                .find(|&slot| self.panels.get(slot).is_none_or(Vec::is_empty))
            {
                if let Some(panel) = self.panels.get_mut(slot) {
                    panel.push(sensor);
                } else {
                    self.panels.push(vec![sensor]);
                }
            }
        }
    }

    pub(super) fn move_panel(&mut self, from: usize, to: usize) -> bool {
        if from == to || to >= MAX_SLOTS || self.panels.get(from).is_none_or(Vec::is_empty) {
            return false;
        }
        if to >= self.panels.len() {
            self.panels.resize_with(to + 1, Vec::new);
        }
        self.panels.swap(from, to);
        self.trim_empty_tail();
        true
    }

    fn default_display(&self, slot: usize) -> Display {
        if crate::watch::APP_INDICES.contains(&slot) {
            Display::Ranking
        } else if slot == WHEA_INDEX {
            Display::Counter
        } else if self.sensor_unit(slot) == Some("") {
            Display::State
        } else {
            Display::Graph
        }
    }

    pub(super) fn display(&self, index: usize) -> Display {
        let Some(&first) = self.panels.get(index).and_then(|p| p.first()) else {
            return Display::Graph;
        };
        self.displays
            .get(&first)
            .copied()
            .unwrap_or_else(|| self.default_display(first))
    }

    pub(super) fn supports(&self, index: usize, view: Display) -> bool {
        let Some(panel) = self.panels.get(index).filter(|p| !p.is_empty()) else {
            return false;
        };
        let first = panel[0];
        if panel.len() > 1 {
            return match view {
                Display::Graph => self.mergeable_panel_unit(index).is_some(),
                Display::List => panel.len() <= 3,
                _ => false,
            };
        }
        let default = self.default_display(first);
        if default == Display::Ranking {
            return matches!(view, Display::Ranking | Display::Value);
        }
        if default != Display::Graph {
            return view == default;
        }
        if CUSTOM_METRICS.contains(&first) && self.ping_targets.len() > 1 {
            return matches!(view, Display::Graph | Display::List);
        }
        match view {
            Display::Value | Display::Graph => true,
            Display::Bar => matches!(self.sensor_unit(first), Some("%" | " MiB" | " GiB" | " W")),
            _ => false,
        }
    }

    pub(super) fn set_display(&mut self, index: usize, view: Display) -> bool {
        if !self.supports(index, view) || self.display(index) == view {
            return false;
        }
        let first = self.panels[index][0];
        // A mixed list may start with a state or counter.
        if view == self.default_display(first) {
            self.displays.remove(&first);
        } else {
            self.displays.insert(first, view);
        }
        true
    }

    pub(super) fn can_group(&self, source: usize, target: usize) -> bool {
        let Some((a, b)) = self.panels.get(source).zip(self.panels.get(target)) else {
            return false;
        };
        source != target
            && !a.is_empty()
            && !b.is_empty()
            && a.len() + b.len() <= 3
            && !a.iter().chain(b).any(|id| CUSTOM_METRICS.contains(id))
    }

    pub(super) fn group(&mut self, source: usize, target: usize) -> bool {
        if !self.can_group(source, target) {
            return false;
        }
        self.combine(source, target, Display::List)
    }

    pub(super) fn can_merge(&self, source: usize, target: usize) -> bool {
        source != target
            && self
                .mergeable_panel_unit(source)
                .zip(self.mergeable_panel_unit(target))
                .is_some_and(|(left, right)| left == right)
    }

    pub(super) fn merge(&mut self, source: usize, target: usize) -> bool {
        if !self.can_merge(source, target) {
            return false;
        }
        self.combine(source, target, Display::Graph)
    }

    fn combine(&mut self, source: usize, target: usize, view: Display) -> bool {
        self.displays.remove(&self.panels[source][0]);
        self.displays.remove(&self.panels[target][0]);
        let mut series = std::mem::take(&mut self.panels[source]);
        self.panels[target].append(&mut series);
        self.set_display(target, view);
        self.remove_empty_panel(source);
        true
    }

    pub(super) fn split(&mut self, panel: usize) -> bool {
        let Some(series) = self.panels.get(panel).filter(|series| series.len() > 1) else {
            return false;
        };
        let additional = series.len() - 1;
        if self.panels.iter().all(|panel| !panel.is_empty()) {
            if self.panels.len() + additional > MAX_SLOTS {
                return false;
            }
            let separated = self.panels[panel]
                .split_off(1)
                .into_iter()
                .map(|sensor| vec![sensor]);
            self.panels.splice(panel + 1..panel + 1, separated);
        } else {
            let slots: Vec<_> = (panel + 1..self.panels.len())
                .chain(0..panel)
                .filter(|&index| self.panels[index].is_empty())
                .chain(self.panels.len()..MAX_SLOTS)
                .take(additional)
                .collect();
            if slots.len() != additional {
                return false;
            }
            for (sensor, slot) in self.panels[panel].split_off(1).into_iter().zip(slots) {
                if slot == self.panels.len() {
                    self.panels.push(vec![sensor]);
                } else {
                    self.panels[slot].push(sensor);
                }
            }
        }
        self.displays.remove(&self.panels[panel][0]);
        true
    }

    pub(super) fn reset_selection(&mut self, active: impl IntoIterator<Item = usize>) {
        let mut seen = vec![false; self.colors.len()];
        let panels = active
            .into_iter()
            .filter(|&sensor| mark_new(&mut seen, sensor))
            .take(MAX_SLOTS)
            .map(|sensor| vec![sensor])
            .collect();
        self.reset_panels(panels);
    }

    pub(super) fn reset_panels(&mut self, panels: Vec<Vec<usize>>) {
        self.displays.clear();
        self.panels = panels;
        // Only mixed groups (such as state indicators or app rankings) need a list.
        for index in 0..self.panels.len() {
            if self.panels[index].len() > 1 && !self.supports(index, Display::Graph) {
                self.set_display(index, Display::List);
            }
        }
    }

    fn remove_empty_panel(&mut self, index: usize) {
        let has_other_empty = self
            .panels
            .iter()
            .enumerate()
            .any(|(slot, panel)| slot != index && panel.is_empty());
        if has_other_empty {
            self.trim_empty_tail();
        } else {
            self.panels.remove(index);
        }
    }

    fn trim_empty_tail(&mut self) {
        while self.panels.last().is_some_and(Vec::is_empty) {
            self.panels.pop();
        }
    }

    fn mergeable_panel_unit(&self, index: usize) -> Option<&'static str> {
        let sensor = *self.panels.get(index)?.first()?;
        let unit = self.sensor_unit(sensor)?;
        self.panels[index]
            .iter()
            .all(|&id| {
                !CUSTOM_METRICS.contains(&id)
                    && self.default_display(id) == Display::Graph
                    && self.sensor_unit(id) == Some(unit)
            })
            .then_some(unit)
    }

    fn encode(&self) -> String {
        let catalog: Vec<_> = sensor_catalog().collect();
        let theme = match self.appearance.theme {
            Theme::Dark => "dark",
            Theme::Light => "light",
        };
        let mut text = format!(
            "{VERSION}\ncolumns={}\nrows={}\nperiod={}\nrefresh_ms={}\nfps_ceiling={}\ntheme={theme}\nopacity={}\n",
            self.columns,
            self.rows,
            self.history_window().as_secs(),
            self.refresh_ms,
            self.fps_ceiling,
            self.appearance.opacity,
        );
        if self.always_on_top {
            text.push_str("always_on_top=true\n");
        }
        if self.run_as_admin {
            text.push_str("run_as_admin=true\n");
        }
        if let Some([left, top, right, bottom]) = self.window_bounds {
            let _ = writeln!(text, "window={left},{top},{right},{bottom}");
        }
        for gpu in self.gpu_ids.iter().filter(|id| is_persistent_gpu_id(id)) {
            let _ = writeln!(text, "gpu={}", hex::encode(gpu));
        }
        if let Some(id) = self.network_interface {
            let _ = writeln!(text, "network_interface={id:032x}");
        }
        for target in &self.ping_targets {
            let _ = writeln!(text, "ping_target={target}");
        }
        for panel in &self.panels {
            let keys: Vec<_> = panel
                .iter()
                .filter_map(|&sensor| self.encode_sensor_key(sensor, &catalog))
                .collect();
            if let Some(view) = panel.first().and_then(|id| self.displays.get(id)) {
                let _ = writeln!(
                    text,
                    "view={}",
                    match view {
                        Display::Value => "value",
                        Display::Bar => "bar",
                        Display::List => "list",
                        _ => "graph",
                    }
                );
            }
            let _ = writeln!(text, "panel={}", keys.join(","));
        }
        for (&sensor, name) in &self.aliases {
            if let Some(key) = self.encode_sensor_key(sensor, &catalog) {
                let _ = writeln!(text, "alias.{key}={name}");
            }
        }
        for (sensor, &color) in self.colors.iter().enumerate() {
            if let Some(color) = color
                && let Some(key) = self.encode_sensor_key(sensor, &catalog)
            {
                let rgb = swap_red_blue(color);
                let _ = writeln!(text, "color.{key}=#{rgb:06X}");
            }
        }
        text
    }

    fn encode_sensor_key(&self, slot: usize, catalog: &[(&str, &str)]) -> Option<String> {
        if let Some(&(key, _)) = catalog.get(slot) {
            return Some(key.to_owned());
        }
        match self.device_sensor(slot)? {
            DeviceSensor::Gpu(binding) => binding.persistent.then(|| {
                format!(
                    "{}@{}",
                    catalog[binding.base].0,
                    hex::encode(&binding.gpu_id)
                )
            }),
            DeviceSensor::Storage { id, metric } => {
                Some(format!("{}@{id}", STORAGE_SENSORS[*metric].0))
            }
        }
    }

    fn decode_sensor_key(&mut self, key: &str, catalog: &[(&str, &str)]) -> Option<usize> {
        let (key, device_id) = key
            .split_once('@')
            .map_or((key, None), |(key, id)| (key, Some(id)));
        if let Some(metric) = STORAGE_SENSORS.iter().position(|&(id, _, _)| id == key) {
            let id = device_id.filter(|id| storage::valid_id(id))?;
            if self.device_sensors.len() >= MAX_STORAGE_BINDINGS
                && self
                    .device_sensors
                    .iter()
                    .filter(|binding| matches!(binding, DeviceSensor::Storage { .. }))
                    .count()
                    >= MAX_STORAGE_BINDINGS
            {
                return self.storage_sensor_slot(id, metric);
            }
            return Some(self.register_storage_sensor(id, metric));
        }
        let base = catalog.iter().position(|(id, _)| *id == key)?;
        let Some(gpu) = device_id else {
            return Some(base);
        };
        if base >= CPU_USAGE_INDEX {
            return None;
        }
        let gpu = decode_persistent_gpu_id(gpu)?;
        if self.device_sensors.len() >= MAX_GPU_BINDINGS
            && self
                .device_sensors
                .iter()
                .filter(|binding| matches!(binding, DeviceSensor::Gpu(_)))
                .count()
                >= MAX_GPU_BINDINGS
        {
            return self.gpu_sensor_slot(&gpu, base);
        }
        Some(self.register_gpu_sensor(&gpu, true, base))
    }

    fn decode(text: &str) -> Option<Self> {
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return None;
        }
        let mut lines = text.trim_start_matches('\u{feff}').lines();
        if lines.next()?.trim() != VERSION {
            return None;
        }
        let catalog: Vec<_> = sensor_catalog().collect();
        let mut seen = HashSet::new();
        let mut board = Self::new([]);
        let mut has_panel_entries = false;
        let mut requested = None;
        for (key, value) in lines.filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "columns" => board.columns = bounded(value, MAX_COLUMNS).unwrap_or(board.columns),
                "rows" => board.rows = bounded(value, MAX_ROWS).unwrap_or(board.rows),
                "period" => {
                    if let Ok(seconds) = value.parse::<u64>()
                        && let Some(index) =
                            PERIODS.iter().position(|&(period, _)| period == seconds)
                    {
                        board.period = index;
                    }
                }
                "refresh_ms" => {
                    if let Ok(refresh_ms) = value.parse()
                        && GUI_INTERVALS_MS.contains(&refresh_ms)
                    {
                        board.refresh_ms = refresh_ms;
                    }
                }
                "fps_ceiling" => {
                    if let Ok(ceiling) = value.parse() {
                        board.fps_ceiling = ceiling;
                    }
                }
                "theme" => match value {
                    "dark" => board.appearance.theme = Theme::Dark,
                    "light" => board.appearance.theme = Theme::Light,
                    _ => {}
                },
                "opacity" => {
                    if let Ok(opacity @ 0..=100) = value.parse() {
                        board.appearance.opacity = opacity;
                    }
                }
                "always_on_top" => {
                    if let Ok(enabled) = value.parse() {
                        board.always_on_top = enabled;
                    }
                }
                "run_as_admin" => {
                    if let Ok(enabled) = value.parse() {
                        board.run_as_admin = enabled;
                    }
                }
                "window" => {
                    if let Some(bounds) = parse_window_bounds(value) {
                        board.window_bounds = Some(bounds);
                    }
                }
                "gpu" => {
                    if board.gpu_ids.len() < MAX_SLOTS
                        && let Some(gpu) = decode_persistent_gpu_id(value)
                        && !board.gpu_ids.contains(&gpu)
                    {
                        board.gpu_ids.push(gpu);
                    }
                }
                "network_interface" => {
                    if value.len() == 32
                        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && let Ok(id) = u128::from_str_radix(value, 16)
                        && id != 0
                    {
                        board.network_interface = Some(id);
                    }
                }
                "ping_target" => {
                    if board.ping_targets.len() < MAX_TARGETS
                        && let Some(target) = normalize_target(value)
                        && !board.ping_targets.contains(&target)
                    {
                        board.ping_targets.push(target);
                    }
                }
                "view" => {
                    requested = match value {
                        "list" => Some(Display::List),
                        "value" => Some(Display::Value),
                        "bar" => Some(Display::Bar),
                        _ => None,
                    }
                }
                "panel" => {
                    let view = requested.take();
                    if board.panels.len() >= MAX_SLOTS {
                        continue;
                    }
                    has_panel_entries |= !value.is_empty();
                    let first = board.panels.len();
                    for key in value.split(',').map(str::trim) {
                        let Some(sensor) = board.decode_sensor_key(key, &catalog) else {
                            continue;
                        };
                        if !seen.insert(sensor) {
                            continue;
                        }
                        let unit = board.sensor_unit(sensor);
                        // Registros editados com unidades distintas viram painéis separados.
                        if let Some(offset) = board.panels[first..].iter().position(|panel| {
                            !CUSTOM_METRICS.contains(&sensor)
                                && !CUSTOM_METRICS.contains(&panel[0])
                                && if view == Some(Display::List) {
                                    panel.len() < 3
                                } else {
                                    board.default_display(sensor) == Display::Graph
                                        && board.default_display(panel[0]) == Display::Graph
                                        && board.sensor_unit(panel[0]) == unit
                                }
                        }) {
                            board.panels[first + offset].push(sensor);
                        } else if board.panels.len() < MAX_SLOTS {
                            board.panels.push(vec![sensor]);
                        }
                    }
                    if let Some(mode) = view {
                        for index in first..board.panels.len() {
                            board.set_display(index, mode);
                        }
                    }
                    if board.panels.len() == first {
                        board.panels.push(Vec::new());
                    }
                }
                key => {
                    if let Some(key) = key.strip_prefix("color.")
                        && let Some(color) = parse_color(value)
                        && let Some(sensor) = board.decode_sensor_key(key, &catalog)
                    {
                        board.set_color(sensor, Some(color));
                    } else if let Some(key) = key.strip_prefix("alias.")
                        && let Some(sensor) = board.decode_sensor_key(key, &catalog)
                    {
                        board.set_alias(sensor, value);
                    }
                }
            }
        }
        board.trim_empty_tail();
        (!has_panel_entries || !board.panels.is_empty()).then_some(board)
    }
}

fn is_persistent_gpu_id(id: &str) -> bool {
    id.len() <= MAX_MONITOR_ID_BYTES
        && !id.chars().any(char::is_control)
        && id
            .strip_prefix("nvidia:")
            .or_else(|| id.strip_prefix("radeon:"))
            .or_else(|| id.strip_prefix("intel:"))
            .is_some_and(|value| !value.is_empty())
}

fn decode_persistent_gpu_id(value: &str) -> Option<String> {
    decode_device_id(value).filter(|id| is_persistent_gpu_id(id))
}

fn decode_device_id(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > 2 * MAX_MONITOR_ID_BYTES {
        return None;
    }
    let monitor = String::from_utf8(hex::decode(value).ok()?).ok()?;
    (!monitor.chars().any(char::is_control)).then_some(monitor)
}

fn parse_window_bounds(value: &str) -> Option<[i32; 4]> {
    let mut parts = value.split(',');
    let mut bounds = [0_i32; 4];
    for edge in &mut bounds {
        *edge = parts.next()?.trim().parse().ok()?;
    }
    let [left, top, right, bottom] = bounds;
    (parts.next().is_none() && right.checked_sub(left)? > 0 && bottom.checked_sub(top)? > 0)
        .then_some(bounds)
}

fn parse_color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok().map(swap_red_blue)
}

// COLORREF usa 0x00BBGGRR. O arquivo de configuração usa #RRGGBB.
fn swap_red_blue(color: u32) -> u32 {
    let [first, green, third, _] = color.to_le_bytes();
    u32::from_le_bytes([third, green, first, 0])
}

fn mark_new(seen: &mut [bool], sensor: usize) -> bool {
    seen.get_mut(sensor)
        .is_some_and(|selected| !std::mem::replace(selected, true))
}

fn bounded(text: &str, max: usize) -> Option<usize> {
    text.parse().ok().filter(|value| (1..=max).contains(value))
}

pub(super) fn config_path() -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    root.is_absolute().then(|| {
        let mut base = root.join("ARGOS");
        if !env!("CARGO_PKG_VERSION_PRE").is_empty() {
            base.push("Preview");
        }
        base.join(DASHBOARD_CONFIG)
    })
}

fn read_config(file: File, max_bytes: u64) -> Option<String> {
    let mut text = String::new();
    file.take(max_bytes + 1).read_to_string(&mut text).ok()?;
    Some(text)
}

pub(super) fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("diretório de configuração indisponível"))?;
    fs::create_dir_all(directory)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_extension(format!("{}.{now}.{serial}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_rankings_survive_save_group_and_split_without_becoming_curves() {
        use crate::watch::APP_INDICES;
        let mut board = Board::new(APP_INDICES);
        for i in 0..6 {
            assert_eq!(board.display(i), Display::Ranking);
            assert!(!board.supports(i, Display::Graph));
            assert!(!board.supports(i, Display::Bar));
        }
        assert!(board.set_alias(APP_INDICES.start, "Mais RAM"));
        assert!(board.set_display(0, Display::Value));
        assert!(board.set_color(APP_INDICES.start, Some(0x123456)));
        assert!(!board.can_merge(2, 3));
        assert!(board.group(5, 4));
        let mut restored = Board::decode(&board.encode()).unwrap();
        assert_eq!(restored, board);
        assert_eq!(restored.display(4), Display::List);
        assert!(restored.split(4));
        assert_eq!(restored.display(4), Display::Ranking);
        assert_eq!(restored.display(5), Display::Ranking);
        assert_eq!(restored.display(0), Display::Value);
    }

    #[test]
    fn ten_by_ten_round_trips_the_last_cell_and_hidden_sensor_names() {
        let mut board = Board::new([CPU_USAGE_INDEX, RAM_USED_INDEX]);
        board.columns = 10;
        board.rows = 10;
        assert!(board.set_alias(CPU_USAGE_INDEX, "  Uso = núcleos & threads  "));
        assert!(board.set_alias(RAM_USED_INDEX, "Memória disponível"));
        assert!(board.move_panel(0, 99));
        board.toggle(RAM_USED_INDEX, 0);
        let mut next = Board::decode(&board.encode()).unwrap();
        assert_eq!((next.columns, next.rows, next.panels.len()), (10, 10, 100));
        assert_eq!(next.panels[99], [CPU_USAGE_INDEX]);
        assert_eq!(next.alias(CPU_USAGE_INDEX), Some("Uso = núcleos & threads"));
        assert_eq!(next.alias(RAM_USED_INDEX), Some("Memória disponível"));
        assert!(!next.set_alias(RAM_USED_INDEX, "a\nrows=1"));
        assert!(!next.set_alias(CPU_USAGE_INDEX, &"x".repeat(MAX_ALIAS + 1)));
        assert!(next.set_alias(CPU_USAGE_INDEX, "   "));
        assert_eq!(
            Board::decode(&next.encode())
                .unwrap()
                .alias(CPU_USAGE_INDEX),
            None
        );
    }

    #[test]
    fn device_names_follow_the_sensor_on_two_gpus_and_two_disks() {
        let mut b = Board::new([]);
        let first = b.register_gpu_sensor("nvidia:GPU-123", true, 0);
        let second = b.register_gpu_sensor("radeon:pci:01:00.0", true, 0);
        let c = b.register_storage_sensor("11111111-1111-1111-1111-111111111111", 0);
        let d = b.register_storage_sensor("22222222-2222-2222-2222-222222222222", 0);
        for (id, name) in [
            (d, "Jogos"),
            (second, "Integrada"),
            (c, "Sistema"),
            (first, "Dedicada"),
        ] {
            b.toggle(id, 0);
            assert!(b.set_alias(id, name));
        }
        assert!(b.merge(3, 1));
        let restored = Board::decode(&b.encode()).unwrap();
        let names = restored
            .panels
            .iter()
            .flatten()
            .map(|&id| restored.alias(id).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Jogos", "Integrada", "Dedicada", "Sistema"]);
    }

    #[test]
    fn gpu_history_follows_configured_curves_across_pages_and_devices() {
        let mut board = Board::new([0, 2, CPU_USAGE_INDEX]);
        let bound = board.register_gpu_sensor("gpu-test", false, 3);
        board.panels.push(vec![bound, 2]);
        assert_eq!(board.gpu_history_mask(), 0b1101);
        board.panels = vec![vec![CPU_USAGE_INDEX], vec![bound]];
        assert_eq!(board.gpu_history_mask(), 0b1000);
        board.panels.clear();
        assert_eq!(board.gpu_history_mask(), 0);
    }

    #[test]
    fn initial_dashboard_has_four_requested_sensors_on_one_row() {
        let board = Board::new(INITIAL_SENSORS);
        let keys: Vec<_> = board
            .panels
            .iter()
            .map(|panel| sensor_catalog().nth(panel[0]).unwrap().0)
            .collect();
        assert_eq!((board.columns, board.rows), (4, 1));
        assert_eq!(
            keys,
            ["cpu-usage", "cpu-temperature", "ram-used", "present-fps"]
        );
    }

    #[test]
    fn recovery_maps_devices_preserves_extra_views_and_can_be_reverted() {
        const VOLUME: &str = "11111111-1111-1111-1111-111111111111";
        let mut stable = Board::new([CPU_USAGE_INDEX]);
        let gpu = stable.register_gpu_sensor("nvidia:test", true, 0);
        let disk = stable.register_storage_sensor(VOLUME, 0);
        stable.toggle(gpu, 0);
        stable.toggle(disk, 0);
        stable.set_color(gpu, Some(0x123456));
        let mut current = Board::new([WHEA_INDEX, CPU_USAGE_INDEX]);
        let current_disk = current.register_storage_sensor(VOLUME, 0);
        let current_gpu = current.register_gpu_sensor("nvidia:test", true, 0);
        current.toggle(current_disk, 0);
        current.appearance.opacity = 70;
        current.columns = 5;
        let mut recovered = current.recovered_layout(&stable).unwrap();
        assert_eq!(
            recovered.panels,
            [
                vec![CPU_USAGE_INDEX],
                vec![current_gpu],
                vec![current_disk],
                vec![WHEA_INDEX]
            ]
        );
        assert_eq!(recovered.color(current_gpu), Some(0x123456));
        assert_eq!(recovered.display(3), Display::Counter);
        assert_eq!(recovered.columns, 5);
        assert_eq!(recovered.appearance.opacity, 70);
        assert_eq!(recovered.recovered_layout(&stable), Some(recovered.clone()));
        recovered.restore_edit(current.clone());
        assert_eq!(recovered, current);
        stable.panels.resize(MAX_SLOTS, Vec::new());
        assert!(current.recovered_layout(&stable).is_none());
    }

    #[test]
    fn manually_selected_sensors_reopen_in_mixed_panels() {
        use crate::watch::{BUSIEST_INDEX, GAME_JITTER, GAME_LOSS};
        let mut board = Board::new([CPU_USAGE_INDEX, BUSIEST_INDEX, GAME_JITTER, GAME_LOSS]);
        assert!(board.set_display(1, Display::Bar));
        assert!(board.group(3, 2));
        assert_eq!(board.panels[0], [CPU_USAGE_INDEX]);
        assert!(board.game_enabled());
        assert_eq!(board.display(2), Display::List);
        assert_eq!(Board::decode(&board.encode()), Some(board));
    }

    #[test]
    fn mixed_views_move_persist_split_and_keep_device_identity() {
        let mut board = Board::new([WHEA_INDEX, CPU_USAGE_INDEX, FRAME_SENSOR_START, 0]);
        assert_eq!(board.display(0), Display::Counter);
        assert!(!board.set_display(0, Display::Graph));
        assert!(board.set_display(1, Display::Bar));
        assert!(board.set_display(2, Display::Value));
        assert!(board.move_panel(2, 3));
        assert_eq!(board.display(3), Display::Value);
        assert_eq!(Board::decode(&board.encode()), Some(board));
        let mut board = Board::new([WHEA_INDEX, CPU_USAGE_INDEX, FRAME_SENSOR_START, 0]);
        assert!(board.group(1, 0));
        assert!(board.group(1, 0));
        assert!(!board.group(1, 0));
        assert!(!board.supports(0, Display::Graph));
        let mut restored = Board::decode(&board.encode()).unwrap();
        assert_eq!(restored, board);
        restored.toggle(WHEA_INDEX, 0);
        assert_eq!(restored.display(0), Display::List);
        assert!(restored.split(0));
        assert_eq!(restored.display(0), Display::Graph);
        assert!(restored.set_display(2, Display::Value));
        restored.bind_legacy_gpu("nvidia:test");
        assert_eq!(restored.display(2), Display::Value);
        assert_eq!(Board::decode(&restored.encode()), Some(restored));
    }

    #[test]
    fn merges_compatible_panels_in_place_and_splits_the_result() {
        let fp32 = sensor_catalog()
            .position(|(key, _)| key == "gpm-fp32")
            .unwrap();
        let mut board = Board::new([5, 0, 6, fp32, 1]);
        assert!(!board.merge(0, 1));
        assert!(!board.merge(2, 2));
        assert!(board.merge(0, 2));
        assert!(board.merge(2, 1));
        assert_eq!(board.panels, [vec![0], vec![6, 5, fp32], vec![1]]);
        assert!(board.split(1));
        assert_eq!(
            board.panels,
            [vec![0], vec![6], vec![5], vec![fp32], vec![1]]
        );
        assert!(!board.split(1));
    }

    #[test]
    fn configuration_round_trip_preserves_dimensions_period_and_series() {
        let mut board = Board::new([0, 5, 6, 11, 16]);
        board.columns = 4;
        board.rows = 3;
        board.period = 3;
        assert!(board.merge(2, 1));
        assert_eq!(Board::decode(&board.encode()), Some(board));
        let empty = Board::new([]);
        assert_eq!(Board::decode(&empty.encode()), Some(empty));
    }

    #[test]
    fn custom_ping_destinations_round_trip_in_their_own_panel() {
        let legacy = Board::new(INITIAL_SENSORS).encode();
        assert!(Board::decode(&legacy).unwrap().ping_targets.is_empty());

        let catalog: Vec<_> = sensor_catalog().collect();
        let ping = crate::watch::GAME_LATENCY_INDEX;
        let ping_key = catalog[ping].0;
        let custom_key = catalog[CUSTOM_PING_INDEX].0;
        let text = format!("{VERSION}\npanel={ping_key},{custom_key}\n")
            + concat!(
                "ping_target=EXAMPLE.COM\nping_target=example.com\n",
                "ping_target=https://example.com\nping_target=FE80::1%12\n",
                "ping_target=2001:DB8::0001\nping_target=192.0.2.1\n",
                "ping_target=192.0.2.2\n"
            );
        let mut board = Board::decode(&text).unwrap();
        assert_eq!(board.panels, [vec![ping], vec![CUSTOM_PING_INDEX]]);
        assert!(!board.can_merge(0, 1));
        assert!(!board.can_merge(1, 0));
        assert_eq!(
            board.active_ping_targets(),
            ["example.com", "fe80::1%12", "2001:db8::1", "192.0.2.1"]
        );
        assert_eq!(Board::decode(&board.encode()).as_ref(), Some(&board));
        board.toggle(CUSTOM_PING_INDEX, 0);
        assert!(board.active_ping_targets().is_empty());
        assert_eq!(board.ping_targets.len(), MAX_TARGETS);
    }

    #[test]
    fn network_interface_and_graph_selection_survive_a_configuration_round_trip() {
        let mut board = Board::new(INITIAL_SENSORS);
        assert_eq!(
            Board::decode(&board.encode()).unwrap().network_interface,
            None
        );
        assert!(!board.network_enabled());

        board.network_interface = Some(0x0123456789abcdef0123456789abcdef);
        board.toggle(NETWORK_UPLOAD_INDEX, 0);
        let restored = Board::decode(&board.encode()).unwrap();
        assert_eq!(restored, board);
        assert!(restored.network_enabled());
        assert!(!restored.contains(NETWORK_DOWNLOAD_INDEX));

        let invalid = format!("{VERSION}\nnetwork_interface=invalid\n");
        assert_eq!(Board::decode(&invalid).unwrap().network_interface, None);
    }

    #[test]
    fn window_bounds_are_optional_and_support_negative_monitor_coordinates() {
        let mut board = Board::new([0]);
        let legacy = board.encode();
        assert_eq!(Board::decode(&legacy).unwrap().window_bounds, None);

        board.window_bounds = Some([-1366, -60, -566, 260]);
        assert_eq!(Board::decode(&board.encode()), Some(board));
        for invalid in ["1,2,3", "1,2,3,4,5", "1,2,0,4", "-2147483648,1,1,2"] {
            let text = format!("{legacy}window={invalid}\n");
            assert_eq!(Board::decode(&text).unwrap().window_bounds, None);
        }
    }

    #[test]
    fn intel_and_power_sensors_persist_by_identity_and_key() {
        use crate::watch::{BATTERY_INDICES, CHARGER_INDICES};
        let mut board = Board::new([]);
        let id = r"intel:pnp:PCI\VEN_8086&DEV_56A0\3&ABC&0&01";
        board.gpu_ids = vec![id.into()];
        let intel = board.register_gpu_sensor(id, true, 5);
        board.toggle(intel, 0);
        board.toggle(BATTERY_INDICES.start + 3, 0);
        board.toggle(CHARGER_INDICES.start + 3, 0);
        let encoded = board.encode();
        assert!(encoded.contains("battery-power") && encoded.contains("charger-power"));
        let restored = Board::decode(&encoded).unwrap();
        assert_eq!(restored.gpu_ids, [id]);
        assert_eq!(restored.gpu_sensor(restored.panels[0][0]), Some((id, 5)));
        assert_eq!(restored, board);
    }

    #[test]
    fn saves_gpu_identity_without_changing_the_sensor_selection() {
        let mut board = Board::new(INITIAL_SENSORS);
        assert!(Board::decode(&board.encode()).unwrap().gpu_ids.is_empty());
        let radeon = r"radeon:pnp:PCI\VEN_1002&DEV_15BF\3&ABC&0&01";
        let legacy = format!("{}gpu={}\n", board.encode(), hex::encode(radeon));
        assert_eq!(Board::decode(&legacy).unwrap().gpu_ids, [radeon]);
        board.gpu_ids = vec![radeon.into(), "nvidia:GPU-123".into()];
        assert_eq!(Board::decode(&board.encode()).unwrap(), board);
        let invalid = format!(
            "{}gpu=666f6f\ngpu={}\n",
            board.encode(),
            hex::encode(radeon)
        );
        assert_eq!(Board::decode(&invalid).unwrap(), board);
    }

    #[test]
    fn gpu_identity_upgrade_preserves_the_layout_and_previous_customizations() {
        let mut board = Board::new([]);
        let pnp = r"nvidia:pnp:PCI\VEN_10DE&DEV_1234\A";
        let id = "nvidia:GPU-123";
        board.gpu_ids.push(pnp.to_owned());
        let saved = board.register_gpu_sensor(id, true, 1);
        assert!(board.set_alias(saved, "Temperatura RTX"));
        let a = board.register_gpu_sensor(pnp, true, 0);
        let b = board.register_gpu_sensor(pnp, true, 1);
        board.toggle(a, 0);
        board.toggle(b, 0);
        assert!(board.set_color(a, Some(0x0012_3456)));
        board.bind_gpu_identity(pnp, id);
        board.bind_gpu_identity(pnp, id);
        assert_eq!(board.gpu_ids, [id]);
        assert_eq!(board.gpu_sensor(a), Some((id, 0)));
        assert_eq!(board.color(a), Some(0x0012_3456));
        assert!(board.contains(saved) && !board.contains(b));
        let saved = Board::decode(&board.encode()).unwrap();
        let b = saved.gpu_sensor_slot(id, 1).unwrap();
        assert_eq!(saved.alias(b), Some("Temperatura RTX"));
        assert!(saved.contains(b));
    }

    #[test]
    fn same_sensor_on_two_gpus_keeps_independent_series_and_colors() {
        let mut board = Board::new([]);
        let nvidia = board.register_gpu_sensor("nvidia:GPU-123", true, 0);
        let radeon = board.register_gpu_sensor("radeon:pci:01:00.0", true, 0);
        assert_ne!(nvidia, radeon);
        assert_eq!(board.register_gpu_sensor("nvidia:GPU-123", true, 0), nvidia);
        board.toggle(nvidia, 0);
        board.toggle(radeon, 0);
        assert!(board.merge(1, 0));
        assert!(board.set_color(nvidia, Some(0x0012_3456)));
        assert!(board.set_color(radeon, Some(0x00ab_cdef)));

        let reopened = Board::decode(&board.encode()).unwrap();
        let [nvidia, radeon] = reopened.panels[0].as_slice() else {
            panic!("as duas GPUs devem permanecer no painel");
        };
        assert_eq!(reopened.gpu_sensor(*nvidia), Some(("nvidia:GPU-123", 0)));
        assert_eq!(
            reopened.gpu_sensor(*radeon),
            Some(("radeon:pci:01:00.0", 0))
        );
        assert_eq!(reopened.color(*nvidia), Some(0x0012_3456));
        assert_eq!(reopened.color(*radeon), Some(0x00ab_cdef));
    }

    #[test]
    fn storage_charts_keep_independent_metrics_and_colors_per_volume() {
        const FIRST: &str = "11111111-1111-1111-1111-111111111111";
        const SECOND: &str = "22222222-2222-2222-2222-222222222222";
        let mut board = Board::new([]);
        let first_read = board.register_storage_sensor(FIRST, 0);
        let second_read = board.register_storage_sensor(SECOND, 0);
        let second_write = board.register_storage_sensor(SECOND, 1);
        let first_space = board.register_storage_sensor(FIRST, 3);
        let second_activity = board.register_storage_sensor(SECOND, 2);
        assert_ne!(first_read, second_read);
        for slot in [second_read, first_read, first_space, second_activity] {
            board.toggle(slot, 0);
        }
        assert!(board.merge(1, 0));
        assert!(!board.merge(1, 0));
        assert!(board.set_color(first_read, Some(0x0012_3456)));
        assert!(board.set_color(second_read, Some(0x00ab_cdef)));
        assert!(board.set_color(second_write, Some(0x0011_2233)));

        let encoded = board.encode();
        let malformed = format!("{encoded}panel=storage-read@invalid,storage-read\n");
        let reopened = Board::decode(&malformed).unwrap();
        assert_eq!(
            reopened.storage_selection(),
            [(FIRST.into(), 0b1001), (SECOND.into(), 0b0101)]
        );
        assert_eq!(reopened.panels.len(), 3);
        let [second_read, first_read] = reopened.panels[0].as_slice() else {
            panic!("as duas curvas de leitura devem permanecer no painel");
        };
        assert_eq!(reopened.storage_sensor(*first_read), Some((FIRST, 0)));
        assert_eq!(reopened.storage_sensor(*second_read), Some((SECOND, 0)));
        assert_eq!(reopened.color(*first_read), Some(0x0012_3456));
        assert_eq!(reopened.color(*second_read), Some(0x00ab_cdef));
        let second_write = reopened.storage_sensor_slot(SECOND, 1).unwrap();
        assert!(!reopened.contains(second_write));
        assert_eq!(reopened.color(second_write), Some(0x0011_2233));
    }

    #[test]
    fn binds_legacy_gpu_charts_and_colors_to_the_persistent_device() {
        let mut board = Board::new([0, CPU_USAGE_INDEX]);
        assert!(board.set_color(0, Some(0x0012_3456)));
        assert!(board.set_color(1, Some(0x0065_4321)));
        assert!(!board.bind_legacy_gpu("nvidia-session:0"));
        assert!(board.bind_legacy_gpu("nvidia:GPU-123"));
        assert!(!board.bind_legacy_gpu("radeon:pci:01:00.0"));
        assert_eq!(board.panels[1], [CPU_USAGE_INDEX]);
        assert_eq!(
            board.gpu_sensor(board.panels[0][0]),
            Some(("nvidia:GPU-123", 0))
        );
        assert_eq!(board.color(board.panels[0][0]), Some(0x0012_3456));
        assert_eq!(board.color(0), None);
        let other = board.register_gpu_sensor("nvidia:GPU-123", true, 1);
        assert_eq!(board.color(other), Some(0x0065_4321));
        assert_eq!(Board::decode(&board.encode()), Some(board));
    }

    #[test]
    fn session_gpu_bindings_are_never_loaded_or_saved() {
        let mut board = Board::new([CPU_USAGE_INDEX]);
        let session_id = "radeon-session:0";
        board.gpu_ids.push(session_id.to_owned());
        let sensor = board.register_gpu_sensor(session_id, false, 0);
        board.toggle(sensor, 0);
        assert!(board.set_color(sensor, Some(0)));
        assert!(board.move_panel(1, 0));

        let encoded = board.encode();
        assert!(!encoded.contains('@'));
        assert!(!encoded.contains("gpu="));
        let session = hex::encode(session_id);
        let persistent = hex::encode("nvidia:GPU-123");
        let temperature = sensor_catalog().next().unwrap().0;
        let malformed = format!(
            "{encoded}gpu={session}\npanel={temperature}@{session},cpu-usage@{persistent}\n"
        );
        let reopened = Board::decode(&malformed).unwrap();
        assert!(reopened.gpu_ids.is_empty());
        assert_eq!(reopened.panels, [vec![], vec![CPU_USAGE_INDEX]]);
        assert!(reopened.device_sensors.is_empty());
    }

    #[test]
    fn dropdown_settings_preserve_monitor_position_width_and_hotkey() {
        let mut board = Board::new(INITIAL_SENSORS);
        let dashboard = board.encode();
        board.dropdown = DropdownSettings {
            enabled: true,
            monitor: Some(r"\\?\DISPLAY#ARGOS#5&abc&0&UID17#{e6f07b5f}".into()),
            alignment: 0,
            width: 100,
            dwell_ms: 750,
            hotkey: DropdownHotkey::new(MOD_CONTROL | MOD_SHIFT, u32::from(VK_F8)),
        };
        assert!(board.dropdown.hotkey.is_some());
        assert_eq!(
            DropdownSettings::decode(&board.dropdown.encode()),
            Some(board.dropdown.clone())
        );
        assert_eq!(board.encode(), dashboard);
    }

    #[test]
    fn trigger_range_and_legacy_dwell_are_preserved() {
        let old = DropdownSettings::decode("version=1\nenabled=true\nwidth=75\n").unwrap();
        assert_eq!((old.width, old.dwell_ms), (75, 150));
        for (width, dwell_ms) in [(5, 0), (37, 350), (100, 1000)] {
            let config = DropdownSettings {
                width,
                dwell_ms,
                ..old.clone()
            };
            assert_eq!(DropdownSettings::decode(&config.encode()), Some(config));
        }
        for invalid in ["-1", "1001", "123", "abc"] {
            let source = format!("version=1\ndwell_ms={invalid}\n");
            assert_eq!(DropdownSettings::decode(&source).unwrap().dwell_ms, 150);
        }
    }

    #[test]
    fn legacy_configuration_leaves_dropdown_disabled() {
        let legacy = "version=1\ncolumns=3\nrows=2\npanel=cpu-usage\n";
        let board = Board::decode(legacy).unwrap();
        assert_eq!(board.dropdown, DropdownSettings::default());
        assert_eq!((board.columns, board.rows), (3, 2));
        assert_eq!(board.panels, [vec![CPU_USAGE_INDEX]]);
    }

    #[test]
    fn uses_legacy_dashboard_only_until_the_new_file_exists() {
        let dir = std::env::temp_dir().join(format!("argos-board-test-{}", std::process::id()));
        let path = dir.join(DASHBOARD_CONFIG);
        let legacy_path = dir.join(LEGACY_DASHBOARD_CONFIG);
        let legacy = Board::new([CPU_USAGE_INDEX]);
        let current = Board::new([CPU_TEMPERATURE_INDEX]);
        replace_file(&legacy_path, legacy.encode().as_bytes()).unwrap();
        assert_eq!(Board::load_from(&path), Some(legacy));

        replace_file(&path, current.encode().as_bytes()).unwrap();
        assert_eq!(Board::load_from(&path), Some(current));
        replace_file(&path, b"version=invalid\n").unwrap();
        assert_eq!(Board::load_from(&path), None);
        assert!(legacy_path.is_file());

        fs::remove_file(path).unwrap();
        fs::remove_file(legacy_path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn invalid_dropdown_settings_keep_defaults() {
        let monitor = hex::encode("display\r\nrows=4");
        let text = format!(
            "version=1\nenabled=1\nalignment=101\nwidth=4\n\
             monitor={monitor}\nhotkey={MOD_CONTROL},{VK_F12}\n"
        );
        assert_eq!(
            DropdownSettings::decode(&text),
            Some(DropdownSettings::default())
        );
        assert_eq!(DropdownSettings::decode("version=2\nenabled=true\n"), None);
        for invalid in ["", "f", "gg", "ff", "00"] {
            assert_eq!(decode_device_id(invalid), None);
        }
    }

    #[test]
    fn dropdown_hotkeys_require_supported_keys_and_modifiers() {
        for (modifiers, key) in [
            (0, VK_A),
            (MOD_CONTROL | MOD_NOREPEAT, VK_A),
            (MOD_CONTROL, VK_CONTROL),
            (MOD_CONTROL, VK_F12),
            (MOD_CONTROL | MOD_ALT, VK_DELETE),
            (MOD_CONTROL | MOD_SHIFT, VK_ESCAPE),
            (MOD_ALT | MOD_SHIFT, VK_TAB),
            (MOD_ALT, VK_F4),
            (MOD_WIN, VK_L),
        ] {
            assert_eq!(DropdownHotkey::new(modifiers, u32::from(key)), None);
        }
        assert_eq!(DropdownHotkey::new(MOD_ALT, u32::MAX), None);
        for (modifiers, key) in [
            (MOD_ALT, VK_F8),
            (MOD_CONTROL | MOD_SHIFT, VK_DOWN),
            (MOD_WIN | MOD_SHIFT, VK_OEM_102),
        ] {
            let key = u32::from(key);
            assert_eq!(
                DropdownHotkey::new(modifiers, key),
                Some(DropdownHotkey { modifiers, key })
            );
        }
    }

    #[test]
    fn frame_charts_keep_independent_visibility_after_reopening() {
        let fps = FRAME_SENSOR_START;
        let frametime = fps + 1;
        let cpu_wait = fps + 2;
        let mut board = Board::new([0]);

        for sensor in [fps, frametime, cpu_wait] {
            board.toggle(sensor, 0);
        }
        assert_eq!(
            board.panels,
            [vec![0], vec![fps], vec![frametime], vec![cpu_wait]]
        );

        board.toggle(fps, 0);
        board.toggle(cpu_wait, 0);
        let config = board.encode();
        assert!(config.lines().any(|line| line == "panel=present-frametime"));
        let mut reopened = Board::decode(&config).unwrap();
        assert_eq!(reopened.panels, [vec![0], vec![frametime]]);

        reopened.toggle(frametime, 0);
        assert_eq!(Board::decode(&reopened.encode()), Some(Board::new([0])));
    }

    #[test]
    fn moving_to_an_occupied_slot_swaps_complete_panels() {
        let mut board = Board::new([0, 5, 6, 1]);
        assert!(board.merge(2, 1));
        assert!(board.move_panel(1, 0));
        assert_eq!(board.panels, [vec![5, 6], vec![0], vec![1]]);
        assert!(!board.move_panel(0, 0));
        assert!(!board.move_panel(10, 0));
        assert!(!board.move_panel(1, MAX_SLOTS));
    }

    #[test]
    fn moving_across_pages_keeps_exact_vacant_slots_after_reopening() {
        let mut board = Board::new([0, 5, 6]);
        board.columns = 2;
        board.rows = 2;
        assert!(board.move_panel(0, 8));
        assert!(board.panels[0].is_empty());
        assert_eq!(board.panels[1..3], [vec![5], vec![6]]);
        assert!(board.panels[3..8].iter().all(Vec::is_empty));
        assert_eq!(board.panels[8], [0]);
        assert_eq!(
            board
                .encode()
                .lines()
                .filter(|&line| line == "panel=")
                .count(),
            6
        );
        let mut reopened = Board::decode(&board.encode()).unwrap();
        assert_eq!(reopened, board);
        assert!(!reopened.move_panel(3, 1));
        assert!(reopened.move_panel(8, 0));
        assert_eq!(reopened.panels, [vec![0], vec![5], vec![6]]);
    }

    #[test]
    fn sparse_merge_split_and_toggle_leave_other_occupied_slots_in_place() {
        let fp32 = sensor_catalog()
            .position(|(key, _)| key == "gpm-fp32")
            .unwrap();
        let mut board = Board::new([0, 5, 6, fp32]);
        assert!(board.move_panel(0, MAX_SLOTS - 1));
        assert!(board.merge(1, 3));
        assert!(board.panels[1].is_empty());
        assert_eq!(board.panels[3], [fp32, 5]);
        assert!(board.split(3));
        assert_eq!(board.panels[3], [fp32]);
        assert_eq!(board.panels[4], [5]);
        board.toggle(5, 0);
        assert!(board.panels[4].is_empty());
        board.toggle(5, 0);
        assert!(board.contains(5));
        assert_eq!(board.panels[MAX_SLOTS - 1], [0]);
        assert_eq!(board.panels.len(), MAX_SLOTS);
    }

    #[test]
    fn adding_sensors_fills_vacant_slots_from_the_visible_row() {
        let mut board = Board::new([0, 1, 2, 3]);
        assert!(board.move_panel(1, 8));

        board.toggle(5, 4);
        assert_eq!(board.panels[4], [5]);
        assert!(board.panels[1].is_empty());

        board.toggle(6, 0);
        assert_eq!(board.panels[1], [6]);
        assert_eq!(board.panels[8], [1]);
        assert_eq!(board.panels.len(), 9);
    }

    #[test]
    fn configuration_ignores_records_beyond_the_slot_limit() {
        let mut keys = sensor_catalog().map(|(key, _)| key);
        let first = keys.next().unwrap();
        let overflow = keys.next().unwrap();
        let mut text = format!("{VERSION}\npanel={first}\n");
        text.push_str(&"panel=\n".repeat(MAX_SLOTS - 1));
        let _ = writeln!(text, "panel={overflow}");
        let board = Board::decode(&text).unwrap();
        assert_eq!(board.panels, [vec![0]]);
    }

    #[test]
    fn old_configuration_defaults_to_one_second_and_standard_colors() {
        let key = sensor_catalog().next().unwrap().0;
        let text = format!("{VERSION}\ncolumns=2\nrows=3\nperiod=120\npanel={key}\n");
        let board = Board::decode(&text).unwrap();
        assert_eq!((board.columns, board.rows, board.period), (2, 3, 2));
        assert_eq!(board.panels, [vec![0]]);
        assert_eq!(board.refresh_ms, 1000);
        assert_eq!(board.color(0), None);
    }

    #[test]
    fn fps_ceiling_round_trips_and_defaults_for_legacy_configuration() {
        let mut board = Board::decode("version=1\npanel=present-fps\n").unwrap();
        assert_eq!(board.fps_ceiling.get(), DEFAULT_FPS_CEILING);

        board.fps_ceiling = NonZeroU16::new(144).unwrap();
        let text = board.encode();
        assert!(text.contains("fps_ceiling=144\n"));
        let invalid = format!("{text}fps_ceiling=0\nfps_ceiling=65536\nfps_ceiling=-1\n");
        assert_eq!(Board::decode(&invalid), Some(board));
    }

    #[test]
    fn topmost_is_opt_in_and_survives_reopening_the_dashboard() {
        let mut board = Board::decode("version=1\npanel=cpu-usage\n").unwrap();
        assert!(!board.always_on_top);
        board.always_on_top = true;
        let text = board.encode();
        assert_eq!(Board::decode(&text).as_ref(), Some(&board));
        assert_eq!(
            Board::decode(&format!("{text}always_on_top=invalid\n")).as_ref(),
            Some(&board)
        );
        board.always_on_top = false;
        assert_eq!(Board::decode(&board.encode()), Some(board));
    }

    #[test]
    fn administrator_preference_defaults_off_and_round_trips() {
        let mut board = Board::decode("version=1\npanel=cpu-usage\n").unwrap();
        assert!(!board.run_as_admin);

        board.run_as_admin = true;
        let text = board.encode();
        assert!(text.contains("run_as_admin=true\n"));
        assert_eq!(Board::decode(&text).as_ref(), Some(&board));
        assert_eq!(
            Board::decode(&format!("{text}run_as_admin=invalid\n")).as_ref(),
            Some(&board)
        );

        board.run_as_admin = false;
        assert_eq!(Board::decode(&board.encode()), Some(board));
    }

    #[test]
    fn appearance_round_trips_and_rejects_unknown_values() {
        let legacy = "version=1\npanel=cpu-usage\n";
        let mut board = Board::decode(legacy).unwrap();
        assert_eq!(board.appearance.theme, Theme::Dark);
        assert_eq!(board.appearance.opacity, 100);

        board.appearance.theme = Theme::Light;
        board.appearance.opacity = 75;
        let text = board.encode();
        assert!(text.contains("theme=light\nopacity=75\n"));
        assert_eq!(Board::decode(&text).as_ref(), Some(&board));
        let malformed = format!("{text}theme=unknown\nopacity=101\nopacity=256\n");
        assert_eq!(Board::decode(&malformed), Some(board));
    }

    #[test]
    fn refresh_and_colors_round_trip_and_reject_invalid_values() {
        let mut board = Board::new([0]);
        board.refresh_ms = 200;
        assert!(board.set_color(0, Some(0x0056_3412)));
        assert!(board.set_color(1, Some(0)));
        assert!(!board.set_color(0, Some(0x0056_3412)));
        assert!(!board.set_color(0, Some(0x0156_3412)));
        assert!(!board.set_color(usize::MAX, Some(0)));

        let key = sensor_catalog().next().unwrap().0;
        let text = board.encode();
        assert!(text.contains(&format!("color.{key}=#123456\n")));
        assert!(text.contains("refresh_ms=200\n"));
        let malformed = format!(
            "{text}refresh_ms=123\ncolor.{key}=#+ABCD1\ncolor.{key}=#12345678\ncolor.unknown=#FFFFFF\n"
        );
        assert_eq!(Board::decode(&malformed), Some(board));
    }

    #[test]
    fn custom_color_survives_visibility_changes_and_group_edits() {
        let mut board = Board::new([5, 6]);
        assert!(board.set_color(5, Some(0x00ff_0000)));
        assert!(board.merge(1, 0));
        assert!(board.split(0));
        board.toggle(5, 0);
        board.reset_selection([6, 5]);
        assert_eq!(board.color(5), Some(0x00ff_0000));
        assert!(board.set_color(5, None));
        assert_eq!(board.color(5), None);
    }

    #[test]
    fn invalid_values_and_unknown_sensors_cannot_break_the_layout() {
        let catalog: Vec<_> = sensor_catalog().collect();
        let temperature = catalog[0].0;
        let activity = catalog[5].0;
        let memory_activity = catalog[6].0;
        let text = format!(
            "{VERSION}\ncolumns=0\nrows=999\nperiod=13\npanel={temperature},{activity},unknown,{memory_activity},{activity}\npanel={temperature}\n"
        );
        let board = Board::decode(&text).unwrap();
        assert_eq!((board.columns, board.rows, board.period), (4, 1, 1));
        assert_eq!(board.panels, [vec![0], vec![5, 6]]);
        assert!(Board::decode("version=2\n").is_none());
        assert!(Board::decode("version=1\npanel=unknown\n").is_none());
        assert!(Board::decode(&"x".repeat(MAX_CONFIG_BYTES as usize + 1)).is_none());
    }

    #[test]
    fn toggles_and_reset_keep_each_sensor_visible_at_most_once() {
        let mut board = Board::new([5, 6, 5, usize::MAX]);
        assert!(board.merge(1, 0));
        board.toggle(5, 0);
        assert!(!board.contains(5));
        assert_eq!(board.panels, [vec![6]]);
        board.toggle(5, 0);
        assert!(board.contains(5));
        assert_eq!(board.panels, [vec![6], vec![5]]);
        board.columns = 3;
        board.rows = 4;
        board.period = 0;
        board.reset_selection([11, 11, usize::MAX]);
        assert_eq!((board.columns, board.rows, board.period), (3, 4, 0));
        assert_eq!(board.panels, [vec![11]]);
    }
}
