use std::cell::OnceCell;
use std::collections::HashMap;
use std::io::{self, Write};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use crate::adlx;
use crate::apps::{self, RESOURCES, Ranking};
use crate::cli::{GpuIndex, WatchOptions};
use crate::cpu_sensor::CpuSensor;
use crate::frames::{self, FrameSampler, FrameTarget};
use crate::game_network;
use crate::game_network::custom_ping;
use crate::gpu::{self, GpuInfo, Inventory, Selection, Vendor};
use crate::gpu_video;
use crate::network::{self, Interface};
use crate::nvml::{Device as NvmlDevice, Error as NvmlError, GPM_METRICS, GpmSampler};
use crate::storage;
use crate::storage_worker;
use crate::system::{self, SystemSampler};
use crate::telemetry::{Cadence, History, HistoryWindow};

const MAX_HISTORY_WINDOW: Duration = Duration::from_secs(300);
pub(crate) const GUI_INTERVALS_MS: [u32; 4] = [100, 200, 500, 1000];
const FASTEST_GUI_INTERVAL: Duration = Duration::from_millis(GUI_INTERVALS_MS[0] as u64);
const GPM_MIN_INTERVAL: Duration = Duration::from_millis(101);
const CPU_SENSOR_RETRY: Duration = Duration::from_secs(5);
const CPU_POWER_AXIS_START: f64 = 150.0;
const GAME_LATENCY_AXIS_START: f64 = 100.0;
const NETWORK_INVENTORY_INTERVAL: Duration = Duration::from_secs(5);
const BITS_PER_MEGABIT: f64 = 1_000_000.0;
const SNAPSHOT_INTERVAL: Duration = FASTEST_GUI_INTERVAL;
const BYTES_PER_MIB: f64 = 1_048_576.0;
const BYTES_PER_GIB: f64 = 1_073_741_824.0;
const PERCENT_AXIS: Axis = Axis::Fixed(100.0);
const GPU_SENSORS: [Sensor; 16] = [
    (
        "gpu-temperature",
        "Temperatura da GPU",
        " °C",
        Axis::Fixed(100.0),
    ),
    ("gpu-power", "Potência da GPU", " W", Axis::Power),
    ("vram-used", "VRAM usada", " MiB", Axis::Vram),
    ("vram-total", "VRAM total", " MiB", Axis::Vram),
    ("vram-free", "VRAM livre", " MiB", Axis::Vram),
    ("gpu-activity", "Atividade da GPU", "%", PERCENT_AXIS),
    (
        "gpu-memory-activity",
        "Tempo ativo da VRAM",
        "%",
        PERCENT_AXIS,
    ),
    (
        "gpu-graphics-clock",
        "Clock gráfico da GPU",
        " MHz",
        Axis::GraphicsClock,
    ),
    (
        "gpu-memory-clock",
        "Clock da VRAM",
        " MHz",
        Axis::MemoryClock,
    ),
    ("gpu-nvenc", "Codificação da GPU (NVENC)", "%", PERCENT_AXIS),
    (
        "gpu-nvdec",
        "Decodificação da GPU (NVDEC)",
        "%",
        PERCENT_AXIS,
    ),
    (
        "gpu-shared-memory",
        "RAM compartilhada da GPU",
        " MiB",
        Axis::SharedMemory,
    ),
    (
        "gpu-power-cap",
        "Limite de potência da GPU",
        "",
        Axis::Fixed(1.0),
    ),
    (
        "gpu-thermal-cap",
        "Limite térmico da GPU",
        "",
        Axis::Fixed(1.0),
    ),
    ("gpu-pcie-rx", "PCIe RX", " MiB/s", Axis::Fixed(1.0)),
    ("gpu-pcie-tx", "PCIe TX", " MiB/s", Axis::Fixed(1.0)),
];
const GPU_VIDEO_SENSORS: [Sensor; 3] = [
    (
        "radeon-video-encode",
        "Codificação de vídeo da GPU (Radeon)",
        "%",
        PERCENT_AXIS,
    ),
    (
        "radeon-video-decode",
        "Decodificação de vídeo da GPU (Radeon)",
        "%",
        PERCENT_AXIS,
    ),
    (
        "radeon-video-codec",
        "Uso do motor de vídeo da GPU (Radeon)",
        "%",
        PERCENT_AXIS,
    ),
];
const SYSTEM_SENSORS: [Sensor; 7] = [
    ("cpu-usage", "Uso da CPU", "%", PERCENT_AXIS),
    ("ram-used", "RAM usada", " GiB", Axis::Ram),
    ("ram-total", "RAM total", " GiB", Axis::Ram),
    ("ram-available", "RAM disponível", " GiB", Axis::Ram),
    (
        "cpu-busiest",
        "Núcleo lógico mais ocupado",
        "%",
        PERCENT_AXIS,
    ),
    (
        "cpu-thermal-cap",
        "Limite térmico da CPU (Windows)",
        "",
        Axis::Fixed(1.0),
    ),
    ("whea-events", "Erros WHEA", " eventos", Axis::Fixed(1.0)),
];
const FRAME_SENSORS: [Sensor; frames::SENSOR_COUNT] = [
    (
        "present-fps",
        "FPS do aplicativo",
        " FPS",
        Axis::Fixed(DEFAULT_FPS_CEILING as f64),
    ),
    (
        "present-frametime",
        "Intervalo entre quadros (pico)",
        " ms",
        Axis::Fixed(100.0),
    ),
    (
        "present-cpu-wait",
        "Tempo em Present() (pico)",
        " ms",
        Axis::Fixed(100.0),
    ),
    (
        "present-low",
        "FPS 1% Low (10 s)",
        " FPS",
        Axis::Fixed(DEFAULT_FPS_CEILING as f64),
    ),
    (
        "gpu-busy",
        "GPU Busy (por quadro)",
        " ms",
        Axis::Fixed(100.0),
    ),
];
const CPU_SENSORS: [Sensor; 2] = [
    (
        "cpu-temperature",
        "Temperatura da CPU",
        " °C",
        Axis::Fixed(100.0),
    ),
    (
        "cpu-power",
        "Potência da CPU",
        " W",
        Axis::Fixed(CPU_POWER_AXIS_START),
    ),
];
const GAME_LATENCY_SENSORS: [Sensor; 1] = [(
    "game-server-latency",
    "Ping",
    " ms",
    Axis::Fixed(GAME_LATENCY_AXIS_START),
)];
const CUSTOM_PING_SENSORS: [Sensor; 1] = [(
    "custom-ping",
    "Ping personalizado",
    " ms",
    Axis::Fixed(GAME_LATENCY_AXIS_START),
)];
const NETWORK_SENSORS: [Sensor; 2] = [
    ("network-download", "Download", " Mbps", Axis::Fixed(1.0)),
    ("network-upload", "Upload", " Mbps", Axis::Fixed(1.0)),
];
const GAME_QUALITY: [Sensor; 2] = [
    ("game-jitter", "Jitter do jogo", " ms", Axis::Fixed(10.0)),
    ("game-loss", "Perda ICMP do jogo", "%", PERCENT_AXIS),
];
const CUSTOM_QUALITY: [Sensor; 2] = [
    ("custom-jitter", "Jitter ICMP", " ms", Axis::Fixed(10.0)),
    ("custom-loss", "Perda ICMP", "%", PERCENT_AXIS),
];
const APP_SENSORS: [Sensor; RESOURCES.len()] = [
    ("apps-ram", "RAM por app", " MiB", Axis::SharedMemory),
    ("apps-vram", "VRAM por app", " MiB", Axis::Vram),
    ("apps-cpu", "CPU por app", "%", PERCENT_AXIS),
    ("apps-gpu", "GPU por app", "%", PERCENT_AXIS),
    ("apps-disk", "Disco por app", " MiB/s", Axis::Fixed(1.0)),
    ("apps-network", "Rede por app", " Mbps", Axis::Fixed(1.0)),
];
pub(crate) const APP_START: usize = CUSTOM_LOSS + 1;
pub(crate) const APP_INDICES: std::ops::Range<usize> = APP_START..APP_START + APP_SENSORS.len();

pub(crate) const STORAGE_SENSOR_COUNT: usize = 6;
pub(crate) const STORAGE_SENSORS: [(&str, &str, &str); STORAGE_SENSOR_COUNT] = [
    ("storage-read", "Leitura", " MiB/s"),
    ("storage-write", "Escrita", " MiB/s"),
    ("storage-activity", "Atividade", "%"),
    ("storage-space", "Espaço ocupado", "%"),
    ("storage-read-ms", "Latência de leitura", " ms"),
    ("storage-write-ms", "Latência de escrita", " ms"),
];
const STORAGE_METRIC_BITS: [u8; STORAGE_SENSOR_COUNT] = [
    storage::READ,
    storage::WRITE,
    storage::ACTIVE,
    storage::SPACE,
    storage::READ_LATENCY,
    storage::WRITE_LATENCY,
];
const GPM_COUNT: usize = GPM_METRICS.len();
pub(crate) const GPU_TEMPERATURE_INDEX: usize = 0;
pub(crate) const GPU_POWER_INDEX: usize = 1;
pub(crate) const VRAM_USED_INDEX: usize = 2;
pub(crate) const VRAM_FREE_INDEX: usize = 4;
pub(crate) const NVIDIA_MEDIA_FIRST: usize = 9;
pub(crate) const NVIDIA_DECODE_INDEX: usize = NVIDIA_MEDIA_FIRST + 1;
const GPU_SHARED_MEMORY_INDEX: usize = 11;
pub(crate) const GPU_LIMIT_START: usize = GPU_SHARED_MEMORY_INDEX + 1;
pub(crate) const PCIE_RX: usize = GPU_LIMIT_START + 2;
pub(crate) const PCIE_TX: usize = PCIE_RX + 1;
pub(crate) const GPU_ACTIVITY_INDEX: usize = 5;
pub(crate) const GPM_FP32_INDEX: usize = GPU_SENSORS.len();
pub(crate) const GPM_TENSOR_INDEX: usize = GPM_FP32_INDEX + 1;
pub(crate) const GPM_DRAM_INDEX: usize = GPM_FP32_INDEX + 4;
const GPU_VIDEO_START: usize = GPU_SENSORS.len() + GPM_COUNT;
pub(crate) const CPU_USAGE_INDEX: usize = GPU_VIDEO_START + GPU_VIDEO_SENSORS.len();
pub(crate) const RAM_USED_INDEX: usize = CPU_USAGE_INDEX + 1;
pub(crate) const RAM_AVAILABLE_INDEX: usize = CPU_USAGE_INDEX + 3;
pub(crate) const FRAME_SENSOR_START: usize = CPU_USAGE_INDEX + SYSTEM_SENSORS.len();
pub(crate) const FRAME_TIME_INDEX: usize = FRAME_SENSOR_START + 1;
pub(crate) const PRESENT_WAIT_INDEX: usize = FRAME_SENSOR_START + 2;
pub(crate) const BUSIEST_INDEX: usize = CPU_USAGE_INDEX + 4;
pub(crate) const THERMAL_INDEX: usize = BUSIEST_INDEX + 1;
pub(crate) const WHEA_INDEX: usize = BUSIEST_INDEX + 2;
pub(crate) const LOW_INDEX: usize = FRAME_SENSOR_START + 3;
pub(crate) const GPU_BUSY_INDEX: usize = FRAME_SENSOR_START + 4;
pub(crate) const DEFAULT_FPS_CEILING: u16 = 360;
pub(crate) const CPU_TEMPERATURE_INDEX: usize = FRAME_SENSOR_START + FRAME_SENSORS.len();
pub(crate) const CPU_POWER_INDEX: usize = CPU_TEMPERATURE_INDEX + 1;
pub(crate) const GAME_LATENCY_INDEX: usize = CPU_TEMPERATURE_INDEX + CPU_SENSORS.len();
pub(crate) const CUSTOM_PING_INDEX: usize = GAME_LATENCY_INDEX + GAME_LATENCY_SENSORS.len();
pub(crate) const NETWORK_DOWNLOAD_INDEX: usize = CUSTOM_PING_INDEX + CUSTOM_PING_SENSORS.len();
pub(crate) const NETWORK_UPLOAD_INDEX: usize = NETWORK_DOWNLOAD_INDEX + 1;
pub(crate) const GAME_JITTER: usize = NETWORK_UPLOAD_INDEX + 1;
pub(crate) const GAME_LOSS: usize = GAME_JITTER + 1;
pub(crate) const CUSTOM_JITTER: usize = GAME_LOSS + 1;
pub(crate) const CUSTOM_LOSS: usize = CUSTOM_JITTER + 1;
pub(crate) const CUSTOM_METRICS: [usize; 3] = [CUSTOM_PING_INDEX, CUSTOM_JITTER, CUSTOM_LOSS];
const GPU: &str = "GPU / NVML";
const RADEON: &str = "GPU / AMD ADLX";
const GPM: &str = "GPM / NVML";
const GPU_VIDEO: &str = "Vídeo da GPU / Windows";
const SYSTEM: &str = "Sistema / Windows";
const FRAMES: &str = "Quadros / DirectX";
const CPU: &str = "CPU / PawnIO";
const GAME_NETWORK: &str = "Rede do jogo / Windows";
const CUSTOM_NETWORK: &str = "Rede / ICMP";
const NETWORK: &str = "Interface de rede / Windows";
const STORAGE: &str = "Armazenamento / Windows";
// A chave persistida independe da tradução e da ordem de exibição do sensor.
type Sensor = (&'static str, &'static str, &'static str, Axis);

#[derive(Clone, Copy)]
enum Axis {
    Fixed(f64),
    Power,
    Vram,
    Ram,
    SharedMemory,
    GraphicsClock,
    MemoryClock,
}

struct AxisLimits {
    power: f64,
    vram: f64,
    ram: f64,
    graphics_clock: f64,
    memory_clock: f64,
}

const FALLBACK_AXES: AxisLimits = AxisLimits {
    power: 1_000.0,
    vram: 131_072.0,
    ram: 128.0,
    graphics_clock: 4_000.0,
    memory_clock: 20_000.0,
};

impl AxisLimits {
    fn detect(device: Option<&GpuSource>) -> Self {
        let mut limits = FALLBACK_AXES;
        let ram = system::memory_usage()
            .ok()
            .map(|memory| memory.total as f64 / BYTES_PER_GIB);
        limits.ram = axis_limit(ram, limits.ram);

        if let Some(GpuSource::Nvidia(device)) = device {
            let vram = device
                .memory()
                .ok()
                .map(|memory| memory.total as f64 / BYTES_PER_MIB);
            let power = device
                .max_power_milliwatts()
                .ok()
                .map(|value| f64::from(value.div_ceil(25_000)) * 25.0);
            let graphics_clock = device
                .max_graphics_clock_mhz()
                .ok()
                .map(|value| f64::from(value.div_ceil(100)) * 100.0);
            let memory_clock = device
                .max_memory_clock_mhz()
                .ok()
                .map(|value| f64::from(value.div_ceil(100)) * 100.0);
            limits.vram = axis_limit(vram, limits.vram);
            limits.power = axis_limit(power, limits.power);
            limits.graphics_clock = axis_limit(graphics_clock, limits.graphics_clock);
            limits.memory_clock = axis_limit(memory_clock, limits.memory_clock);
        } else if let Some(GpuSource::Radeon(sampler)) = device {
            limits.vram = axis_limit(sampler.total_vram_mib(), limits.vram);
        }
        limits
    }

    fn max_for(&self, axis: Axis) -> f64 {
        match axis {
            Axis::Fixed(value) => value,
            Axis::Power => self.power,
            Axis::Vram => self.vram,
            Axis::Ram => self.ram,
            Axis::SharedMemory => self.ram * 1024.0,
            Axis::GraphicsClock => self.graphics_clock,
            Axis::MemoryClock => self.memory_clock,
        }
    }
}

fn axis_limit(value: Option<f64>, fallback: f64) -> f64 {
    value
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(fallback)
}

fn gpm_sensors() -> [Sensor; GPM_COUNT] {
    GPM_METRICS
        .each_ref()
        .map(|metric| (metric.key, metric.name, "%", PERCENT_AXIS))
}

pub(crate) fn sensor_catalog() -> impl Iterator<Item = (&'static str, &'static str)> {
    GPU_SENSORS
        .into_iter()
        .chain(gpm_sensors())
        .chain(GPU_VIDEO_SENSORS)
        .chain(SYSTEM_SENSORS)
        .chain(FRAME_SENSORS)
        .chain(CPU_SENSORS)
        .chain(GAME_LATENCY_SENSORS)
        .chain(CUSTOM_PING_SENSORS)
        .chain(NETWORK_SENSORS)
        .chain(GAME_QUALITY)
        .chain(CUSTOM_QUALITY)
        .chain(APP_SENSORS)
        .map(|(key, _, unit, _)| (key, unit))
}

#[derive(Clone, Copy)]
pub(crate) enum Reading {
    Value(f64),
    Pending,
    Unavailable,
    Failed,
}

#[derive(Clone)]
pub(crate) struct MetricSnapshot {
    // A live, batched source can confirm the last value without adding a
    // sample. Only the legend may use this time, never the trace or statistics.
    pub(crate) confirmed_at: Option<Instant>,
    pub(crate) name: &'static str,
    pub(crate) ranking: Option<Ranking>,
    pub(crate) address_label: Option<Arc<str>>,
    pub(crate) remote_ip: Option<IpAddr>,
    pub(crate) unit: &'static str,
    pub(crate) source: &'static str,
    pub(crate) requires_admin: bool,
    pub(crate) interval: Duration,
    pub(crate) axis_max: f64,
    pub(crate) points: Vec<MetricPoint>,
}

#[derive(Clone, Copy)]
pub(crate) struct MetricPoint {
    pub(crate) at: Instant,
    pub(crate) reading: Reading,
    pub(crate) interval: Duration,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) at: Instant,
    pub(crate) notice: String,
    pub(crate) metrics: Vec<MetricSnapshot>,
    pub(crate) gpu_devices: Arc<[GpuInfo]>,
    pub(crate) gpu_selections: Vec<Selection>,
    pub(crate) gpus: Vec<GpuSnapshot>,
    pub(crate) frame_target: FrameTarget,
    pub(crate) frame_status: Option<&'static str>,
    pub(crate) cpu_temperature_status: Option<String>,
    pub(crate) cpu_power_status: Option<String>,
    pub(crate) game_latency_status: Option<String>,
    pub(crate) custom_ping_metrics: Vec<MetricSnapshot>,
    pub(crate) custom_quality: [Vec<MetricSnapshot>; 2],
    pub(crate) custom_ping_status: Vec<String>,
    pub(crate) network_interfaces: Arc<[Interface]>,
    pub(crate) network_interface: Option<u128>,
    pub(crate) network_status: Option<String>,
    pub(crate) storage: Arc<[StorageSnapshot]>,
}

impl Snapshot {
    /// Clip the last painted frame immediately, without waiting for a new
    /// sample or blanking the dashboard between two menu commands.
    pub(crate) fn retain_window(&mut self, now: Instant, window: HistoryWindow) {
        for metric in self
            .metrics
            .iter_mut()
            .chain(self.gpus.iter_mut().flat_map(|gpu| &mut gpu.metrics))
            .chain(&mut self.custom_ping_metrics)
            .chain(self.custom_quality.iter_mut().flatten())
            .chain(
                Arc::make_mut(&mut self.storage)
                    .iter_mut()
                    .flat_map(|disk| &mut disk.metrics),
            )
        {
            let expired = metric
                .points
                .partition_point(|point| !window.contains(now, point.at));
            if expired != 0 {
                metric.points.drain(..expired);
                metric.points.shrink_to_fit();
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct StorageSnapshot {
    pub(crate) id: String,
    pub(crate) label: Arc<str>,
    pub(crate) metrics: Vec<MetricSnapshot>,
}

#[derive(Clone)]
pub(crate) struct GpuSnapshot {
    pub(crate) index: GpuIndex,
    pub(crate) preview: bool,
    pub(crate) metrics: Vec<MetricSnapshot>,
    gpu_video_support: [bool; GPU_VIDEO_SENSORS.len()],
    pub(crate) gpu_video_status: Option<&'static str>,
}

impl GpuSnapshot {
    pub(crate) fn encoder_index(&self) -> Option<usize> {
        // Some Radeon drivers report a combined video engine instead of encode/decode.
        [NVIDIA_MEDIA_FIRST, GPU_VIDEO_START, GPU_VIDEO_START + 2]
            .into_iter()
            .find(|&id| self.has_sensor(id))
    }

    pub(crate) fn decoder_index(&self) -> Option<usize> {
        [NVIDIA_DECODE_INDEX, GPU_VIDEO_START + 1]
            .into_iter()
            .find(|&id| self.has_sensor(id))
    }

    pub(crate) fn has_sensor(&self, index: usize) -> bool {
        if (GPU_VIDEO_START..CPU_USAGE_INDEX).contains(&index) {
            return self.gpu_video_support[index - GPU_VIDEO_START];
        }
        match self.index {
            GpuIndex::Radeon(_) => {
                source_has_metric(RADEON, index)
                    && !(GPU_SENSORS.len()..GPU_VIDEO_START).contains(&index)
            }
            _ => source_has_metric(GPU, index),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CpuMetrics {
    pub(crate) temperature: bool,
    pub(crate) power: bool,
}

impl CpuMetrics {
    fn bits(self) -> u8 {
        u8::from(self.temperature) | (u8::from(self.power) << 1)
    }

    fn from_bits(bits: u8) -> Self {
        Self {
            temperature: bits & 1 != 0,
            power: bits & 2 != 0,
        }
    }

    fn any(self) -> bool {
        self.temperature || self.power
    }
}

struct Publication {
    window: HistoryWindow,
    latest: Option<Arc<Snapshot>>,
}

struct WindowFeed {
    publication: Mutex<Publication>,
    requested: AtomicBool,
    interval_ms: AtomicU32,
    gpu_history_mask: AtomicU32,
    gpu_selections: Mutex<Vec<Selection>>,
    frame_target: Mutex<FrameTarget>,
    cpu_metrics: AtomicU8,
    diagnostics: AtomicU8,
    apps: AtomicU8,
    game_latency_enabled: AtomicBool,
    custom_ping_targets: Mutex<Arc<[String]>>,
    network_settings: Mutex<NetworkSettings>,
    storage_selection: Mutex<StorageSelection>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct NetworkSettings {
    interface: Option<u128>,
    enabled: bool,
}

impl WindowFeed {
    fn gpu_selections(&self) -> Vec<Selection> {
        self.gpu_selections
            .lock()
            .map_or_else(|_| Vec::new(), |selection| selection.clone())
    }

    fn frame_target(&self) -> FrameTarget {
        self.frame_target
            .lock()
            .map_or(FrameTarget::Off, |target| *target)
    }

    fn custom_ping_targets(&self) -> Arc<[String]> {
        self.custom_ping_targets
            .lock()
            .map_or_else(|_| Arc::default(), |targets| Arc::clone(&targets))
    }
}

pub(crate) struct Monitor {
    feed: Arc<WindowFeed>,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Monitor {
    pub(crate) fn start(
        gpus: Vec<Selection>,
        interval_ms: u32,
        cpu_metrics: CpuMetrics,
        gpu_history_mask: u32,
    ) -> Result<Self, String> {
        if !GUI_INTERVALS_MS.contains(&interval_ms) {
            return Err(format!("intervalo de coleta inválido: {interval_ms} ms"));
        }
        let mut monitor = Self::idle(gpus, interval_ms, cpu_metrics);
        monitor.set_gpu_history_mask(gpu_history_mask);
        let worker_feed = Arc::clone(&monitor.feed);
        let stop = Arc::clone(&monitor.stopped);
        let interval = Duration::from_millis(u64::from(interval_ms));
        let options = WatchOptions {
            gpus: Vec::new(),
            gpu_interval: interval,
            gpm_interval: interval.max(GPM_MIN_INTERVAL),
            system_interval: interval,
            duration: None,
        };
        let worker = thread::Builder::new()
            .name("argos-coleta".into())
            .spawn(move || {
                let _ = collect(options, Sink::Window(worker_feed), &stop);
            })
            .map_err(|error| format!("falha ao iniciar a coleta ({error})"))?;
        monitor.worker = Some(worker);
        Ok(monitor)
    }

    pub(crate) fn idle(gpus: Vec<Selection>, interval_ms: u32, cpu_metrics: CpuMetrics) -> Self {
        let feed = Arc::new(WindowFeed {
            publication: Mutex::new(Publication {
                window: HistoryWindow::new(MAX_HISTORY_WINDOW),
                latest: None,
            }),
            requested: AtomicBool::new(true),
            interval_ms: AtomicU32::new(interval_ms),
            gpu_history_mask: AtomicU32::new(u32::MAX),
            gpu_selections: Mutex::new(gpus),
            frame_target: Mutex::default(),
            cpu_metrics: AtomicU8::new(cpu_metrics.bits()),
            diagnostics: AtomicU8::new(0),
            apps: AtomicU8::new(0),
            game_latency_enabled: AtomicBool::new(false),
            custom_ping_targets: Mutex::default(),
            network_settings: Mutex::default(),
            storage_selection: Mutex::default(),
        });
        Self {
            feed,
            stopped: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    pub(crate) fn set_diagnostics(&self, active: impl Fn(usize) -> bool) {
        let mask = [
            BUSIEST_INDEX,
            THERMAL_INDEX,
            WHEA_INDEX,
            GPU_BUSY_INDEX,
            LOW_INDEX,
        ]
        .into_iter()
        .enumerate()
        .fold(0, |mask, (bit, index)| {
            mask | (u8::from(active(index)) << bit)
        });
        let apps = RESOURCES
            .into_iter()
            .filter(|r| active(APP_START + *r as usize))
            .fold(0, |mask, r| mask | r.bit());
        let changed = self.feed.apps.swap(apps, Ordering::Relaxed) != apps;
        if self.feed.diagnostics.swap(mask, Ordering::Relaxed) != mask || changed {
            self.wake();
        }
    }

    pub(crate) fn set_gpu_history_mask(&self, mask: u32) {
        if self.feed.gpu_history_mask.swap(mask, Ordering::Relaxed) != mask {
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn snapshot(&self) -> Option<Arc<Snapshot>> {
        let current = self.latest_snapshot();
        if !self.feed.requested.swap(true, Ordering::Relaxed) {
            self.wake();
        }
        current
    }

    pub(crate) fn latest_snapshot(&self) -> Option<Arc<Snapshot>> {
        self.feed.publication.lock().ok()?.latest.clone()
    }

    pub(crate) fn discard_idle_snapshot(&self, now: Instant) {
        // Allow a recently prefetched dropdown frame to reach the display.
        if let Ok(mut publication) = self.feed.publication.try_lock()
            && publication.latest.as_ref().is_some_and(|snapshot| {
                now.saturating_duration_since(snapshot.at) >= Duration::from_secs(1)
            })
        {
            let previous = publication.latest.take();
            drop(publication);
            drop(previous);
        }
    }

    pub(crate) fn set_history_window(&self, now: Instant, duration: Duration) -> HistoryWindow {
        let mut publication = self.feed.publication.lock().expect("histórico do painel");
        publication.window.resize(now, duration);
        let window = publication.window;
        let previous = publication.latest.take();
        drop(publication);
        self.feed.requested.store(true, Ordering::Relaxed);
        self.wake();
        drop(previous);
        window
    }

    pub(crate) fn gpu_selections(&self) -> Vec<Selection> {
        self.feed.gpu_selections()
    }

    pub(crate) fn set_gpu_selections(&self, selections: Vec<Selection>) {
        if let Ok(mut current) = self.feed.gpu_selections.lock()
            && *current != selections
        {
            *current = selections;
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn set_interval_ms(&self, interval_ms: u32) {
        if GUI_INTERVALS_MS.contains(&interval_ms)
            && self.feed.interval_ms.swap(interval_ms, Ordering::Relaxed) != interval_ms
        {
            self.wake();
        }
    }

    pub(crate) fn set_cpu_metrics(&self, metrics: CpuMetrics) {
        let bits = metrics.bits();
        if self.feed.cpu_metrics.swap(bits, Ordering::Relaxed) != bits {
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn set_game_latency_enabled(&self, enabled: bool) {
        if self
            .feed
            .game_latency_enabled
            .swap(enabled, Ordering::Relaxed)
            != enabled
        {
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn set_custom_ping_targets(&self, targets: &[String]) {
        if let Ok(mut current) = self.feed.custom_ping_targets.lock()
            && current.as_ref() != targets
        {
            *current = Arc::from(targets);
            drop(current);
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn set_network_interface(&self, interface: Option<u128>, enabled: bool) {
        let settings = NetworkSettings { interface, enabled };
        if let Ok(mut current) = self.feed.network_settings.lock()
            && *current != settings
        {
            *current = settings;
            drop(current);
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn set_storage_selection(&self, selection: Vec<(String, u8)>) {
        if let Ok(mut current) = self.feed.storage_selection.lock()
            && current.as_ref() != selection
        {
            *current = Arc::from(selection);
            drop(current);
            self.feed.requested.store(true, Ordering::Relaxed);
            self.wake();
        }
    }

    pub(crate) fn frame_target(&self) -> FrameTarget {
        self.feed.frame_target()
    }

    pub(crate) fn set_frame_target(&self, target: FrameTarget) {
        if let Ok(mut current) = self.feed.frame_target.lock() {
            *current = target;
        }
        self.feed.requested.store(true, Ordering::Relaxed);
        self.wake();
    }

    fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

impl Reading {
    fn from_nvml_error(error: &NvmlError) -> Self {
        if error.is_unsupported() {
            Self::Unavailable
        } else {
            Self::Failed
        }
    }
}

#[derive(Clone, Copy)]
struct Frame<const N: usize> {
    values: [Reading; N],
    window: Option<Duration>,
}

impl<const N: usize> From<[Reading; N]> for Frame<N> {
    fn from(values: [Reading; N]) -> Self {
        Self {
            values,
            window: None,
        }
    }
}

struct Group<const N: usize> {
    cadence: Cadence,
    history: History<StoredFrame<N>>,
}

struct SeriesSelection<'a, const N: usize> {
    group: &'a Group<N>,
    mask: u32,
}

struct StoredFrame<const N: usize> {
    frame: Frame<N>,
    interval: Duration,
}

impl<const N: usize> Group<N> {
    fn series(&self, mask: u32) -> SeriesSelection<'_, N> {
        SeriesSelection { group: self, mask }
    }

    fn new(start: Instant, interval: Duration, fastest: Duration) -> Self {
        Self {
            cadence: Cadence::new(start, interval),
            history: History::new(MAX_HISTORY_WINDOW, fastest),
        }
    }

    fn capture(
        &mut self,
        start: Instant,
        collect: impl FnOnce() -> Frame<N>,
    ) -> Option<(Duration, Frame<N>)> {
        if Instant::now() < self.cadence.deadline() {
            return None;
        }
        let frame = collect();
        let captured = Instant::now();
        self.cadence.complete(captured);
        self.history.push(
            captured,
            StoredFrame {
                frame,
                interval: self.cadence.interval(),
            },
        );
        Some((captured - start, frame))
    }

    fn summary(
        &mut self,
        end: Instant,
        name: &'static str,
        device: Option<Arc<str>>,
    ) -> HistorySummary {
        self.history.prune(end);
        let mut points = self.history.iter();
        let span = match (points.next(), self.history.iter().next_back()) {
            (Some((first, _)), Some((last, _))) => last - first,
            _ => Duration::ZERO,
        };
        let gaps = self
            .history
            .iter()
            .filter(|(_, sample)| {
                sample
                    .frame
                    .values
                    .iter()
                    .enumerate()
                    .any(|(index, value)| {
                        source_has_metric(name, index) && !matches!(value, Reading::Value(_))
                    })
            })
            .count();
        HistorySummary {
            name,
            count: self.history.len(),
            capacity: self.history.capacity(),
            gaps,
            span,
            device,
        }
    }
}

struct HistorySummary {
    name: &'static str,
    count: usize,
    capacity: usize,
    gaps: usize,
    span: Duration,
    device: Option<Arc<str>>,
}

struct FrameMonitor {
    pid: u32,
    sampler: FrameSampler,
    pending_status: Option<Reading>,
    group: Group<{ FRAME_SENSORS.len() }>,
    status: Option<&'static str>,
    requires_admin: bool,
}

#[derive(Default)]
struct DashboardReadings {
    gpu_history_mask: u32,
    gpu_devices: Arc<[GpuInfo]>,
    gpu_selections: Vec<Selection>,
    frames: Option<FrameMonitor>,
    frame_target: FrameTarget,
    foreground_pid: Option<u32>,
    cpu: Option<CpuMonitor>,
    game_latency: Option<GameLatencyMonitor>,
    custom_ping: Option<CustomPingMonitor>,
    network: Option<NetworkMonitor>,
    storage: Option<StorageMonitor>,
    apps: apps::Monitor,
}

impl DashboardReadings {
    // Run after polling, before publishing. This covers newly discovered devices,
    // delayed batches and inactive series even while the panel is hidden.
    fn retain_history(
        &mut self,
        now: Instant,
        window: HistoryWindow,
        system: &mut Group<{ SYSTEM_SENSORS.len() }>,
        gpus: &mut [GpuMonitor],
    ) -> bool {
        let mut changed = system.history.retain_window(now, window);
        for gpu in gpus {
            changed |= gpu.group.history.retain_window(now, window);
            if let Some(gpm) = &mut gpu.gpm {
                changed |= gpm.history.retain_window(now, window);
            }
            if let Some(video) = &mut gpu.video {
                changed |= video.group.history.retain_window(now, window);
            }
        }
        if let Some(cpu) = &mut self.cpu {
            changed |= cpu.group.history.retain_window(now, window);
        }
        if let Some(frames) = &mut self.frames {
            changed |= frames.group.history.retain_window(now, window);
        }
        if let Some(network) = &mut self.network {
            changed |= network.group.history.retain_window(now, window);
        }
        if let Some(latency) = &mut self.game_latency {
            changed |= latency.history.retain_window(now, window);
        }
        if let Some(ping) = &mut self.custom_ping {
            for series in &mut ping.series {
                changed |= series.history.retain_window(now, window);
            }
        }
        if let Some(storage) = &mut self.storage {
            for history in storage.history.values_mut() {
                if history.retain_window(now, window) {
                    storage.latest.take();
                    changed = true;
                }
            }
        }
        changed
    }
}

struct StorageFrame {
    interval: Duration,
    values: [Option<Reading>; STORAGE_SENSOR_COUNT],
}
type StorageSelection = Arc<[(String, u8)]>;

struct StorageMonitor {
    interval: Duration,
    worker: storage_worker::Worker,
    selection: StorageSelection,
    volumes: Vec<(String, Arc<str>)>,
    history: HashMap<String, History<StorageFrame>>,
    latest: OnceCell<Arc<[StorageSnapshot]>>,
}

impl StorageMonitor {
    fn start(interval: Duration) -> Option<Self> {
        Some(Self {
            interval,
            worker: storage_worker::Worker::start(thread::current(), interval).ok()?,
            selection: Arc::default(),
            volumes: Vec::new(),
            history: HashMap::new(),
            latest: OnceCell::new(),
        })
    }

    fn poll(&mut self, selection: StorageSelection, interval: Duration) -> bool {
        let mut changed = self.interval != interval;
        if changed {
            self.interval = interval;
            self.worker.set_interval(interval);
        }
        if !Arc::ptr_eq(&self.selection, &selection) {
            if self.selection != selection {
                self.worker.set_selection(Arc::clone(&selection));
                self.history
                    .retain(|id, _| selection.iter().any(|(selected, _)| selected == id));
                changed = true;
            }
            self.selection = selection;
        }
        if let Some(volumes) = self.worker.take_inventory() {
            self.volumes = volumes
                .into_iter()
                .map(|volume| (volume.id, Arc::from(volume.label)))
                .collect();
            changed = true;
        }
        if let Some(batch) = self.worker.take_sample() {
            for observation in batch.samples {
                let Some((_, mask)) = self.selection.iter().find(|(id, _)| *id == observation.id)
                else {
                    continue;
                };
                if *mask != observation.mask {
                    continue;
                }
                let sample = observation.sample;
                let values = [
                    sample.read_bytes_per_sec.map(|value| value / BYTES_PER_MIB),
                    sample
                        .write_bytes_per_sec
                        .map(|value| value / BYTES_PER_MIB),
                    sample.active_percent,
                    sample.used_percent,
                    sample.read_ms,
                    sample.write_ms,
                ];
                let frame = std::array::from_fn(|index| {
                    (mask & STORAGE_METRIC_BITS[index] != 0).then(|| {
                        values[index]
                            .filter(|value| value.is_finite())
                            .map_or(Reading::Unavailable, Reading::Value)
                    })
                });
                self.history
                    .entry(observation.id)
                    .or_insert_with(|| History::new(MAX_HISTORY_WINDOW, FASTEST_GUI_INTERVAL))
                    .push(
                        batch.at,
                        StorageFrame {
                            interval: batch.interval,
                            values: frame,
                        },
                    );
                changed = true;
            }
        }
        if changed {
            // Keep sampling when minimized, but only copy the disk curves
            // when a snapshot is requested by the dashboard.
            self.latest.take();
        }
        changed
    }

    fn snapshot(&self, at: Instant) -> Arc<[StorageSnapshot]> {
        self.volumes
            .iter()
            .map(|(id, label)| {
                let mut metrics: Vec<_> = (0..STORAGE_SENSOR_COUNT)
                    .map(|index| {
                        let mut metric = storage_metric_template(index);
                        metric.interval = self.interval;
                        metric
                    })
                    .collect();
                if let Some(history) = self.history.get(id) {
                    let samples = history.within(at);
                    let count = samples.len();
                    for (captured, frame) in samples {
                        for (metric, reading) in metrics.iter_mut().zip(&frame.values) {
                            if let Some(reading) = reading {
                                if metric.points.is_empty() {
                                    metric.points.reserve_exact(count);
                                }
                                metric.points.push(MetricPoint {
                                    at: captured,
                                    reading: *reading,
                                    interval: frame.interval,
                                });
                            }
                        }
                    }
                    for metric in metrics.iter_mut().filter(|m| m.unit != "%") {
                        expand_axis_to_peak(metric);
                    }
                }
                StorageSnapshot {
                    id: id.clone(),
                    label: Arc::clone(label),
                    metrics,
                }
            })
            .collect()
    }
}

pub(crate) fn storage_metric_template(index: usize) -> MetricSnapshot {
    let (_, name, unit) = STORAGE_SENSORS[index];
    MetricSnapshot {
        confirmed_at: None,
        name,
        ranking: None,
        address_label: None,
        remote_ip: None,
        unit,
        source: STORAGE,
        requires_admin: false,
        interval: FASTEST_GUI_INTERVAL,
        axis_max: if unit == "%" { 100.0 } else { 1.0 },
        points: Vec::new(),
    }
}

struct NetworkMonitor {
    settings: NetworkSettings,
    interfaces: Arc<[Interface]>,
    next_inventory: Instant,
    inventory_failed: bool,
    automatic: Option<u128>,
    active: Option<u128>,
    group: Group<{ NETWORK_SENSORS.len() }>,
    rates: NetworkRates,
    link_speeds_bps: [u64; NETWORK_SENSORS.len()],
    status: Option<&'static str>,
}

impl NetworkMonitor {
    fn new(at: Instant, interval: Duration) -> Self {
        Self {
            settings: NetworkSettings::default(),
            interfaces: Arc::default(),
            next_inventory: at,
            inventory_failed: false,
            automatic: None,
            active: None,
            group: Self::new_group(at, interval),
            rates: NetworkRates::default(),
            link_speeds_bps: [0; NETWORK_SENSORS.len()],
            status: None,
        }
    }

    fn new_group(at: Instant, interval: Duration) -> Group<{ NETWORK_SENSORS.len() }> {
        Group::new(at, interval, FASTEST_GUI_INTERVAL)
    }

    fn collect(&mut self, at: Instant, settings: NetworkSettings) -> bool {
        let mut changed = self.settings != settings;
        if at >= self.next_inventory {
            self.next_inventory = at + NETWORK_INVENTORY_INTERVAL;
            let inventory = network::interfaces();
            if let Ok(interfaces) = inventory {
                self.automatic = network::default_interface_id(&interfaces);
                if *self.interfaces != interfaces {
                    self.interfaces = Arc::from(interfaces);
                    changed = true;
                }
                changed |= self.inventory_failed;
                self.inventory_failed = false;
            } else {
                changed |= !self.inventory_failed;
                self.inventory_failed = true;
            }
        }

        let active = settings.interface.or(self.automatic);
        if self.active != active {
            self.active = active;
            self.group = Self::new_group(at, self.group.cadence.interval());
            self.rates = NetworkRates::default();
            self.link_speeds_bps = [0; NETWORK_SENSORS.len()];
            changed = true;
        } else if settings.enabled != self.settings.enabled {
            self.group.cadence = Cadence::new(at, self.group.cadence.interval());
            self.rates = NetworkRates::default();
        }
        self.settings = settings;

        let interface =
            active.and_then(|id| self.interfaces.iter().find(|interface| interface.id == id));
        let status = match interface {
            Some(interface) if !interface.connected => Some("Interface desconectada"),
            Some(_) => None,
            None if self.inventory_failed => Some("Não foi possível listar as interfaces de rede"),
            None if settings.interface.is_some() => Some("Interface selecionada indisponível"),
            None => Some("Nenhum adaptador físico conectado"),
        };
        if !settings.enabled {
            changed |= status != self.status;
            self.status = status;
            return changed;
        }
        let rates = &mut self.rates;
        let link_speeds = &mut self.link_speeds_bps;
        let mut sample_status = status;
        let captured = self.group.capture(at, || {
            let Some(interface) = interface.filter(|_| status.is_none()) else {
                rates.previous = None;
                *link_speeds = [0; NETWORK_SENSORS.len()];
                return [Reading::Unavailable; NETWORK_SENSORS.len()].into();
            };
            let counters = match interface.counters() {
                Ok(Some(counters)) => counters,
                Ok(None) => {
                    rates.previous = None;
                    *link_speeds = [0; NETWORK_SENSORS.len()];
                    sample_status = Some("Interface desconectada");
                    return [Reading::Unavailable; NETWORK_SENSORS.len()].into();
                }
                Err(_) => {
                    rates.previous = None;
                    sample_status = Some("Contadores de rede indisponíveis");
                    return [Reading::Unavailable; NETWORK_SENSORS.len()].into();
                }
            };
            *link_speeds = [counters.receive_bps, counters.transmit_bps];
            rates.sample(Instant::now(), counters).into()
        });
        let status = if captured.is_some() || changed {
            sample_status
        } else {
            self.status
        };
        changed |= status != self.status;
        self.status = status;
        changed || captured.is_some()
    }

    fn next_deadline(&self) -> Instant {
        if self.settings.enabled {
            self.next_inventory.min(self.group.cadence.deadline())
        } else {
            self.next_inventory
        }
    }
}

#[derive(Default)]
struct NetworkRates {
    previous: Option<(Instant, network::Counters)>,
}

impl NetworkRates {
    fn sample(
        &mut self,
        at: Instant,
        counters: network::Counters,
    ) -> [Reading; NETWORK_SENSORS.len()] {
        let Some((previous_at, previous)) = self.previous.replace((at, counters)) else {
            return [Reading::Pending; NETWORK_SENSORS.len()];
        };
        let seconds = at.saturating_duration_since(previous_at).as_secs_f64();
        if seconds == 0.0 {
            return [Reading::Pending; NETWORK_SENSORS.len()];
        }
        let rate = |current: u64, previous: u64| {
            current
                .checked_sub(previous)
                .map_or(Reading::Pending, |delta| {
                    Reading::Value(delta as f64 * 8.0 / (seconds * BITS_PER_MEGABIT))
                })
        };
        [
            rate(counters.received, previous.received),
            rate(counters.sent, previous.sent),
        ]
    }
}

struct GameLatencyMonitor {
    sampler: Option<game_network::Monitor>,
    history: PingHistory,
    pid: Option<u32>,
    status: String,
    requires_admin: bool,
    enabled: bool,
}

impl GameLatencyMonitor {
    fn new(interval: Duration) -> Self {
        let (sampler, status) = match game_network::Monitor::start(interval) {
            Ok(sampler) => (Some(sampler), "Aguardando um aplicativo em foco…".into()),
            Err(error) => (None, error),
        };
        Self {
            sampler,
            history: PingHistory::new(Instant::now(), interval),
            pid: None,
            status,
            requires_admin: false,
            enabled: true,
        }
    }

    fn configure(&mut self, enabled: bool, pid: Option<u32>) -> bool {
        let changed = self.enabled != enabled;
        if changed && enabled && self.sampler.is_none() {
            *self = Self::new(self.history.group.cadence.interval());
        }
        self.enabled = enabled;
        if enabled {
            let target_changed = self.set_pid(pid);
            let published = self.poll();
            return changed || target_changed || published;
        }
        if changed {
            // The network worker stops the trace on its own thread.
            self.set_pid(None);
            self.requires_admin = false;
            self.history = PingHistory::new(Instant::now(), self.history.group.cadence.interval());
        }
        changed
    }

    fn set_pid(&mut self, pid: Option<u32>) -> bool {
        if self.pid == pid {
            return false;
        }
        self.pid = pid;
        self.requires_admin = false;
        self.history.remote_ip = None;
        self.history.record_quality(Instant::now(), [None; 2]);
        if let Some(sampler) = &self.sampler {
            sampler.set_pid(pid);
            self.history.gap = Some(Reading::Pending);
            self.status = if pid.is_some() {
                "Aguardando tráfego do aplicativo…"
            } else {
                "Aguardando um aplicativo em foco…"
            }
            .into();
        }
        true
    }

    fn poll(&mut self) -> bool {
        let Some(sampler) = &self.sampler else {
            return false;
        };
        let Some(observation) = sampler.try_recv() else {
            return false;
        };
        self.history
            .record_quality(observation.timestamp, observation.quality);
        self.history.record(
            observation.timestamp,
            observation.target.map(game_network::Target::remote_ip),
            observation.rtt.into(),
        );
        self.status = observation.detail;
        self.requires_admin = observation.requires_admin;
        true
    }
}

impl From<game_network::Rtt> for Reading {
    fn from(rtt: game_network::Rtt) -> Self {
        match rtt {
            game_network::Rtt::Pending => Self::Pending,
            game_network::Rtt::Timeout | game_network::Rtt::Unavailable => Self::Unavailable,
            game_network::Rtt::Milliseconds(value) => Self::Value(value),
        }
    }
}

struct PingHistory {
    group: Group<1>,
    quality: Group<2>,
    remote_ip: Option<IpAddr>,
    gap: Option<Reading>,
}

impl PingHistory {
    fn retain_window(&mut self, now: Instant, window: HistoryWindow) -> bool {
        let changed = self.group.history.retain_window(now, window);
        self.quality.history.retain_window(now, window) || changed
    }

    fn new(at: Instant, interval: Duration) -> Self {
        Self {
            // Each measured point can also carry a separator before it.
            group: Group::new(at, interval, FASTEST_GUI_INTERVAL / 2),
            quality: Group::new(at, interval, FASTEST_GUI_INTERVAL),
            remote_ip: None,
            gap: None,
        }
    }

    fn record_quality(&mut self, at: Instant, values: [Option<f64>; 2]) {
        let interval = self.group.cadence.interval();
        self.quality.history.push(
            at,
            StoredFrame {
                frame: values
                    .map(|v| v.map_or(Reading::Unavailable, Reading::Value))
                    .into(),
                interval,
            },
        );
    }

    fn record(&mut self, at: Instant, remote_ip: Option<IpAddr>, reading: Reading) {
        if matches!(reading, Reading::Value(_)) {
            let gap = self.gap.take();
            if (gap.is_some() || self.remote_ip != remote_ip) && self.group.history.len() != 0 {
                self.push(at, gap.unwrap_or(Reading::Pending));
            }
            self.push(at, reading);
        } else {
            // Keep one live status for any number of missed readings.
            self.gap = Some(reading);
        }
        self.remote_ip = remote_ip;
    }

    fn push(&mut self, at: Instant, reading: Reading) {
        self.group.history.push(
            at,
            StoredFrame {
                frame: [reading].into(),
                interval: self.group.cadence.interval(),
            },
        );
    }

    fn update_metric(&self, metric: &mut MetricSnapshot, at: Instant, available: bool) {
        metric.remote_ip = self.remote_ip;
        if self.gap.is_some() || metric.points.is_empty() {
            metric.points.push(MetricPoint {
                at,
                reading: self.gap.unwrap_or(if available {
                    Reading::Pending
                } else {
                    Reading::Unavailable
                }),
                interval: metric.interval,
            });
        }
        for point in &metric.points {
            if let Reading::Value(value) = point.reading {
                metric.axis_max = metric.axis_max.max((value / 50.0).ceil() * 50.0);
            }
        }
    }
}

struct CustomPingSeries {
    address: Arc<str>,
    history: PingHistory,
    detail: String,
}

struct CustomPingMonitor {
    sampler: Result<custom_ping::Monitor, String>,
    targets: Arc<[String]>,
    series: Vec<CustomPingSeries>,
}

impl CustomPingMonitor {
    fn new(interval: Duration) -> Self {
        Self {
            sampler: custom_ping::Monitor::start(interval),
            targets: Arc::default(),
            series: Vec::new(),
        }
    }

    fn configure(&mut self, targets: Arc<[String]>, at: Instant, interval: Duration) -> bool {
        if self.targets == targets {
            return false;
        }
        let mut previous = std::mem::take(&mut self.series);
        self.series = targets
            .iter()
            .map(|address| {
                previous
                    .iter()
                    .position(|series| series.address.as_ref() == address)
                    .map(|index| previous.swap_remove(index))
                    .unwrap_or_else(|| CustomPingSeries {
                        address: Arc::from(address.as_str()),
                        history: PingHistory::new(at, interval),
                        detail: self
                            .sampler
                            .as_ref()
                            .err()
                            .cloned()
                            .unwrap_or_else(|| "Aguardando a primeira leitura".to_owned()),
                    })
            })
            .collect();
        if let Ok(sampler) = &self.sampler {
            sampler.set_targets(&targets);
        }
        self.targets = targets;
        true
    }

    fn poll(&mut self) -> bool {
        let Ok(sampler) = &self.sampler else {
            return false;
        };
        let mut changed = false;
        for observation in sampler.drain() {
            if let Some(series) = self
                .series
                .iter_mut()
                .find(|series| series.address.as_ref() == observation.address)
            {
                series
                    .history
                    .record_quality(observation.timestamp, observation.quality);
                series.history.record(
                    observation.timestamp,
                    observation.resolved_ip,
                    observation.rtt.into(),
                );
                series.detail = observation.detail;
                changed = true;
            }
        }
        changed
    }
}

enum GpuSource {
    Nvidia(NvmlDevice),
    Radeon(adlx::Sampler),
}

impl GpuSource {
    fn label(&self) -> &'static str {
        match self {
            Self::Nvidia(_) => GPU,
            Self::Radeon(_) => RADEON,
        }
    }

    fn sample(&self, mask: u32) -> Frame<{ GPU_SENSORS.len() }> {
        match self {
            Self::Nvidia(device) => read_gpu(device, mask).into(),
            Self::Radeon(sampler) => match sampler.read() {
                Ok(sample) => read_radeon(sample, sampler.total_vram_mib()).into(),
                Err(_) => [Reading::Failed; GPU_SENSORS.len()].into(),
            },
        }
    }
}

struct GpuMonitor {
    index: GpuIndex,
    label: Arc<str>,
    source: GpuSource,
    group: Group<{ GPU_SENSORS.len() }>,
    gpm: Option<Group<GPM_COUNT>>,
    gpm_source: GpmSource,
    video: Option<VideoMonitor>,
    limits: AxisLimits,
}

struct VideoMonitor {
    source: Option<gpu_video::Sampler>,
    group: Group<{ GPU_VIDEO_SENSORS.len() }>,
}

impl VideoMonitor {
    fn interval(requested: Duration, mask: Option<u32>) -> Duration {
        // PDH exposes engines on first use. Keep discovery cheap while no
        // video graph is bound. The CLI (no mask) always requests all engines.
        const VIDEO_MASK: u32 = ((1 << GPU_VIDEO_SENSORS.len()) - 1) << GPU_VIDEO_START;
        if mask.is_some_and(|bits| bits & VIDEO_MASK == 0) {
            requested.max(Duration::from_secs(1))
        } else {
            requested
        }
    }

    fn capture(
        &mut self,
        start: Instant,
        interval: Duration,
    ) -> Option<(Duration, Frame<{ GPU_VIDEO_SENSORS.len() }>)> {
        if self.group.cadence.interval() != interval {
            self.group.cadence.set_interval(interval);
        }
        self.group.capture(start, || {
            let sample = self
                .source
                .as_mut()
                .map_or_else(gpu_video::Sample::default, |source| source.read());
            [
                sample.encode_percent,
                sample.decode_percent,
                sample.codec_percent,
            ]
            .map(|value| value.map_or(Reading::Unavailable, Reading::Value))
            .into()
        })
    }
}

impl GpuMonitor {
    fn video_support(&self) -> [bool; GPU_VIDEO_SENSORS.len()] {
        let source = self.video.as_ref().and_then(|v| v.source.as_ref());
        source.map_or([false; GPU_VIDEO_SENSORS.len()], |source| {
            let support = source.support();
            [support.encode, support.decode, support.codec]
        })
    }

    fn open(
        inventory: &Inventory,
        device: &GpuInfo,
        options: &WatchOptions,
        gui: bool,
    ) -> Result<Self, String> {
        let now = Instant::now();
        let fastest = |interval| if gui { FASTEST_GUI_INTERVAL } else { interval };
        let (source, video) = match inventory.open(device.index)? {
            gpu::Device::Nvidia(device) => (GpuSource::Nvidia(device), None),
            gpu::Device::Radeon(device) => {
                let luid = device.adapter_luid();
                let source = GpuSource::Radeon(device.start()?);
                let video_source = luid.and_then(gpu_video::Sampler::open);
                let video_interval = options.gpu_interval;
                let video = VideoMonitor {
                    source: video_source,
                    group: Group::new(
                        Instant::now() + video_interval,
                        video_interval,
                        fastest(options.gpu_interval),
                    ),
                };
                (source, Some(video))
            }
        };
        let limits = AxisLimits::detect(Some(&source));
        let group = Group::new(now, options.gpu_interval, fastest(options.gpu_interval));
        let gpm = matches!(source, GpuSource::Nvidia(_)).then(|| {
            Group::new(
                now,
                options.gpm_interval,
                fastest(options.gpm_interval).max(GPM_MIN_INTERVAL),
            )
        });
        Ok(Self {
            index: device.index,
            label: Arc::from(device.label()),
            source,
            group,
            gpm,
            gpm_source: GpmSource::Discover,
            video,
            limits,
        })
    }

    fn set_interval(&mut self, interval: Duration, gpm_interval: Duration) {
        self.group.cadence.set_interval(interval);
        if let Some(gpm) = &mut self.gpm {
            gpm.cadence.set_interval(gpm_interval);
        }
    }
}

struct CpuMonitor {
    source: Option<CpuSensor>,
    group: Group<{ CPU_SENSORS.len() }>,
    retry_at: Instant,
    status: [Option<String>; CPU_SENSORS.len()],
    requires_admin: [bool; CPU_SENSORS.len()],
    power_axis_max: f64,
}

impl CpuMonitor {
    fn new(start: Instant, interval: Duration) -> Self {
        Self {
            source: None,
            group: Group::new(start, interval, FASTEST_GUI_INTERVAL),
            retry_at: start,
            status: [None, None],
            requires_admin: [false; CPU_SENSORS.len()],
            power_axis_max: CPU_POWER_AXIS_START,
        }
    }

    fn collect(&mut self, start: Instant, metrics: CpuMetrics) -> bool {
        self.group
            .capture(start, || {
                let now = Instant::now();
                if self.source.is_none() && now >= self.retry_at {
                    self.retry_at = now + CPU_SENSOR_RETRY;
                    match CpuSensor::open() {
                        Ok(source) => self.source = Some(source),
                        Err(error) => {
                            let reason = cpu_sensor_error(&error);
                            self.status = [Some(reason.clone()), Some(reason)];
                            self.requires_admin = [cpu_requires_admin(&error); CPU_SENSORS.len()];
                        }
                    }
                }
                let enabled = [metrics.temperature, metrics.power];
                let readings = match self
                    .source
                    .as_mut()
                    .map(|source| source.sample(metrics.temperature, metrics.power))
                {
                    Some(Ok(samples)) => {
                        let [temperature, power] = &mut self.status;
                        self.requires_admin = [
                            samples.temperature.as_ref().is_err_and(cpu_requires_admin),
                            samples.power.as_ref().is_err_and(cpu_requires_admin),
                        ];
                        [
                            read_cpu_metric(samples.temperature, temperature),
                            read_cpu_metric(samples.power, power),
                        ]
                    }
                    Some(Err(error)) => {
                        self.status = std::array::from_fn(|index| {
                            enabled[index].then(|| cpu_sensor_error(&error))
                        });
                        self.requires_admin = [cpu_requires_admin(&error); CPU_SENSORS.len()];
                        [cpu_reading_error(&error); 2]
                    }
                    None => [Reading::Unavailable; 2],
                };
                if let Reading::Value(watts) = readings[1] {
                    self.power_axis_max = self.power_axis_max.max((watts / 25.0).ceil() * 25.0);
                }
                std::array::from_fn(|index| {
                    if enabled[index] {
                        readings[index]
                    } else {
                        self.status[index] = None;
                        Reading::Pending
                    }
                })
                .into()
            })
            .is_some()
    }
}

impl FrameMonitor {
    fn new(pid: u32, interval: Duration) -> Self {
        let sampler = FrameSampler::start(pid);
        Self {
            pid,
            sampler,
            pending_status: None,
            group: Group::new(Instant::now(), interval, FASTEST_GUI_INTERVAL),
            status: None,
            requires_admin: false,
        }
    }

    fn collect(&mut self) -> bool {
        let now = Instant::now();
        self.sampler.prepare(now, &self.group.cadence);
        if now < self.group.cadence.deadline() {
            return false;
        }
        let interval = self.group.cadence.interval();
        let history = &mut self.group.history;
        let sample = self.sampler.sample(interval, |at, values| {
            let frame = std::array::from_fn(|index| {
                let missing = if FRAME_SENSOR_START + index == GPU_BUSY_INDEX {
                    Reading::Unavailable
                } else {
                    Reading::Pending
                };
                values[index].map_or(missing, Reading::Value)
            })
            .into();
            history.upsert(at, StoredFrame { frame, interval });
        });
        let now = Instant::now();
        self.group.cadence.complete(now);
        self.pending_status = match sample {
            frames::Sample::Measured => None,
            frames::Sample::Waiting(_) => Some(Reading::Pending),
            frames::Sample::Unavailable(_) => Some(Reading::Unavailable),
        };
        if self.status != Some(sample.status())
            && history.len() > 0
            && let Some(reading) = self.pending_status
        {
            history.push(
                now,
                StoredFrame {
                    frame: [reading; FRAME_SENSORS.len()].into(),
                    interval,
                },
            );
        }
        self.status = Some(sample.status());
        self.requires_admin = sample.requires_admin();
        true
    }
}

enum Update {
    Notice(String),
    Gpu(
        Duration,
        Arc<str>,
        &'static str,
        Frame<{ GPU_SENSORS.len() }>,
    ),
    Gpm(Duration, Arc<str>, Frame<GPM_COUNT>),
    GpuVideo(Duration, Arc<str>, Frame<{ GPU_VIDEO_SENSORS.len() }>),
    System(Duration, Frame<{ SYSTEM_SENSORS.len() }>),
    Finished {
        elapsed: Duration,
        groups: Vec<HistorySummary>,
        skipped_updates: u64,
    },
}

enum Sink {
    Console(SyncSender<Update>),
    Window(Arc<WindowFeed>),
}

pub(crate) fn run(options: WatchOptions) -> Result<(), String> {
    let _control = ConsoleControl::install()
        .map_err(|error| format!("falha ao habilitar o encerramento com Ctrl+C ({error})"))?;
    thread::scope(|scope| {
        let (sender, receiver) = mpsc::sync_channel(8);
        let worker = scope.spawn(move || {
            let _ = COLLECTOR.set(thread::current());
            collect(options, Sink::Console(sender), &STOPPED)
        });
        let output = report_updates(&receiver);
        drop(receiver);
        if output.is_err() {
            request_stop();
        }
        let result = worker
            .join()
            .map_err(|_| "falha interna na coleta contínua")?;
        match output {
            Ok(()) => result,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(error) => Err(format!("falha ao escrever no console ({error})")),
        }
    })
}

fn collect(mut options: WatchOptions, sink: Sink, stopped: &AtomicBool) -> Result<(), String> {
    let (console, window) = match &sink {
        Sink::Console(sender) => (Some(sender), None),
        Sink::Window(latest) => (None, Some(latest)),
    };
    let mut inventory = if window.is_some() {
        Inventory::for_panel()
    } else {
        Inventory::default()
    };
    let gpu_history_mask = window.map_or(u32::MAX, |feed| {
        feed.gpu_history_mask.load(Ordering::Relaxed)
    });
    let selections = window.map_or_else(
        || options.gpus.iter().copied().map(Selection::Index).collect(),
        |feed| feed.gpu_selections(),
    );
    let mut gpus = Vec::new();
    let mut notice = reconcile_gpus(
        &mut gpus,
        &mut inventory,
        &selections,
        &options,
        window.is_some(),
        gpu_history_mask,
    );
    if console.is_some() && !selections.is_empty() && gpus.is_empty() {
        return Err(notice);
    }
    if let Some(sender) = console {
        let _ = sender.send(Update::Notice(notice.clone()));
    }
    let base_limits = AxisLimits::detect(None);

    let start = Instant::now();
    let end = options.duration.map(|duration| start + duration);
    let fastest = |interval| {
        if window.is_some() {
            FASTEST_GUI_INTERVAL
        } else {
            interval
        }
    };
    let mut system = Group::new(
        start,
        options.system_interval,
        fastest(options.system_interval),
    );
    let mut system_source = SystemSampler::default();
    let mut whea = crate::whea::Counter::default();
    let mut dashboard = DashboardReadings {
        gpu_history_mask,
        gpu_devices: Arc::from(inventory.devices()),
        gpu_selections: selections,
        cpu: window
            .as_ref()
            .map(|_| CpuMonitor::new(start, options.system_interval)),
        network: window.map(|_| NetworkMonitor::new(start, options.system_interval)),
        storage: window.and_then(|_| StorageMonitor::start(options.system_interval)),
        ..Default::default()
    };
    let mut skipped_updates = 0;
    let mut snapshot_due = start;
    let mut last_snapshot = start;
    let mut snapshot_pending = true;
    let mut history_window = HistoryWindow::new(MAX_HISTORY_WINDOW);

    while !stopped.load(Ordering::Relaxed) && end.is_none_or(|end| Instant::now() < end) {
        let diagnostics = window.map_or(7, |feed| feed.diagnostics.load(Ordering::Relaxed));
        if let Some(feed) = window {
            let selected = feed.publication.lock().expect("histórico do painel").window;
            if history_window != selected {
                // Expand before the next push so it cannot evict a still valid
                // point using the previous, shorter window.
                history_window = selected;
                snapshot_due = Instant::now();
                dashboard.retain_history(snapshot_due, history_window, &mut system, &mut gpus);
                snapshot_pending = true;
            }
            let mask = feed.gpu_history_mask.load(Ordering::Relaxed);
            let automatic_changed = (dashboard.gpu_history_mask == 0) != (mask == 0);
            if dashboard.gpu_history_mask != mask {
                dashboard.gpu_history_mask = mask;
                snapshot_pending = true;
            }
            let interval =
                Duration::from_millis(u64::from(feed.interval_ms.load(Ordering::Relaxed)));
            if interval != options.gpu_interval {
                options.gpu_interval = interval;
                options.system_interval = interval;
                options.gpm_interval = interval.max(GPM_MIN_INTERVAL);
                system.cadence.set_interval(interval);
                if let Some(latency) = &mut dashboard.game_latency {
                    latency.history.group.cadence.set_interval(interval);
                    if let Some(sampler) = &latency.sampler {
                        sampler.set_interval(interval);
                    }
                }
                if let Some(ping) = &mut dashboard.custom_ping {
                    for series in &mut ping.series {
                        series.history.group.cadence.set_interval(interval);
                    }
                    if let Ok(sampler) = &ping.sampler {
                        sampler.set_interval(interval);
                    }
                }
                if let Some(network) = &mut dashboard.network {
                    network.group.cadence.set_interval(interval);
                }
                for gpu in &mut gpus {
                    gpu.set_interval(interval, options.gpm_interval);
                }
                if let Some(frames) = &mut dashboard.frames {
                    frames.group.cadence.set_interval(interval);
                }
                if let Some(cpu) = &mut dashboard.cpu {
                    cpu.group.cadence.set_interval(interval);
                }
                snapshot_pending = true;
            }
            let selected = feed.gpu_selections();
            if dashboard.gpu_selections != selected || (selected.is_empty() && automatic_changed) {
                // A dormant Radeon can still offer video counters seen earlier.
                for gpu in &gpus {
                    if gpu.video.is_some() {
                        inventory.remember_video_support(gpu.index, gpu.video_support());
                    }
                }
                notice = reconcile_gpus(&mut gpus, &mut inventory, &selected, &options, true, mask);
                dashboard.gpu_devices = Arc::from(inventory.devices());
                dashboard.gpu_selections = selected;
                snapshot_pending = true;
            }
            let target = feed.frame_target();
            let latency_enabled = feed.game_latency_enabled.load(Ordering::Relaxed);
            dashboard.foreground_pid = if target == FrameTarget::Foreground
                || (latency_enabled && target == FrameTarget::Off)
            {
                FrameTarget::Foreground.resolve(dashboard.foreground_pid, frames::foreground_pid)
            } else {
                None
            };
            let pid = target.resolve(None, || dashboard.foreground_pid);
            let previous_pid = dashboard.frames.as_ref().map(|frames| frames.pid);
            if target != dashboard.frame_target || pid != previous_pid {
                // Drop the previous session before starting a capture for the new process.
                drop(dashboard.frames.take());
                dashboard.frames = pid.map(|pid| FrameMonitor::new(pid, interval));
                dashboard.frame_target = target;
                snapshot_pending = true;
            }
            if let Some(frames) = &mut dashboard.frames {
                frames
                    .sampler
                    .configure(diagnostics & 8 != 0, diagnostics & 16 != 0);
                snapshot_pending |= frames.collect();
            }
            if latency_enabled && dashboard.game_latency.is_none() {
                dashboard.game_latency = Some(GameLatencyMonitor::new(interval));
                snapshot_pending = true;
            }
            if let Some(latency) = &mut dashboard.game_latency {
                snapshot_pending |=
                    latency.configure(latency_enabled, pid.or(dashboard.foreground_pid));
            }
            let ping_targets = feed.custom_ping_targets();
            if dashboard.custom_ping.is_none() && !ping_targets.is_empty() {
                dashboard.custom_ping = Some(CustomPingMonitor::new(interval));
            }
            if let Some(custom_ping) = &mut dashboard.custom_ping {
                snapshot_pending |= custom_ping.configure(ping_targets, Instant::now(), interval);
                snapshot_pending |= custom_ping.poll();
            }
            if let Some(network) = &mut dashboard.network {
                let settings = feed
                    .network_settings
                    .lock()
                    .map_or_else(|_| NetworkSettings::default(), |settings| *settings);
                snapshot_pending |= network.collect(Instant::now(), settings);
            }
            let app_mask = feed.apps.load(Ordering::Relaxed);
            let idle = if app_mask == 0 || feed.requested.load(Ordering::Relaxed) {
                Duration::ZERO
            } else {
                last_snapshot.elapsed()
            };
            snapshot_pending |= dashboard.apps.poll_on_demand(app_mask, interval, idle);
            if let Some(storage) = &mut dashboard.storage {
                let selection = feed
                    .storage_selection
                    .lock()
                    .map_or_else(|_| Arc::default(), |selection| Arc::clone(&selection));
                snapshot_pending |= storage.poll(selection, interval);
            }
        }
        if let Some((elapsed, frame)) = system.capture(start, || {
            read_system(&mut system_source, &mut whea, diagnostics).into()
        }) {
            if let Some(sender) = console {
                publish(sender, Update::System(elapsed, frame), &mut skipped_updates);
            } else {
                snapshot_pending = true;
            }
        }
        for gpu in &mut gpus {
            if let Some((elapsed, frame)) = gpu.group.capture(start, || {
                gpu.source
                    .sample(window.map_or(u32::MAX, |_| dashboard.gpu_history_mask))
            }) {
                if let Some(sender) = console {
                    publish(
                        sender,
                        Update::Gpu(elapsed, Arc::clone(&gpu.label), gpu.source.label(), frame),
                        &mut skipped_updates,
                    );
                } else {
                    snapshot_pending = true;
                }
            }
            if let GpuSource::Nvidia(device) = &gpu.source
                && let Some(gpm) = &mut gpu.gpm
                && let Some((elapsed, frame)) =
                    gpm.capture(start, || gpu.gpm_source.read(device, options.gpm_interval))
            {
                if let Some(sender) = console {
                    publish(
                        sender,
                        Update::Gpm(elapsed, Arc::clone(&gpu.label), frame),
                        &mut skipped_updates,
                    );
                } else {
                    snapshot_pending = true;
                }
            }
            if let Some(video) = &mut gpu.video
                && let Some((elapsed, frame)) = video.capture(
                    start,
                    VideoMonitor::interval(
                        options.gpu_interval,
                        window.map(|_| dashboard.gpu_history_mask),
                    ),
                )
            {
                if let Some(sender) = console {
                    publish(
                        sender,
                        Update::GpuVideo(elapsed, Arc::clone(&gpu.label), frame),
                        &mut skipped_updates,
                    );
                } else {
                    snapshot_pending = true;
                }
            }
        }

        let cpu_metrics = window.map_or_else(CpuMetrics::default, |feed| {
            CpuMetrics::from_bits(feed.cpu_metrics.load(Ordering::Relaxed))
        });
        if let Some(cpu) = &mut dashboard.cpu {
            if cpu_metrics.any() {
                snapshot_pending |= cpu.collect(start, cpu_metrics);
            } else {
                cpu.source = None;
                cpu.status = [None, None];
                cpu.requires_admin = [false; CPU_SENSORS.len()];
            }
        }
        let mut next = system.cadence.deadline();
        for gpu in &gpus {
            next = next.min(gpu.group.cadence.deadline());
            if let Some(gpm) = &gpu.gpm {
                next = next.min(gpm.cadence.deadline());
            }
            if let Some(video) = &gpu.video {
                next = next.min(video.group.cadence.deadline());
            }
        }
        if let Some(frames) = &dashboard.frames {
            next = next.min(frames.sampler.next_deadline(&frames.group.cadence));
        }
        if let Some(network) = &dashboard.network {
            next = next.min(network.next_deadline());
        }
        if cpu_metrics.any()
            && let Some(cpu) = &dashboard.cpu
        {
            next = next.min(cpu.group.cadence.deadline());
        }
        if let Some(end) = end {
            next = next.min(end);
        }
        if let Some(feed) = window {
            let now = Instant::now();
            snapshot_pending |=
                dashboard.retain_history(now, history_window, &mut system, &mut gpus);
            if snapshot_pending && feed.requested.load(Ordering::Relaxed) {
                if now >= snapshot_due {
                    feed.requested.store(false, Ordering::Relaxed);
                    let snapshot =
                        build_snapshot(now, &notice, &system, &gpus, &dashboard, &base_limits);
                    // O custo de copiar as séries e descartar a cópia anterior fica fora da trava.
                    let previous = feed
                        .publication
                        .try_lock()
                        .ok()
                        // A window change during the copy invalidates this snapshot.
                        .filter(|published| published.window == history_window)
                        .map(|mut published| published.latest.replace(snapshot));
                    snapshot_pending = previous.is_none();
                    drop(previous);
                    last_snapshot = now;
                    snapshot_due = now + SNAPSHOT_INTERVAL;
                    if snapshot_pending {
                        feed.requested.store(true, Ordering::Relaxed);
                        next = next.min(snapshot_due);
                    }
                } else {
                    next = next.min(snapshot_due);
                }
            }
        }
        thread::park_timeout(next.saturating_duration_since(Instant::now()));
    }

    if let Some(sender) = console {
        let finished = Instant::now();
        let mut groups = Vec::new();
        for mut gpu in gpus {
            groups.push(gpu.group.summary(
                finished,
                gpu.source.label(),
                Some(Arc::clone(&gpu.label)),
            ));
            if let Some(mut gpm) = gpu.gpm {
                groups.push(gpm.summary(finished, GPM, Some(Arc::clone(&gpu.label))));
            }
            if let Some(mut video) = gpu.video {
                groups.push(video.group.summary(finished, GPU_VIDEO, Some(gpu.label)));
            }
        }
        groups.push(system.summary(finished, SYSTEM, None));
        let _ = sender.send(Update::Finished {
            elapsed: finished - start,
            groups,
            skipped_updates,
        });
    }
    Ok(())
}

fn build_snapshot(
    at: Instant,
    notice: &str,
    system: &Group<{ SYSTEM_SENSORS.len() }>,
    gpus: &[GpuMonitor],
    dashboard: &DashboardReadings,
    base_limits: &AxisLimits,
) -> Arc<Snapshot> {
    let interval = system.cadence.interval();
    let mut metrics = gpu_metrics(at, None, interval, base_limits, 0);
    let axis_limits = base_limits;
    append_metrics(
        &mut metrics,
        at,
        Some(system.series(u32::MAX)),
        &SYSTEM_SENSORS,
        SYSTEM,
        interval,
        axis_limits,
    );
    let frames = dashboard.frames.as_ref();
    append_metrics(
        &mut metrics,
        at,
        frames.map(|frames| frames.group.series(u32::MAX)),
        &FRAME_SENSORS,
        FRAMES,
        interval,
        axis_limits,
    );
    if let Some(frames) = frames {
        for metric in &mut metrics[FRAME_SENSOR_START..CPU_TEMPERATURE_INDEX] {
            metric.requires_admin = frames.requires_admin;
            if frames.pending_status.is_none() {
                metric.confirmed_at = frames.group.cadence.last_completion();
            }
            if let Some(reading) = frames.pending_status {
                metric.points.push(MetricPoint {
                    at,
                    reading,
                    interval,
                });
            }
        }
    }
    for metric in &mut metrics[FRAME_SENSOR_START + 1..CPU_TEMPERATURE_INDEX] {
        if metric.unit == " ms" {
            expand_axis_to_peak(metric);
        }
    }
    let cpu = dashboard.cpu.as_ref();
    append_metrics(
        &mut metrics,
        at,
        cpu.map(|monitor| monitor.group.series(u32::MAX)),
        &CPU_SENSORS,
        CPU,
        interval,
        axis_limits,
    );
    if let Some(cpu) = cpu {
        metrics[CPU_POWER_INDEX].axis_max = cpu.power_axis_max;
        for (metric, requires_admin) in metrics
            [CPU_TEMPERATURE_INDEX..CPU_TEMPERATURE_INDEX + CPU_SENSORS.len()]
            .iter_mut()
            .zip(cpu.requires_admin)
        {
            metric.requires_admin = requires_admin;
        }
    } else {
        for metric in &mut metrics[CPU_TEMPERATURE_INDEX..] {
            metric.points.push(MetricPoint {
                at,
                reading: Reading::Unavailable,
                interval,
            });
        }
    }
    let [cpu_temperature_status, cpu_power_status] =
        cpu.map_or([None, None], |cpu| cpu.status.clone());
    let latency = dashboard
        .game_latency
        .as_ref()
        .filter(|latency| latency.enabled);
    append_metrics(
        &mut metrics,
        at,
        latency.map(|latency| latency.history.group.series(u32::MAX)),
        &GAME_LATENCY_SENSORS,
        GAME_NETWORK,
        interval,
        axis_limits,
    );
    if let Some(latency) = latency {
        let metric = &mut metrics[GAME_LATENCY_INDEX];
        latency
            .history
            .update_metric(metric, at, latency.sampler.is_some());
        metric.requires_admin = latency.requires_admin;
    }
    append_metrics(
        &mut metrics,
        at,
        None,
        &CUSTOM_PING_SENSORS,
        CUSTOM_NETWORK,
        interval,
        axis_limits,
    );
    let mut custom_ping_metrics = Vec::new();
    let mut custom_ping_status = Vec::new();
    let mut custom_quality: [Vec<MetricSnapshot>; 2] = Default::default();
    if let Some(ping) = &dashboard.custom_ping {
        for series in &ping.series {
            append_metrics(
                &mut custom_ping_metrics,
                at,
                Some(series.history.group.series(u32::MAX)),
                &CUSTOM_PING_SENSORS,
                CUSTOM_NETWORK,
                interval,
                axis_limits,
            );
            let metric = custom_ping_metrics.last_mut().expect("curva de ping");
            metric.address_label = Some(Arc::clone(&series.address));
            series
                .history
                .update_metric(metric, at, ping.sampler.is_ok());
            let mut quality = Vec::with_capacity(2);
            append_metrics(
                &mut quality,
                at,
                Some(series.history.quality.series(u32::MAX)),
                &CUSTOM_QUALITY,
                CUSTOM_NETWORK,
                interval,
                axis_limits,
            );
            for (i, mut metric) in quality.into_iter().enumerate() {
                metric.address_label = Some(Arc::clone(&series.address));
                if i == 0 {
                    expand_axis_to_peak(&mut metric);
                }
                custom_quality[i].push(metric);
            }
            custom_ping_status.push(format!("{} · {}", series.address, series.detail));
        }
    }
    let network = dashboard.network.as_ref();
    append_metrics(
        &mut metrics,
        at,
        network
            .filter(|network| network.settings.enabled)
            .map(|network| network.group.series(u32::MAX)),
        &NETWORK_SENSORS,
        NETWORK,
        interval,
        axis_limits,
    );
    if let Some(network) = network.filter(|network| network.settings.enabled) {
        for (metric, speed) in metrics[NETWORK_DOWNLOAD_INDEX..=NETWORK_UPLOAD_INDEX]
            .iter_mut()
            .zip(network.link_speeds_bps)
        {
            // The Windows SDK uses an unsigned -1 for an unknown link speed.
            if speed != 0 && speed != u64::MAX {
                metric.axis_max = speed as f64 / BITS_PER_MEGABIT;
                continue;
            }
            expand_axis_to_peak(metric);
        }
    }
    append_metrics(
        &mut metrics,
        at,
        latency.map(|m| m.history.quality.series(u32::MAX)),
        &GAME_QUALITY,
        GAME_NETWORK,
        interval,
        axis_limits,
    );
    if let Some(latency) = latency {
        for metric in &mut metrics[GAME_JITTER..=GAME_LOSS] {
            metric.requires_admin = latency.requires_admin;
            metric.remote_ip = latency.history.remote_ip;
        }
        expand_axis_to_peak(&mut metrics[GAME_JITTER]);
    }
    append_metrics(
        &mut metrics,
        at,
        None,
        &CUSTOM_QUALITY,
        CUSTOM_NETWORK,
        interval,
        axis_limits,
    );
    append_metrics(
        &mut metrics,
        at,
        None,
        &APP_SENSORS,
        "Apps / Windows",
        interval,
        axis_limits,
    );
    for (resource, metric) in RESOURCES.into_iter().zip(&mut metrics[APP_INDICES]) {
        metric.interval = resource.interval(interval);
        let Some(sample) = &dashboard.apps.latest[resource as usize] else {
            metric.ranking = Some(Ranking::Pending);
            continue;
        };
        let reading = match &sample.ranking {
            Ranking::Ready(rows) => Reading::Value(rows.first().map_or(0.0, |row| row.value)),
            Ranking::Pending => Reading::Pending,
            Ranking::Unavailable | Ranking::Denied => Reading::Unavailable,
        };
        metric.requires_admin = matches!(sample.ranking, Ranking::Denied);
        metric.ranking = Some(sample.ranking.clone());
        metric.points.push(MetricPoint {
            at: sample.at,
            reading,
            interval: metric.interval,
        });
    }
    let mut gpu_snapshots: Vec<_> = gpus
        .iter()
        .map(|gpu| gpu_snapshot(at, gpu, interval, base_limits, dashboard.gpu_history_mask))
        .collect();
    // The automatic picker and presets need sensor names even on a CPU-only board.
    // Reuse the empty metric definitions; no driver handles or samples are retained.
    if dashboard.gpu_selections.is_empty()
        && dashboard.gpu_history_mask == 0
        && let Some(info) = dashboard.gpu_devices.first()
    {
        let mut definitions = metrics[..CPU_USAGE_INDEX].to_vec();
        for metric in &mut definitions[GPU_VIDEO_START..] {
            metric.points.clear();
        }
        if matches!(info.index, GpuIndex::Radeon(_)) {
            for metric in &mut definitions[..GPU_SENSORS.len()] {
                metric.source = RADEON;
            }
        }
        gpu_snapshots.push(GpuSnapshot {
            index: info.index,
            preview: true,
            metrics: definitions,
            gpu_video_support: info.video_support,
            gpu_video_status: (matches!(info.index, GpuIndex::Radeon(_))
                && !info.video_support.contains(&true))
            .then_some("Ative um sensor da Radeon para detectar os motores de vídeo"),
        });
    }
    Arc::new(Snapshot {
        custom_quality,
        at,
        notice: notice.into(),
        metrics,
        gpu_devices: Arc::clone(&dashboard.gpu_devices),
        gpu_selections: dashboard.gpu_selections.clone(),
        gpus: gpu_snapshots,
        frame_target: dashboard.frame_target,
        frame_status: frames.and_then(|frames| frames.status).or_else(|| {
            (frames.is_none() && dashboard.frame_target == FrameTarget::Foreground)
                .then_some("Aguardando um aplicativo em foco")
        }),
        cpu_temperature_status,
        cpu_power_status,
        game_latency_status: latency.map(|latency| latency.status.clone()),
        custom_ping_metrics,
        custom_ping_status,
        network_interfaces: network
            .map_or_else(Arc::default, |network| Arc::clone(&network.interfaces)),
        network_interface: network.and_then(|network| network.active),
        network_status: network
            .and_then(|network| network.status)
            .map(str::to_owned),
        storage: dashboard
            .storage
            .as_ref()
            .map_or_else(Arc::default, |storage| {
                Arc::clone(storage.latest.get_or_init(|| storage.snapshot(at)))
            }),
    })
}

fn expand_axis_to_peak(metric: &mut MetricSnapshot) {
    let peak = metric.points.iter().fold(metric.axis_max, |peak, point| {
        if let Reading::Value(value) = point.reading {
            peak.max(value)
        } else {
            peak
        }
    });
    if peak > metric.axis_max {
        let magnitude = 10.0_f64.powf(peak.log10().floor());
        metric.axis_max = (peak / magnitude).ceil() * magnitude;
    }
}

fn gpu_snapshot(
    at: Instant,
    gpu: &GpuMonitor,
    interval: Duration,
    base_limits: &AxisLimits,
    mask: u32,
) -> GpuSnapshot {
    let video = gpu.video.as_ref();
    let video_source = video.and_then(|video| video.source.as_ref());
    let gpu_video_support = gpu.video_support();
    let gpu_video_status = video.and_then(|_| match video_source {
        None => Some("Contadores de vídeo Radeon indisponíveis"),
        Some(_) if !gpu_video_support.contains(&true) => {
            Some("Aguardando o Windows reportar os motores de vídeo Radeon")
        }
        Some(_) => None,
    });
    GpuSnapshot {
        index: gpu.index,
        preview: false,
        metrics: gpu_metrics(at, Some(gpu), interval, base_limits, mask),
        gpu_video_support,
        gpu_video_status,
    }
}

fn gpu_metrics(
    at: Instant,
    gpu: Option<&GpuMonitor>,
    interval: Duration,
    base_limits: &AxisLimits,
    mask: u32,
) -> Vec<MetricSnapshot> {
    let axis_limits = gpu.map_or(base_limits, |gpu| &gpu.limits);
    let mut metrics = Vec::with_capacity(CPU_USAGE_INDEX);
    append_metrics(
        &mut metrics,
        at,
        gpu.map(|gpu| gpu.group.series(mask)),
        &GPU_SENSORS,
        gpu.map_or(GPU, |gpu| gpu.source.label()),
        gpu.map_or(interval, |gpu| gpu.group.cadence.interval()),
        axis_limits,
    );
    append_metrics(
        &mut metrics,
        at,
        gpu.and_then(|gpu| gpu.gpm.as_ref())
            .map(|group| group.series(mask >> GPU_SENSORS.len())),
        &gpm_sensors(),
        GPM,
        interval.max(GPM_MIN_INTERVAL),
        axis_limits,
    );
    let video = gpu.and_then(|gpu| gpu.video.as_ref());
    let video_group = video.map(|video| &video.group);
    let video_interval = video_group.map_or(interval, |group| group.cadence.interval());
    append_metrics(
        &mut metrics,
        at,
        video_group.map(|group| group.series(mask >> GPU_VIDEO_START)),
        &GPU_VIDEO_SENSORS,
        GPU_VIDEO,
        video_interval,
        axis_limits,
    );
    if video.is_some() {
        for metric in &mut metrics[GPU_SENSORS.len()..GPU_VIDEO_START] {
            metric.points.push(MetricPoint {
                at,
                reading: Reading::Unavailable,
                interval,
            });
        }
    } else {
        for metric in &mut metrics[GPU_VIDEO_START..CPU_USAGE_INDEX] {
            metric.points.push(MetricPoint {
                at,
                reading: Reading::Unavailable,
                interval: video_interval,
            });
        }
    }
    for metric in &mut metrics[PCIE_RX..=PCIE_TX] {
        expand_axis_to_peak(metric);
    }
    metrics
}

fn append_metrics<const N: usize>(
    metrics: &mut Vec<MetricSnapshot>,
    now: Instant,
    selection: Option<SeriesSelection<'_, N>>,
    sensors: &[Sensor; N],
    source: &'static str,
    interval: Duration,
    axis_limits: &AxisLimits,
) {
    let start = metrics.len();
    metrics.extend(sensors.iter().map(|&(_, name, unit, axis)| MetricSnapshot {
        confirmed_at: None,
        name,
        ranking: None,
        address_label: None,
        remote_ip: None,
        unit,
        source,
        requires_admin: false,
        interval,
        axis_max: axis_limits.max_for(axis),
        points: Vec::new(),
    }));
    let Some(selection) = selection.filter(|s| s.mask != 0) else {
        return;
    };
    let samples = selection.group.history.within(now);
    for (index, metric) in metrics[start..].iter_mut().enumerate() {
        if selection.mask & (1 << index) != 0 {
            // Discrete states and the WHEA counter never draw curves.
            if matches!(metric.unit, "" | " eventos") {
                if let Some((at, sample)) = samples.clone().next_back() {
                    metric.points.push(MetricPoint {
                        at,
                        reading: sample.frame.values[index],
                        interval: sample.interval,
                    });
                }
                continue;
            }
            metric
                .points
                .extend(samples.clone().map(|(at, sample)| MetricPoint {
                    at,
                    reading: sample.frame.values[index],
                    interval: sample.interval,
                }));
        }
    }
}

fn reconcile_gpus(
    gpus: &mut Vec<GpuMonitor>,
    inventory: &mut Inventory,
    selections: &[Selection],
    options: &WatchOptions,
    gui: bool,
    mask: u32,
) -> String {
    let mut errors = Vec::new();
    let automatic = selections.is_empty();
    if automatic && mask == 0 {
        gpus.clear();
        inventory.release_unused(&[]);
        return "Nenhum sensor de GPU na grade.".into();
    }
    let mut active = Vec::new();
    let mut select = |inventory: &Inventory, device: &GpuInfo, errors: &mut Vec<String>| {
        if active.contains(&device.index) {
            return true;
        }
        if !gpus.iter().any(|gpu| gpu.index == device.index) {
            match GpuMonitor::open(inventory, device, options, gui) {
                Ok(gpu) => gpus.push(gpu),
                Err(error) => {
                    errors.push(format!("{} · {error}", device.label()));
                    return false;
                }
            }
        }
        active.push(device.index);
        true
    };
    if automatic {
        for vendor in Vendor::ALL {
            if gui
                && !inventory
                    .devices()
                    .iter()
                    .any(|d| d.index.vendor() == vendor)
            {
                continue;
            }
            if inventory.activate(vendor).is_ok()
                && inventory
                    .devices()
                    .iter()
                    .filter(|d| d.index.vendor() == vendor)
                    .any(|d| select(inventory, d, &mut errors))
            {
                break;
            }
        }
    } else {
        for selection in selections {
            if let Some(vendor) = selection.vendor()
                && let Err(error) = inventory.activate(vendor)
            {
                errors.push(error);
                continue;
            }
            match inventory.resolve(selection) {
                Ok(Some(device)) => {
                    select(inventory, device, &mut errors);
                }
                Ok(None) => {}
                Err(error) => errors.push(error),
            }
        }
    }
    gpus.retain(|gpu| active.contains(&gpu.index));
    inventory.release_unused(&active);
    gpus.sort_by_key(|gpu| active.iter().position(|&index| index == gpu.index));
    let labels = gpus
        .iter()
        .map(|gpu| gpu.label.as_ref())
        .collect::<Vec<_>>();
    match (labels.is_empty(), errors.is_empty()) {
        (true, true) => "Nenhuma GPU compatível encontrada.".into(),
        (true, false) => format!("Coleta de GPU indisponível ({})", errors.join(" · ")),
        (false, true) => labels.join(" | "),
        (false, false) => format!(
            "{} | Indisponíveis: {}",
            labels.join(" | "),
            errors.join(" · ")
        ),
    }
}

fn publish(sender: &SyncSender<Update>, update: Update, skipped_updates: &mut u64) {
    if let Err(TrySendError::Full(_)) = sender.try_send(update) {
        *skipped_updates += 1;
    }
}

fn gpu_limit(masks: Option<(u64, u64)>, reasons: u64) -> Reading {
    match masks {
        Some((supported, active)) if supported & reasons != 0 => {
            Reading::Value(f64::from(active & supported & reasons != 0))
        }
        _ => Reading::Unavailable,
    }
}

fn read_gpu(device: &NvmlDevice, mask: u32) -> [Reading; GPU_SENSORS.len()] {
    let limits = if mask & (3 << GPU_LIMIT_START) != 0 {
        device.clock_limits().ok()
    } else {
        None
    };
    let pcie = |index| {
        if mask & (1u32 << index) != 0 {
            nvml_value(device.pcie_mib(index == PCIE_RX))
        } else {
            Reading::Pending
        }
    };
    let [used, total, free] = nvml_values(device.memory(), |memory| {
        [
            memory.used as f64 / BYTES_PER_MIB,
            memory.total as f64 / BYTES_PER_MIB,
            memory.free as f64 / BYTES_PER_MIB,
        ]
    });
    let [gpu, memory] = nvml_values(device.utilization(), |usage| {
        [f64::from(usage.gpu), f64::from(usage.memory)]
    });
    [
        nvml_value(device.temperature().map(f64::from)),
        nvml_value(
            device
                .power_milliwatts()
                .map(|value| f64::from(value) / 1_000.0),
        ),
        used,
        total,
        free,
        gpu,
        memory,
        nvml_value(device.graphics_clock_mhz().map(f64::from)),
        nvml_value(device.memory_clock_mhz().map(f64::from)),
        nvml_value(
            device
                .encoder_utilization()
                .map(|usage| f64::from(usage.percent)),
        ),
        nvml_value(
            device
                .decoder_utilization()
                .map(|usage| f64::from(usage.percent)),
        ),
        Reading::Unavailable,
        // SW power cap / HW power brake, then SW / HW thermal slowdown.
        gpu_limit(limits, 0x04 | 0x80),
        gpu_limit(limits, 0x20 | 0x40),
        pcie(PCIE_RX),
        pcie(PCIE_TX),
    ]
}

fn read_radeon(sample: adlx::Sample, total: Option<f64>) -> [Reading; GPU_SENSORS.len()] {
    let free = total
        .zip(sample.vram_used_mib)
        .and_then(|(total, used)| (used >= 0.0 && used <= total).then_some(total - used));
    let value = |number: Option<f64>| {
        number
            .filter(|number| number.is_finite())
            .map_or(Reading::Unavailable, Reading::Value)
    };
    [
        value(sample.temperature),
        value(sample.board_power_watts),
        value(sample.vram_used_mib),
        value(total),
        value(free),
        value(sample.usage_percent),
        Reading::Unavailable,
        value(sample.graphics_clock_mhz),
        value(sample.memory_clock_mhz),
        Reading::Unavailable,
        Reading::Unavailable,
        value(sample.shared_memory_mib),
        Reading::Unavailable,
        Reading::Unavailable,
        Reading::Unavailable,
        Reading::Unavailable,
    ]
}

fn nvml_values<T, const N: usize>(
    result: Result<T, NvmlError>,
    convert: impl FnOnce(T) -> [f64; N],
) -> [Reading; N] {
    match result {
        Ok(value) => convert(value).map(Reading::Value),
        Err(error) => [Reading::from_nvml_error(&error); N],
    }
}

fn nvml_value(result: Result<f64, NvmlError>) -> Reading {
    match result {
        Ok(value) => Reading::Value(value),
        Err(error) => Reading::from_nvml_error(&error),
    }
}

enum GpmSource {
    Discover,
    Active(GpmSampler),
    Unavailable,
}

impl GpmSource {
    fn read(&mut self, device: &NvmlDevice, interval: Duration) -> Frame<GPM_COUNT> {
        if matches!(self, Self::Discover) {
            match device.gpm_supported() {
                Ok(true) => match device.gpm_sampler() {
                    Ok(sampler) => *self = Self::Active(sampler),
                    Err(error) => return self.discovery_error(&error),
                },
                Ok(false) => *self = Self::Unavailable,
                Err(error) => return self.discovery_error(&error),
            }
        }
        let Self::Active(sampler) = self else {
            return [Reading::Unavailable; GPM_COUNT].into();
        };
        match sampler.try_read(interval) {
            Ok(Some(reading)) => Frame {
                values: reading.metrics.map(|(_, value)| nvml_value(value)),
                window: Some(reading.elapsed),
            },
            Ok(None) => [Reading::Pending; GPM_COUNT].into(),
            Err(error) => [Reading::from_nvml_error(&error); GPM_COUNT].into(),
        }
    }

    fn discovery_error(&mut self, error: &NvmlError) -> Frame<GPM_COUNT> {
        if error.is_unsupported() {
            *self = Self::Unavailable;
        }
        [Reading::from_nvml_error(error); GPM_COUNT].into()
    }
}

fn read_system(
    sampler: &mut SystemSampler,
    whea: &mut crate::whea::Counter,
    diagnostics: u8,
) -> [Reading; SYSTEM_SENSORS.len()] {
    let cpu = match sampler.cpu_usage() {
        Ok(Some(value)) => Reading::Value(value),
        Ok(None) => Reading::Pending,
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Reading::Unavailable,
        Err(_) => Reading::Failed,
    };
    let [used, total, available] = match system::memory_usage() {
        Ok(memory) => [
            Reading::Value(memory.used as f64 / BYTES_PER_GIB),
            Reading::Value(memory.total as f64 / BYTES_PER_GIB),
            Reading::Value((memory.total - memory.used) as f64 / BYTES_PER_GIB),
        ],
        Err(_) => [Reading::Failed; 3],
    };
    let peak = sampler.busiest_core(diagnostics & 1 != 0);
    let thermal = (diagnostics & 2 != 0)
        .then(|| sampler.thermal_limit())
        .flatten();
    let count = whea.sample(diagnostics & 4 != 0);
    [
        cpu,
        used,
        total,
        available,
        peak.map_or(Reading::Unavailable, Reading::Value),
        thermal.map_or(Reading::Unavailable, |value| {
            Reading::Value(f64::from(value))
        }),
        count.map_or(Reading::Unavailable, |value| Reading::Value(value as f64)),
    ]
}

fn read_cpu_metric(result: io::Result<Option<f64>>, status: &mut Option<String>) -> Reading {
    match result {
        Ok(Some(value)) => {
            *status = None;
            Reading::Value(value)
        }
        Ok(None) => {
            *status = None;
            Reading::Pending
        }
        Err(error) => {
            *status = Some(cpu_sensor_error(&error));
            cpu_reading_error(&error)
        }
    }
}

fn cpu_reading_error(error: &io::Error) -> Reading {
    if error.kind() == io::ErrorKind::Unsupported {
        Reading::Unavailable
    } else {
        Reading::Failed
    }
}

fn cpu_requires_admin(error: &io::Error) -> bool {
    // Broker permission errors map to Unsupported. A denial here is direct PawnIO access.
    error.kind() == io::ErrorKind::PermissionDenied
}

fn cpu_sensor_error(error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::PermissionDenied {
        "Acesso à leitura do PawnIO negado".into()
    } else {
        error.to_string()
    }
}

fn report_updates(receiver: &Receiver<Update>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "ARGOS — coleta contínua (Ctrl+C para encerrar)")?;
    let gpm_sensors = gpm_sensors();
    for update in receiver {
        match update {
            Update::Notice(message) => writeln!(out, "{message}")?,
            Update::Gpu(elapsed, device, source, frame) => report_frame(
                &mut out,
                source,
                Some(&device),
                elapsed,
                &GPU_SENSORS,
                frame,
            )?,
            Update::Gpm(elapsed, device, frame) => {
                report_frame(&mut out, GPM, Some(&device), elapsed, &gpm_sensors, frame)?
            }
            Update::GpuVideo(elapsed, device, frame) => report_frame(
                &mut out,
                GPU_VIDEO,
                Some(&device),
                elapsed,
                &GPU_VIDEO_SENSORS,
                frame,
            )?,
            Update::System(elapsed, frame) => {
                report_frame(&mut out, SYSTEM, None, elapsed, &SYSTEM_SENSORS, frame)?
            }
            Update::Finished {
                elapsed,
                groups,
                skipped_updates,
            } => {
                writeln!(out, "Coleta encerrada após {:.2} s.", elapsed.as_secs_f64())?;
                for summary in groups {
                    let device = summary
                        .device
                        .as_deref()
                        .map_or(String::new(), |label| format!(" · {label}"));
                    writeln!(
                        out,
                        "Histórico {}{device}: {}/{} amostras, {} com lacunas, {:.2} s entre a primeira e a última.",
                        summary.name,
                        summary.count,
                        summary.capacity,
                        summary.gaps,
                        summary.span.as_secs_f64(),
                    )?;
                }
                if skipped_updates != 0 {
                    writeln!(out, "Atualizações descartadas na saída: {skipped_updates}.")?;
                }
            }
        }
    }
    out.flush()
}

fn source_has_metric(source: &str, index: usize) -> bool {
    match source {
        GPU => index != GPU_SHARED_MEMORY_INDEX,
        RADEON => {
            index < NVIDIA_MEDIA_FIRST
                || index == GPU_SHARED_MEMORY_INDEX
                || index >= GPU_SENSORS.len()
        }
        _ => true,
    }
}

fn report_frame<const N: usize>(
    out: &mut impl Write,
    group: &str,
    device: Option<&str>,
    elapsed: Duration,
    sensors: &[Sensor; N],
    frame: Frame<N>,
) -> io::Result<()> {
    write!(out, "[{:.3} s] {group}", elapsed.as_secs_f64())?;
    if let Some(device) = device {
        write!(out, " · {device}")?;
    }
    if let Some(window) = frame.window {
        write!(out, " ({:.1} ms)", window.as_secs_f64() * 1_000.0)?;
    }
    for (index, ((_, label, unit, _), value)) in sensors.iter().zip(frame.values).enumerate() {
        if !source_has_metric(group, index) {
            continue;
        }
        write!(out, " | {label}: ")?;
        match value {
            Reading::Value(value) if unit.is_empty() => {
                write!(out, "{}", if value == 1.0 { "ativo" } else { "inativo" })?
            }
            Reading::Value(value) if *unit == " eventos" => write!(out, "{value:.0}{unit}")?,
            Reading::Value(value) => write!(out, "{value:.2}{unit}")?,
            Reading::Pending => write!(out, "aguardando amostra")?,
            Reading::Unavailable => write!(out, "indisponível")?,
            Reading::Failed => write!(out, "falha de leitura")?,
        }
    }
    writeln!(out)
}

static STOPPED: AtomicBool = AtomicBool::new(false);
static COLLECTOR: OnceLock<Thread> = OnceLock::new();
const CTRL_C_EVENT: u32 = 0;
const CTRL_BREAK_EVENT: u32 = 1;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
}

struct ConsoleControl;

impl ConsoleControl {
    fn install() -> io::Result<Self> {
        // SAFETY: o callback tem a ABI da API e permanece válido durante o processo.
        if unsafe { SetConsoleCtrlHandler(Some(console_control), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

impl Drop for ConsoleControl {
    fn drop(&mut self) {
        // SAFETY: remove o mesmo callback registrado por install.
        unsafe { SetConsoleCtrlHandler(Some(console_control), 0) };
    }
}

extern "system" fn console_control(event: u32) -> i32 {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        request_stop();
        return 1;
    }
    0
}

fn request_stop() {
    STOPPED.store(true, Ordering::Relaxed);
    if let Some(worker) = COLLECTOR.get() {
        worker.unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_rates_use_elapsed_time_and_treat_counter_resets_as_gaps() {
        let now = Instant::now();
        let mut rates = NetworkRates::default();
        let counters = |received, sent| network::Counters {
            received,
            sent,
            ..Default::default()
        };
        assert!(matches!(
            rates.sample(now, counters(1_000_000, 200_000)),
            [Reading::Pending, Reading::Pending]
        ));
        assert!(matches!(
            rates.sample(now + Duration::from_secs(2), counters(3_000_000, 700_000)),
            [Reading::Value(8.0), Reading::Value(2.0)]
        ));
        assert!(matches!(
            rates.sample(now + Duration::from_secs(3), counters(0, 700_000)),
            [Reading::Pending, Reading::Value(0.0)]
        ));
        assert!(matches!(
            rates.sample(now + Duration::from_secs(4), counters(125_000, 825_000)),
            [Reading::Value(1.0), Reading::Value(1.0)]
        ));
        rates.previous = None;
        assert!(matches!(
            rates.sample(now + Duration::from_secs(5), counters(375_000, 950_000)),
            [Reading::Pending, Reading::Pending]
        ));
    }

    #[test]
    fn network_chart_limits_follow_each_direction_of_the_current_link() {
        let now = Instant::now();
        let system = Group::new(now, Duration::from_secs(1), Duration::from_secs(1));
        let mut network = NetworkMonitor::new(now, Duration::from_secs(1));
        network.settings.enabled = true;
        network.group.history.push(
            now,
            StoredFrame {
                frame: [Reading::Value(141.0), Reading::Value(13.0)].into(),
                interval: Duration::from_secs(1),
            },
        );
        let mut dashboard = DashboardReadings {
            network: Some(network),
            ..Default::default()
        };
        for (reported, expected) in [
            ([1_000_000_000, 100_000_000], [1000.0, 100.0]),
            ([10_000_000_000, 866_700_000], [10000.0, 866.7]),
            ([100_000_000, 100_000_000], [100.0, 100.0]),
            ([u64::MAX, 0], [200.0, 20.0]),
            ([0, 500_000], [200.0, 0.5]),
        ] {
            dashboard.network.as_mut().unwrap().link_speeds_bps = reported;
            let snapshot = build_snapshot(now, "", &system, &[], &dashboard, &FALLBACK_AXES);
            assert_eq!(
                snapshot.metrics[NETWORK_DOWNLOAD_INDEX].axis_max,
                expected[0]
            );
            assert_eq!(snapshot.metrics[NETWORK_UPLOAD_INDEX].axis_max, expected[1]);
            assert!(matches!(
                snapshot.metrics[NETWORK_DOWNLOAD_INDEX].points[0].reading,
                Reading::Value(141.0)
            ));
        }
    }

    #[test]
    fn custom_ping_keeps_a_separate_curve_for_each_configured_address() {
        let start = Instant::now();
        let mut ping = CustomPingMonitor {
            sampler: Err("coleta desativada no teste".to_owned()),
            targets: Arc::default(),
            series: Vec::new(),
        };
        let local = "127.0.0.1".to_owned();
        let router = "192.0.2.1".to_owned();
        assert!(ping.configure(
            Arc::from([local.clone(), router.clone()]),
            start,
            Duration::from_secs(1)
        ));
        ping.series[0].history.record(
            start,
            Some(IpAddr::from([127, 0, 0, 1])),
            Reading::Value(0.0),
        );
        assert!(ping.configure(
            Arc::from([router.clone(), local.clone()]),
            start,
            Duration::from_secs(1)
        ));
        let dashboard = DashboardReadings {
            custom_ping: Some(ping),
            ..Default::default()
        };
        let system = Group::new(start, Duration::from_secs(1), Duration::from_secs(1));
        let snapshot = build_snapshot(start, "", &system, &[], &dashboard, &FALLBACK_AXES);
        let [first, second] = snapshot.custom_ping_metrics.as_slice() else {
            panic!("cada endereço deve ter sua própria curva");
        };
        assert_eq!(first.address_label.as_deref(), Some(router.as_str()));
        assert!(matches!(first.points[0].reading, Reading::Unavailable));
        assert_eq!(second.address_label.as_deref(), Some(local.as_str()));
        assert!(matches!(second.points[0].reading, Reading::Value(0.0)));
    }

    #[test]
    fn ping_keeps_measurements_through_rediscovery_and_ip_changes() {
        let start = Instant::now();
        let first = Some(IpAddr::from([192, 0, 2, 1]));
        let second = Some(IpAddr::from([192, 0, 2, 2]));
        let mut latency = GameLatencyMonitor {
            sampler: None,
            history: PingHistory::new(start, Duration::from_secs(1)),
            pid: Some(1),
            status: String::new(),
            requires_admin: false,
            enabled: true,
        };
        latency.history.record(start, first, Reading::Value(42.0));
        for tick in 1..=400 {
            latency.history.record(
                start + Duration::from_millis(tick * 250),
                None,
                Reading::Pending,
            );
        }
        assert_eq!(latency.history.group.history.len(), 1);
        let mut dashboard = DashboardReadings {
            game_latency: Some(latency),
            ..Default::default()
        };
        let system = Group::new(start, Duration::from_secs(1), Duration::from_secs(1));
        let waiting = start + Duration::from_secs(100);
        let snapshot = build_snapshot(waiting, "", &system, &[], &dashboard, &FALLBACK_AXES);
        let metric = &snapshot.metrics[GAME_LATENCY_INDEX];
        assert!(!metric.requires_admin);
        let [previous, status] = metric.points.as_slice() else {
            panic!("o gráfico deve manter a leitura e exibir o estado atual");
        };
        assert!(matches!(previous.reading, Reading::Value(42.0)));
        assert!(matches!(status.reading, Reading::Pending));
        dashboard.game_latency.as_mut().unwrap().requires_admin = true;
        let denied = build_snapshot(waiting, "", &system, &[], &dashboard, &FALLBACK_AXES);
        assert!(denied.metrics[GAME_LATENCY_INDEX].requires_admin);
        assert!(!denied.metrics[CUSTOM_PING_INDEX].requires_admin);
        assert!(!denied.metrics[NETWORK_DOWNLOAD_INDEX].requires_admin);
        let latency = dashboard.game_latency.as_mut().unwrap();
        let resumed = start + Duration::from_secs(101);
        latency.history.record(resumed, first, Reading::Value(43.0));
        let switched = resumed + Duration::from_secs(1);
        latency
            .history
            .record(switched, second, Reading::Value(55.0));
        assert_eq!(latency.history.remote_ip, second);
        let points: Vec<_> = latency
            .history
            .group
            .history
            .iter()
            .map(|(at, sample)| (at, sample.frame.values[0]))
            .collect();
        assert!(matches!(
            points.as_slice(),
            [
                (_, Reading::Value(42.0)),
                (_, Reading::Pending),
                (_, Reading::Value(43.0)),
                (_, Reading::Pending),
                (_, Reading::Value(55.0)),
            ]
        ));
        assert_eq!(points[3].0, switched);
        assert!(latency.set_pid(Some(2)));
        assert!(!latency.requires_admin);
        assert_eq!(latency.history.remote_ip, None);
        assert_eq!(latency.history.group.history.len(), 5);
    }

    #[test]
    fn disabling_game_ping_keeps_the_worker_and_removes_its_readings() {
        let start = Instant::now();
        let mut latency = GameLatencyMonitor::new(Duration::from_secs(1));
        latency.pid = Some(1);
        latency.history.record(
            start,
            Some(IpAddr::from([192, 0, 2, 1])),
            Reading::Value(42.0),
        );
        latency.requires_admin = true;
        let mut dashboard = DashboardReadings {
            game_latency: Some(latency),
            ..Default::default()
        };
        let system = Group::new(start, Duration::from_secs(1), Duration::from_secs(1));
        let latency = dashboard.game_latency.as_mut().unwrap();
        assert!(latency.configure(false, Some(1)));
        assert!(latency.sampler.is_some());
        assert!(latency.pid.is_none());
        assert!(!latency.requires_admin);
        assert!(!latency.configure(false, Some(1)));
        let snapshot = build_snapshot(start, "", &system, &[], &dashboard, &FALLBACK_AXES);
        assert!(snapshot.metrics[GAME_LATENCY_INDEX].points.is_empty());
        assert!(snapshot.game_latency_status.is_none());
        let latency = dashboard.game_latency.as_mut().unwrap();
        assert!(latency.configure(true, None));
        assert!(latency.sampler.is_some());
        assert_eq!(latency.history.group.history.len(), 0);
    }

    #[test]
    fn collection_keeps_a_failure_and_recovers_at_the_next_interval() {
        let start = Instant::now();
        let interval = Duration::from_millis(1);
        let mut group = Group::new(start, interval, interval);
        let mut source = [Reading::Failed, Reading::Value(0.0)].into_iter();

        let first = group.capture(start, || [source.next().unwrap()].into());
        assert!(matches!(first.unwrap().1.values, [Reading::Failed]));
        while let Some(wait) = group
            .cadence
            .deadline()
            .checked_duration_since(Instant::now())
        {
            thread::sleep(wait);
        }
        let next = group.capture(start, || [source.next().unwrap()].into());
        assert!(matches!(next.unwrap().1.values, [Reading::Value(0.0)]));

        let summary = group.summary(Instant::now(), "teste", None);
        assert_eq!(summary.count, 2);
        assert_eq!(summary.gaps, 1);
    }

    #[test]
    fn cpu_metrics_keep_prior_sample_interval_after_refresh_change() {
        let start = Instant::now();
        let initial = Duration::from_millis(500);
        let refresh = Duration::from_millis(100);
        let mut cpu = CpuMonitor::new(start, initial);
        assert!(
            cpu.group
                .capture(start, || [Reading::Value(56.875), Reading::Value(48.5)]
                    .into())
                .is_some()
        );
        cpu.group.cadence.set_interval(refresh);
        let dashboard = DashboardReadings {
            cpu: Some(cpu),
            ..Default::default()
        };
        let system = Group::new(start, refresh, FASTEST_GUI_INTERVAL);
        let snapshot = build_snapshot(Instant::now(), "", &system, &[], &dashboard, &FALLBACK_AXES);
        let metric = &snapshot.metrics[CPU_TEMPERATURE_INDEX];
        assert_eq!(metric.interval, refresh);
        let [point] = metric.points.as_slice() else {
            panic!("o histórico da temperatura foi perdido");
        };
        assert_eq!(point.interval, initial);
        assert!(matches!(point.reading, Reading::Value(56.875)));
        let power = &snapshot.metrics[CPU_POWER_INDEX];
        assert_eq!(power.name, "Potência da CPU");
        assert_eq!(power.unit, " W");
        assert_eq!(power.interval, refresh);
        assert!(matches!(
            power.points.as_slice(),
            [MetricPoint { reading: Reading::Value(48.5), interval, .. }] if *interval == initial
        ));
    }

    #[test]
    fn switching_gpu_curves_recovers_retained_samples_without_copying_unused_series() {
        let start = Instant::now();
        let interval = FASTEST_GUI_INTERVAL;
        let n = (MAX_HISTORY_WINDOW.as_millis() / interval.as_millis()) as u32;
        let mut group = Group::new(start, interval, interval);
        for i in 0..n {
            group.history.push(
                start + interval * i,
                StoredFrame {
                    frame: std::array::from_fn(|column| {
                        Reading::Value(f64::from(i) + column as f64)
                    })
                    .into(),
                    interval,
                },
            );
        }
        let at = start + interval * (n - 1);
        let snapshot = |mask| {
            let mut metrics = Vec::new();
            append_metrics(
                &mut metrics,
                at,
                Some(group.series(mask)),
                &GPU_SENSORS,
                GPU,
                interval,
                &FALLBACK_AXES,
            );
            metrics
        };
        let all = snapshot(u32::MAX);
        assert_eq!(
            all.iter().map(|m| m.points.len()).sum::<usize>(),
            n as usize * (GPU_SENSORS.len() - 2) + 2
        );
        for index in [0, GPU_SENSORS.len() - 1] {
            let selected = snapshot(1 << index);
            assert!(
                selected
                    .iter()
                    .enumerate()
                    .all(|(i, m)| i == index || m.points.capacity() == 0)
            );
            let points = &selected[index].points;
            assert_eq!(points.len(), n as usize);
            assert_eq!((points[0].at, points.last().unwrap().at), (start, at));
            assert!(matches!(points[0].reading, Reading::Value(v) if v == index as f64));
        }
        assert!(snapshot(0).iter().all(|m| m.points.capacity() == 0));
    }

    #[test]
    fn rankings_are_live_only_and_keep_their_units_and_permissions_separate() {
        let start = Instant::now();
        let interval = Duration::from_millis(100);
        let monitor = Monitor::idle(Vec::new(), 100, CpuMetrics::default());
        for resource in RESOURCES {
            monitor.set_diagnostics(|id| id == APP_START + resource as usize);
            assert_eq!(monitor.feed.apps.load(Ordering::Relaxed), resource.bit());
            assert_eq!(monitor.feed.diagnostics.load(Ordering::Relaxed), 0);
        }
        let mut dashboard = DashboardReadings::default();
        let system = Group::new(start, interval, interval);
        for resource in RESOURCES {
            let ranking = match resource {
                apps::Resource::Disk => Ranking::Denied,
                apps::Resource::Vram => Ranking::Unavailable,
                _ => Ranking::Ready(Arc::from([apps::Entry {
                    name: "Teste.exe".into(),
                    value: 42.0,
                }])),
            };
            dashboard.apps.latest[resource as usize] = Some(apps::Sample { at: start, ranking });
        }
        let snapshot = build_snapshot(start, "", &system, &[], &dashboard, &FALLBACK_AXES);
        let apps = &snapshot.metrics[APP_INDICES];
        let expected = [" MiB", " MiB", "%", "%", " MiB/s", " Mbps"];
        for (i, metric) in apps.iter().enumerate() {
            assert_eq!(metric.unit, expected[i]);
            assert_eq!(
                metric.interval,
                if i >= 4 {
                    Duration::from_secs(1)
                } else {
                    interval
                }
            );
            assert_eq!(metric.requires_admin, i == 4);
            assert_eq!(metric.points.len(), 1);
            assert_eq!(
                matches!(metric.points[0].reading, Reading::Value(42.0)),
                !matches!(i, 1 | 4)
            );
        }
    }

    #[test]
    fn window_change_expires_idle_series_and_invalidates_the_disk_cache() {
        let start = Instant::now();
        let interval = Duration::from_millis(200);
        let now = start + Duration::from_secs(30);
        let mut system = Group::new(start, interval, FASTEST_GUI_INTERVAL);
        let mut ping = PingHistory::new(start, interval);
        let mut disk = History::new(MAX_HISTORY_WINDOW, FASTEST_GUI_INTERVAL);
        for at in [start, start + interval] {
            system.history.push(
                at,
                StoredFrame {
                    frame: [Reading::Value(42.0); SYSTEM_SENSORS.len()].into(),
                    interval,
                },
            );
            ping.record(at, None, Reading::Value(10.0));
            ping.record_quality(at, [Some(1.0), Some(0.0)]);
            disk.push(
                at,
                StorageFrame {
                    values: [Some(Reading::Value(1.0)); STORAGE_SENSOR_COUNT],
                    interval,
                },
            );
        }
        let mut storage = StorageMonitor::start(interval).unwrap();
        storage.volumes.push(("test".into(), Arc::from("test")));
        storage.history.insert("test".into(), disk);
        let mut dashboard = DashboardReadings {
            storage: Some(storage),
            custom_ping: Some(CustomPingMonitor {
                sampler: Err(String::new()),
                targets: Arc::default(),
                series: vec![CustomPingSeries {
                    address: Arc::from("test"),
                    history: ping,
                    detail: String::new(),
                }],
            }),
            ..Default::default()
        };
        let mut previous = build_snapshot(now, "", &system, &[], &dashboard, &FALLBACK_AXES);
        assert_eq!(previous.storage[0].metrics[0].points.len(), 2);
        let mut window = HistoryWindow::new(MAX_HISTORY_WINDOW);
        window.resize(now, Duration::from_secs(30));
        Arc::make_mut(&mut previous).retain_window(now, window);
        assert!(dashboard.retain_history(now, window, &mut system, &mut []));
        assert!(dashboard.storage.as_ref().unwrap().latest.get().is_none());
        let updated = build_snapshot(now, "", &system, &[], &dashboard, &FALLBACK_AXES);
        for snapshot in [previous, updated] {
            for metric in [
                &snapshot.metrics[CPU_USAGE_INDEX],
                &snapshot.storage[0].metrics[0],
                &snapshot.custom_ping_metrics[0],
                &snapshot.custom_quality[0][0],
                &snapshot.custom_quality[1][0],
            ] {
                assert_eq!(metric.points.len(), 1);
                assert_eq!(metric.points[0].at, start + interval);
            }
        }
        assert!(dashboard.retain_history(now + interval, window, &mut system, &mut []));
        assert_eq!(system.history.len(), 0);
        assert_eq!(dashboard.storage.unwrap().history["test"].len(), 0);
        let ping = dashboard.custom_ping.unwrap();
        assert_eq!(ping.series[0].history.group.history.len(), 0);
        assert_eq!(ping.series[0].history.quality.history.len(), 0);
    }

    #[test]
    fn snapshot_keeps_sensor_order_and_preserves_only_the_live_history() {
        let start = Instant::now();
        let now = start + MAX_HISTORY_WINDOW;
        let interval = Duration::from_millis(200);
        let prior_interval = Duration::from_secs(1);
        let mut system = Group::new(start, interval, FASTEST_GUI_INTERVAL);
        system.history.push(
            start,
            StoredFrame {
                frame: [Reading::Value(12.0); SYSTEM_SENSORS.len()].into(),
                interval,
            },
        );
        system.history.push(
            start + interval,
            StoredFrame {
                frame: [
                    Reading::Value(0.0),
                    Reading::Failed,
                    Reading::Value(32.0),
                    Reading::Value(20.0),
                    Reading::Unavailable,
                    Reading::Unavailable,
                    Reading::Unavailable,
                ]
                .into(),
                interval: prior_interval,
            },
        );

        let limits = AxisLimits {
            vram: 16_384.0,
            ram: 31.5,
            ..FALLBACK_AXES
        };
        let snapshot = build_snapshot(
            now,
            "Sem GPU",
            &system,
            &[],
            &DashboardReadings::default(),
            &limits,
        );
        assert_eq!(snapshot.metrics.len(), APP_INDICES.end);
        assert_eq!(snapshot.frame_target, FrameTarget::Foreground);
        assert_eq!(
            snapshot.frame_status,
            Some("Aguardando um aplicativo em foco")
        );
        assert!(
            snapshot.metrics[FRAME_SENSOR_START..CPU_TEMPERATURE_INDEX]
                .iter()
                .all(|metric| { metric.points.is_empty() && metric.source == FRAMES })
        );
        let temperature = &snapshot.metrics[CPU_TEMPERATURE_INDEX];
        assert_eq!(temperature.interval, interval);
        assert!(matches!(
            temperature.points.as_slice(),
            [MetricPoint {
                reading: Reading::Unavailable,
                ..
            }]
        ));
        assert!(snapshot.game_latency_status.is_none());
        let latency = &snapshot.metrics[GAME_LATENCY_INDEX];
        assert_eq!(latency.name, "Ping");
        assert!(latency.remote_ip.is_none());
        assert_eq!(latency.interval, interval);
        for metric in &snapshot.metrics[CUSTOM_PING_INDEX..=NETWORK_UPLOAD_INDEX] {
            assert_eq!(metric.interval, interval);
        }
        assert!(latency.points.is_empty());
        let mut keys = std::collections::HashSet::new();
        assert_eq!(sensor_catalog().count(), snapshot.metrics.len());
        assert!(
            sensor_catalog()
                .zip(&snapshot.metrics)
                .all(|((key, unit), metric)| { keys.insert(key) && unit == metric.unit })
        );
        assert_eq!(snapshot.metrics[0].source, GPU);
        assert_eq!(snapshot.metrics[1].name, "Potência da GPU");
        assert_eq!(snapshot.metrics[GPU_SENSORS.len()].source, GPM);
        assert!(
            snapshot.metrics[..GPU_VIDEO_START]
                .iter()
                .all(|metric| metric.points.is_empty())
        );
        assert!(matches!(
            snapshot.metrics[CPU_USAGE_INDEX].points.as_slice(),
            [MetricPoint { at, reading: Reading::Value(0.0), interval: sample_interval }]
                if *at == start + interval && *sample_interval == prior_interval
        ));
        assert!(matches!(
            snapshot.metrics[RAM_USED_INDEX].points.as_slice(),
            [MetricPoint {
                reading: Reading::Failed,
                ..
            }]
        ));
        assert_eq!(snapshot.metrics[CPU_USAGE_INDEX].interval, interval);
        let ram_available = &snapshot.metrics[BUSIEST_INDEX - 1];
        assert_eq!(ram_available.name, "RAM disponível");
        assert_eq!(ram_available.unit, " GiB");
        assert!(matches!(
            ram_available.points.as_slice(),
            [MetricPoint { at, reading: Reading::Value(20.0), interval: sample_interval }]
                if *at == start + interval && *sample_interval == prior_interval
        ));
        assert_eq!(system.history.capacity(), 3000);
        assert_eq!(snapshot.metrics[0].axis_max, 100.0);
        assert!(
            snapshot.metrics[2..5]
                .iter()
                .all(|metric| metric.axis_max == limits.vram)
        );
        assert!(
            snapshot
                .metrics
                .iter()
                .filter(|metric| metric.unit == "%")
                .all(|metric| metric.axis_max == 100.0)
        );
        assert!(
            snapshot.metrics[RAM_USED_INDEX..BUSIEST_INDEX]
                .iter()
                .all(|metric| metric.axis_max == limits.ram)
        );
        assert!(
            snapshot
                .metrics
                .iter()
                .all(|metric| metric.axis_max.is_finite() && metric.axis_max > 0.0)
        );
    }

    #[test]
    fn radeon_keeps_shared_memory_separate_and_requires_both_vram_counters() {
        let sample = adlx::Sample {
            temperature: Some(34.0),
            vram_used_mib: None,
            shared_memory_mib: Some(256.0),
            ..Default::default()
        };
        let readings = read_radeon(sample, Some(512.0));
        assert!(matches!(readings[0], Reading::Value(34.0)));
        assert!(matches!(readings[1], Reading::Unavailable));
        assert!(matches!(
            readings[2..5],
            [
                Reading::Unavailable,
                Reading::Value(512.0),
                Reading::Unavailable
            ]
        ));
        assert!(matches!(
            readings[GPU_SHARED_MEMORY_INDEX],
            Reading::Value(256.0)
        ));
        let with_used = adlx::Sample {
            vram_used_mib: Some(128.0),
            ..sample
        };
        assert!(matches!(
            read_radeon(with_used, Some(512.0))[4],
            Reading::Value(384.0)
        ));
    }

    #[test]
    fn radeon_video_follows_active_graphs_and_cli_at_every_interval() {
        for millis in GUI_INTERVALS_MS {
            let interval = Duration::from_millis(millis.into());
            assert_eq!(VideoMonitor::interval(interval, None), interval);
            assert_eq!(
                VideoMonitor::interval(interval, Some(1)),
                Duration::from_secs(1)
            );
            for idx in GPU_VIDEO_START..CPU_USAGE_INDEX {
                assert_eq!(VideoMonitor::interval(interval, Some(1 << idx)), interval);
            }
        }
    }

    #[test]
    fn gpu_reasons_use_supported_bits_and_separate_thermal_and_power() {
        assert!(matches!(gpu_limit(None, 4), Reading::Unavailable));
        assert!(matches!(
            gpu_limit(Some((4, 0)), 0x60),
            Reading::Unavailable
        ));
        assert!(matches!(
            gpu_limit(Some((0x64, 4)), 0x60),
            Reading::Value(0.0)
        ));
        assert!(matches!(
            gpu_limit(Some((0x64, 4)), 0x84),
            Reading::Value(1.0)
        ));
        assert!(matches!(
            gpu_limit(Some((0x64, 0x20)), 0x60),
            Reading::Value(1.0)
        ));
    }

    #[test]
    #[ignore = "live Windows collection across the shortest dashboard window"]
    fn live_history_window_shrinks_and_refills_without_restarting_collection() {
        let monitor = Monitor::start(Vec::new(), 200, CpuMetrics::default(), u32::MAX).unwrap();
        monitor.set_frame_target(FrameTarget::Off);
        let wait = |ready: &dyn Fn(&Snapshot) -> bool| {
            let until = Instant::now() + Duration::from_secs(45);
            loop {
                if let Some(snapshot) = monitor.snapshot()
                    && ready(&snapshot)
                {
                    return snapshot;
                }
                assert!(Instant::now() < until, "tempo esgotado aguardando a coleta");
                thread::sleep(Duration::from_millis(100));
            }
        };
        let first = wait(&|s| !s.metrics[CPU_USAGE_INDEX].points.is_empty());
        let start = first.metrics[CPU_USAGE_INDEX].points[0].at;
        drop(first);
        // Simulate a minimized panel while collecting beyond the short window.
        thread::sleep(Duration::from_secs(32));
        let full = wait(&|s| s.at.duration_since(start) >= Duration::from_secs(32));
        let before = &full.metrics[CPU_USAGE_INDEX].points;
        assert_eq!(before[0].at, start);
        let recent = before.last().unwrap().at;
        let short = Duration::from_secs(30);
        let changed = Instant::now();
        monitor.set_history_window(changed, short);
        let trimmed = wait(&|s| s.at >= changed);
        let kept = &trimmed.metrics[CPU_USAGE_INDEX].points;
        assert!(kept.len() < before.len());
        assert!(kept.iter().all(|p| trimmed.at.duration_since(p.at) < short));
        assert!(kept.iter().any(|p| p.at == recent));
        monitor.set_history_window(Instant::now(), MAX_HISTORY_WINDOW);
        let expanded = wait(&|s| s.at >= trimmed.at + Duration::from_secs(1));
        let after = &expanded.metrics[CPU_USAGE_INDEX].points;
        assert!(after[0].at >= kept[0].at);
        assert!(after.len() > kept.len());
        eprintln!(
            "CPU: {} -> {} -> {} amostras",
            before.len(),
            kept.len(),
            after.len()
        );
    }

    #[test]
    #[ignore = "manual Windows hardware and permissions diagnostic"]
    fn live_diagnostics() {
        let monitor = Monitor::start(Vec::new(), 200, CpuMetrics::default(), u32::MAX).unwrap();
        monitor.set_diagnostics(|_| true);
        monitor.set_frame_target(FrameTarget::Process(std::process::id()));
        monitor.set_custom_ping_targets(&["127.0.0.1".into()]);
        let mut volumes = false;
        let mut peak = false;
        for i in 0..25 {
            thread::sleep(Duration::from_millis(200));
            let Some(s) = monitor.snapshot() else {
                continue;
            };
            if !volumes && !s.storage.is_empty() {
                monitor.set_storage_selection(
                    s.storage
                        .iter()
                        .map(|device| {
                            (
                                device.id.clone(),
                                storage::READ_LATENCY | storage::WRITE_LATENCY,
                            )
                        })
                        .collect(),
                );
                volumes = true;
            }
            let last = |m: &MetricSnapshot| {
                m.points.iter().rev().find_map(|p| match p.reading {
                    Reading::Value(v) => Some(v),
                    _ => None,
                })
            };
            peak |= last(&s.metrics[BUSIEST_INDEX]).is_some();
            if i == 24 {
                eprintln!(
                    "ETW {:?}, volumes {}, ICMP {:?}",
                    s.frame_status,
                    s.storage.len(),
                    s.custom_ping_status
                );
                for m in s.metrics[BUSIEST_INDEX..FRAME_SENSOR_START]
                    .iter()
                    .chain(s.custom_quality.iter().flatten())
                    .chain(s.storage.iter().flat_map(|device| &device.metrics[4..]))
                {
                    eprintln!("{} · {:?}", m.name, last(m));
                }
            }
        }
        assert!(peak);
    }

    #[test]
    #[ignore = "run in isolation with a working NVIDIA and Radeon device"]
    fn gpu_libraries_follow_panel_demand_and_pnp_selections() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::core::w;

        let loaded = || unsafe {
            (
                !GetModuleHandleW(w!("nvml.dll")).is_null(),
                !GetModuleHandleW(w!("amdadlx64.dll")).is_null(),
            )
        };
        assert_eq!(loaded(), (false, false));
        let monitor = Monitor::start(Vec::new(), 200, CpuMetrics::default(), 0).unwrap();
        let wait = |selected: &[Selection], expected: (bool, bool)| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(s) = monitor.snapshot()
                    && s.gpu_selections == selected
                    && loaded() == expected
                    && s.gpus.iter().all(|g| {
                        if expected == (false, false) {
                            g.metrics.iter().all(|metric| metric.points.is_empty())
                        } else {
                            g.metrics[0]
                                .points
                                .iter()
                                .any(|p| matches!(p.reading, Reading::Value(_)))
                        }
                    })
                    && s.gpus.len() == selected.len().max(1)
                {
                    eprintln!("NVML / ADLX = {expected:?} · {}", s.notice);
                    return s;
                }
                assert!(
                    Instant::now() < until,
                    "esperado {expected:?}, DLLs {:?}, estado {:?}",
                    loaded(),
                    monitor.latest_snapshot().map(|s| (
                        s.notice.clone(),
                        s.gpu_devices.len(),
                        s.gpus.len()
                    ))
                );
                thread::sleep(Duration::from_millis(30));
            }
        };
        let menu = wait(&[], (false, false));
        let choice = |vendor| {
            let info = menu
                .gpu_devices
                .iter()
                .find(|d| d.index.vendor() == vendor)
                .unwrap();
            assert!(info.id.contains(":pnp:"));
            info.selection()
        };
        let nv = choice(Vendor::Nvidia);
        let rd = choice(Vendor::Radeon);
        monitor.set_gpu_history_mask(1);
        let auto = wait(&[], (true, false));
        let first = auto
            .gpu_devices
            .iter()
            .find(|d| d.matches_selection(&nv))
            .unwrap();
        assert!(first.id.starts_with("nvidia:GPU-"));
        let canonical = first.selection();
        for (choices, libraries) in [
            (vec![nv.clone(), rd.clone()], (true, true)),
            (vec![rd.clone()], (false, true)),
            (vec![canonical.clone()], (true, false)),
            (vec![rd], (false, true)),
            (vec![nv], (true, false)),
        ] {
            monitor.set_gpu_selections(choices.clone());
            let snapshot = wait(&choices, libraries);
            assert_eq!(snapshot.gpu_devices.len(), menu.gpu_devices.len());
            for (gpu, selection) in snapshot.gpus.iter().zip(&choices) {
                assert!(
                    snapshot
                        .gpu_devices
                        .iter()
                        .any(|d| d.index == gpu.index && d.matches_selection(selection))
                );
            }
        }
        monitor.set_gpu_selections(Vec::new());
        monitor.set_gpu_history_mask(0);
        wait(&[], (false, false));
        monitor.set_gpu_history_mask(1);
        wait(&[], (true, false));
        drop(monitor);
        assert_eq!(loaded(), (false, false));
    }

    #[test]
    #[ignore = "requires a working NVIDIA and Radeon device"]
    fn monitors_two_physical_gpus_and_preserves_the_remaining_history() {
        let nvidia = GpuIndex::Nvidia(0);
        let radeon = GpuIndex::Radeon(0);
        let monitor = Monitor::start(Vec::new(), 1_000, CpuMetrics::default(), u32::MAX).unwrap();
        monitor.set_frame_target(FrameTarget::Off);
        let wait_for_gpus = |indices: &[GpuIndex]| {
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                if let Some(snapshot) = monitor.snapshot()
                    && snapshot.gpus.len() == indices.len()
                    && snapshot.gpus.iter().zip(indices).all(|(gpu, index)| {
                        gpu.index == *index
                            && gpu.metrics[0]
                                .points
                                .iter()
                                .any(|point| matches!(point.reading, Reading::Value(_)))
                    })
                {
                    break snapshot;
                }
                assert!(Instant::now() < until, "GPUs sem amostras: {indices:?}");
                thread::sleep(Duration::from_millis(50));
            }
        };
        let first = wait_for_gpus(&[nvidia]);
        let first_nvidia = first.gpus[0].metrics[0].points[0].at;
        let first_system = first.metrics[RAM_USED_INDEX].points[0].at;
        let added_at = Instant::now();
        monitor.set_gpu_selections(vec![Selection::Index(nvidia), Selection::Index(radeon)]);
        let both = wait_for_gpus(&[nvidia, radeon]);
        assert_eq!(both.gpus[0].metrics[0].source, GPU);
        assert_eq!(both.gpus[1].metrics[0].source, RADEON);
        assert_eq!(both.gpus[0].metrics[0].points[0].at, first_nvidia);
        assert!(both.gpus[1].metrics[0].points[0].at >= added_at);
        let first_radeon = both.gpus[1].metrics[0].points[0].at;
        assert!(!both.gpus[1].has_sensor(NVIDIA_MEDIA_FIRST));
        assert!(!both.gpus[0].has_sensor(GPU_VIDEO_START));
        monitor.set_gpu_selections(vec![Selection::Index(radeon)]);
        let remaining = wait_for_gpus(&[radeon]);
        assert_eq!(remaining.gpus[0].metrics[0].points[0].at, first_radeon);
        assert_eq!(remaining.metrics[RAM_USED_INDEX].points[0].at, first_system);
        monitor.set_gpu_selections(vec![Selection::Index(radeon), Selection::Index(nvidia)]);
        let again = wait_for_gpus(&[radeon, nvidia]);
        assert_eq!(again.gpus[0].metrics[0].points[0].at, first_radeon);
        assert!(again.gpus[1].metrics[0].points[0].at > first_nvidia);

        monitor.set_gpu_history_mask(0);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if monitor.snapshot().is_some_and(|s| {
                s.gpus.len() == 2 && s.gpus.iter().all(|gpu| gpu.metrics[0].points.is_empty())
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "históricos de GPU continuaram sendo copiados"
            );
            thread::sleep(Duration::from_millis(50));
        }
        monitor.set_gpu_history_mask(1);
        let restored = wait_for_gpus(&[radeon, nvidia]);
        assert_eq!(restored.gpus[0].metrics[0].points[0].at, first_radeon);
        assert_eq!(
            restored.gpus[1].metrics[0].points[0].at,
            again.gpus[1].metrics[0].points[0].at
        );
        assert!(
            restored
                .gpus
                .iter()
                .all(|gpu| gpu.metrics[1].points.is_empty())
        );
    }
    #[test]
    fn invalid_hardware_limit_uses_fixed_fallback() {
        for invalid in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            assert_eq!(
                axis_limit(invalid, FALLBACK_AXES.power),
                FALLBACK_AXES.power
            );
        }
        assert_eq!(axis_limit(Some(175.0), FALLBACK_AXES.power), 175.0);
    }
}
