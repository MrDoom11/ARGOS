use super::*;
use crate::apps::Resource;
use crate::watch::{
    APP_START, FRAME_TIME_INDEX, GPM_DRAM_INDEX, GPM_FP32_INDEX, GPM_TENSOR_INDEX,
    GPU_ACTIVITY_INDEX, GPU_BUSY_INDEX, GPU_LIMIT_START, GPU_POWER_INDEX, GPU_TEMPERATURE_INDEX,
    NVIDIA_DECODE_INDEX, NVIDIA_MEDIA_FIRST, PCIE_RX, PCIE_TX, PRESENT_WAIT_INDEX,
    RAM_AVAILABLE_INDEX, StorageSnapshot, VRAM_FREE_INDEX, VRAM_USED_INDEX,
};

const fn app_sensor(resource: Resource) -> usize {
    APP_START + resource as usize
}

pub(super) struct Preset {
    pub(super) name: &'static str,
    pub(super) icon: Icon,
    pub(super) description: &'static str,
    cells: Cells,
}

enum Cells {
    Singles(&'static [usize]),
    Developer,
}

pub(super) struct PresetLayout {
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) panels: Vec<Vec<usize>>,
}

pub(super) const PRESETS: [Preset; 7] = [
    Preset {
        name: "Visão geral",
        icon: Icon::Monitor,
        description: "Processamento, memória e tráfego de rede",
        cells: Cells::Singles(&[
            CPU_USAGE_INDEX,
            RAM_USED_INDEX,
            GPU_ACTIVITY_INDEX,
            NETWORK_DOWNLOAD_INDEX,
            NETWORK_UPLOAD_INDEX,
            VRAM_USED_INDEX,
        ]),
    },
    Preset {
        name: "Jogos",
        icon: Icon::Fps,
        description: "FPS, 1% Low e tempo por quadro",
        cells: Cells::Singles(&[
            FRAME_SENSOR_START,
            LOW_INDEX,
            FRAME_TIME_INDEX,
            GPU_BUSY_INDEX,
            CPU_USAGE_INDEX,
            RAM_USED_INDEX,
            GPU_ACTIVITY_INDEX,
            VRAM_USED_INDEX,
        ]),
    },
    Preset {
        name: "Streaming",
        icon: Icon::Video,
        description: "Upload, carga e codificação de vídeo",
        cells: Cells::Singles(&[
            NETWORK_UPLOAD_INDEX,
            CPU_USAGE_INDEX,
            GPU_ACTIVITY_INDEX,
            FRAME_SENSOR_START,
            RAM_USED_INDEX,
            NVIDIA_MEDIA_FIRST,
        ]),
    },
    Preset {
        name: "Temperatura e energia",
        icon: Icon::Cpu,
        description: "Temperaturas, potência e erros WHEA",
        cells: Cells::Singles(&[
            CPU_TEMPERATURE_INDEX,
            CPU_POWER_INDEX,
            THERMAL_INDEX,
            GPU_TEMPERATURE_INDEX,
            GPU_POWER_INDEX,
            WHEA_INDEX,
        ]),
    },
    Preset {
        name: "Rede",
        icon: Icon::Network,
        description: "Tráfego, ping, jitter e perda no jogo",
        cells: Cells::Singles(&[
            NETWORK_DOWNLOAD_INDEX,
            NETWORK_UPLOAD_INDEX,
            app_sensor(Resource::Network),
            GAME_LATENCY_INDEX,
            GAME_JITTER,
            GAME_LOSS,
        ]),
    },
    Preset {
        name: "Consumo por app",
        icon: Icon::Application,
        description: "Os três maiores consumidores por recurso",
        cells: Cells::Singles(&[
            app_sensor(Resource::Cpu),
            app_sensor(Resource::Ram),
            app_sensor(Resource::Disk),
            app_sensor(Resource::Gpu),
            app_sensor(Resource::Vram),
            app_sensor(Resource::Network),
        ]),
    },
    Preset {
        name: "Escolha do desenvolvedor",
        icon: Icon::Grid,
        description: "Grade 6 × 4 com até 40 sensores",
        cells: Cells::Developer,
    },
];

// The reference panel compares C: with Y:. Bind real volume IDs at application
// time and keep the same order for all four disk graphs.
fn developer_volumes(storage: &[StorageSnapshot]) -> Vec<&str> {
    let mut volumes: Vec<_> = storage.iter().collect();
    volumes.sort_by_key(
        |disk| match disk.label.split_once(':').map(|(drive, _)| drive) {
            Some("C") => 0,
            Some("Y") => 1,
            _ => 2,
        },
    );
    volumes
        .into_iter()
        .take(2)
        .map(|disk| disk.id.as_str())
        .collect()
}

impl Preset {
    pub(super) fn from_command(id: usize) -> Option<&'static Self> {
        PRESETS.get(id.checked_sub(PRESET_FIRST)?)
    }

    pub(super) fn is_developer(&self) -> bool {
        matches!(self.cells, Cells::Developer)
    }

    // Use the same slots as the sensor picker, including device-specific names
    // and colors. Never turn on another GPU or store its session-only ID.
    pub(super) fn layout(&self, app: &Window) -> PresetLayout {
        let primary = app.snapshot.as_ref().and_then(|snapshot| {
            let gpu = snapshot.gpus.first()?;
            let info = snapshot.gpu_devices.iter().find(|d| d.index == gpu.index)?;
            Some((gpu, info))
        });
        let resolve = |id| {
            if id >= CPU_USAGE_INDEX {
                return Some(id);
            }
            let (gpu, info) = primary?;
            let base = match id {
                NVIDIA_MEDIA_FIRST if self.is_developer() => gpu.encoder_index()?,
                NVIDIA_MEDIA_FIRST => gpu.encoder_index().unwrap_or(VRAM_USED_INDEX),
                NVIDIA_DECODE_INDEX => gpu.decoder_index()?,
                _ if gpu.has_sensor(id) => id,
                _ => return None,
            };
            if info.persistent && !gpu.preview {
                app.board.gpu_sensor_slot(&info.id, base)
            } else {
                Some(base)
            }
        };
        if let Cells::Singles(ids) = self.cells {
            let panels: Vec<_> = ids
                .iter()
                .copied()
                .filter_map(resolve)
                .map(|id| vec![id])
                .collect();
            return PresetLayout {
                columns: panels.len().div_ceil(2),
                rows: 2,
                panels,
            };
        }

        let storage = app.snapshot.as_ref().map_or(&[][..], |s| &s.storage);
        Self::developer_layout(&app.board, storage, resolve)
    }

    fn developer_layout(
        board: &Board,
        storage: &[StorageSnapshot],
        resolve: impl Fn(usize) -> Option<usize>,
    ) -> PresetLayout {
        let volumes = developer_volumes(storage);
        let disks = |key: &str| {
            let metric = STORAGE_SENSORS.iter().position(|sensor| sensor.0 == key);
            volumes
                .iter()
                .filter_map(|id| board.storage_sensor_slot(id, metric?))
                .collect()
        };
        // Preserve each position even when a GPU engine or a volume is missing.
        let cell = |ids: &[usize]| ids.iter().copied().filter_map(&resolve).collect();
        let panels = vec![
            // Row 1
            cell(&[CPU_TEMPERATURE_INDEX, GPU_TEMPERATURE_INDEX]),
            cell(&[CPU_USAGE_INDEX, BUSIEST_INDEX, GPU_ACTIVITY_INDEX]),
            cell(&[VRAM_FREE_INDEX, VRAM_USED_INDEX]),
            disks("storage-activity"),
            cell(&[FRAME_SENSOR_START]),
            cell(&[GAME_LATENCY_INDEX]),
            // Row 2
            cell(&[CPU_POWER_INDEX, GPU_POWER_INDEX]),
            cell(&[GPM_TENSOR_INDEX]),
            cell(&[RAM_USED_INDEX, RAM_AVAILABLE_INDEX]),
            disks("storage-write"),
            cell(&[FRAME_TIME_INDEX]),
            cell(&[GAME_JITTER]),
            // Row 3
            cell(&[NVIDIA_MEDIA_FIRST, NVIDIA_DECODE_INDEX]),
            cell(&[GPM_FP32_INDEX]),
            cell(&[PCIE_RX, PCIE_TX]),
            disks("storage-read"),
            cell(&[PRESENT_WAIT_INDEX]),
            cell(&[CUSTOM_PING_INDEX]),
            // Row 4
            cell(&[WHEA_INDEX]),
            cell(&[GPU_LIMIT_START + 1, GPU_LIMIT_START, THERMAL_INDEX]),
            cell(&[GPM_DRAM_INDEX]),
            disks("storage-read-ms"),
            cell(&[NETWORK_DOWNLOAD_INDEX, NETWORK_UPLOAD_INDEX]),
            cell(&[app_sensor(Resource::Cpu), app_sensor(Resource::Ram)]),
        ];
        PresetLayout {
            columns: 6,
            rows: 4,
            panels,
        }
    }

    pub(super) fn apply(&self, app: &mut Window) -> bool {
        let layout = self.layout(app);
        app.board.columns = layout.columns;
        app.board.rows = layout.rows;
        app.board.reset_panels(layout.panels);
        app.scroll_row = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn developer_layout_matches_the_rc2_groups_and_drive_order() {
        let mut board = Board::new([]);
        let mut disks = ["D: Data", "Y: Games", "C: System"].map(|label| {
            let id = format!("00000000-0000-0000-0000-{:012x}", label.as_bytes()[0]);
            for metric in 0..STORAGE_SENSOR_COUNT {
                board.register_storage_sensor(&id, metric);
            }
            StorageSnapshot {
                id,
                label: label.into(),
                metrics: Vec::new(),
            }
        });
        let layout = Preset::developer_layout(&board, &disks, Some);
        assert_eq!((layout.columns, layout.rows), (6, 4));
        board.reset_panels(layout.panels);
        let catalog: Vec<_> = crate::watch::sensor_catalog().collect();
        let mut merged = 0;
        let mut cells = Vec::new();
        for (i, panel) in board.panels.iter().enumerate() {
            let expected = match i {
                18 => Display::Counter,
                19 | 23 => Display::List,
                _ => Display::Graph,
            };
            assert_eq!(board.display(i), expected);
            assert!(board.supports(i, expected));
            if panel.len() > 1 && expected == Display::Graph {
                merged += 1;
            }
            let keys: Vec<_> = panel
                .iter()
                .enumerate()
                .map(|(j, &slot)| {
                    if let Some((volume, metric)) = board.storage_sensor(slot) {
                        assert_eq!(volume, disks[2 - j].id);
                        STORAGE_SENSORS[metric].0
                    } else {
                        catalog[slot].0
                    }
                })
                .collect();
            cells.push(keys.join(","));
        }
        assert_eq!(merged, 12);
        assert_eq!(
            cells,
            [
                "cpu-temperature,gpu-temperature",
                "cpu-usage,cpu-busiest,gpu-activity",
                "vram-free,vram-used",
                "storage-activity,storage-activity",
                "present-fps",
                "game-server-latency",
                "cpu-power,gpu-power",
                "gpm-tensor",
                "ram-used,ram-available",
                "storage-write,storage-write",
                "present-frametime",
                "game-jitter",
                "gpu-nvenc,gpu-nvdec",
                "gpm-fp32",
                "gpu-pcie-rx,gpu-pcie-tx",
                "storage-read,storage-read",
                "present-cpu-wait",
                "custom-ping",
                "whea-events",
                "gpu-thermal-cap,gpu-power-cap,cpu-thermal-cap",
                "gpm-dram-bandwidth",
                "storage-read-ms,storage-read-ms",
                "network-download,network-upload",
                "apps-cpu,apps-ram"
            ]
        );
        assert_eq!(developer_volumes(&disks[..1]), [disks[0].id.as_str()]);
        disks.swap(1, 2);
        assert_eq!(
            developer_volumes(&disks[..2]),
            [disks[1].id.as_str(), disks[0].id.as_str()]
        );
    }

    #[test]
    fn presets_prefer_graphs_even_over_existing_bars_values_and_lists() {
        let mut board = Board::new([
            CPU_USAGE_INDEX,
            FRAME_SENSOR_START,
            RAM_USED_INDEX,
            LOW_INDEX,
        ]);
        assert!(board.set_display(0, Display::Bar));
        assert!(board.set_display(1, Display::Value));
        assert!(board.group(3, 2));
        assert_eq!(board.display(2), Display::List);
        let monitor = Monitor::idle(Vec::new(), 1000, board.cpu_metrics());
        let mut app = Window::new(monitor, board, 96, Source::PortableExact);
        let original = app.board.clone();
        for preset in &PRESETS {
            app.board = original.clone();
            assert!(preset.apply(&mut app));
            for (index, cell) in app.board.panels.iter().enumerate() {
                if cell.is_empty() {
                    assert!(preset.is_developer());
                    continue;
                }
                let expected = match cell[0] {
                    _ if preset.is_developer() && cell.len() > 1 && matches!(index, 19 | 23) => {
                        Display::List
                    }
                    THERMAL_INDEX => Display::State,
                    WHEA_INDEX => Display::Counter,
                    id if crate::watch::APP_INDICES.contains(&id) => Display::Ranking,
                    _ => Display::Graph,
                };
                assert_eq!(
                    app.board.display(index),
                    expected,
                    "{} #{}",
                    preset.name,
                    index
                );
                assert_eq!(
                    app.board.supports(index, Display::Graph),
                    expected == Display::Graph
                );
            }
        }
    }

    #[test]
    #[ignore = "requires a working NVIDIA and Radeon device"]
    fn presets_follow_the_first_monitored_gpu_and_its_video_engine() {
        let board = Board::new(board::INITIAL_SENSORS);
        let monitor = Monitor::start(
            Vec::new(),
            200,
            board.cpu_metrics(),
            board.gpu_history_mask(),
        )
        .unwrap();
        monitor.set_frame_target(FrameTarget::Off);
        let mut app = Window::new(monitor, board, 96, Source::PortableExact);
        // Starting on a CPU-only layout must still offer a complete first
        // preset. Bind its generic slots only once the driver has chosen a GPU.
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            app.refresh();
            if app
                .snapshot
                .as_ref()
                .is_some_and(|s| s.gpus.first().is_some_and(|g| g.preview))
            {
                break;
            }
            assert!(Instant::now() < until, "prévia automática indisponível");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(PRESETS[0].apply(&mut app));
        assert!(app.board.contains(GPU_ACTIVITY_INDEX));
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            app.refresh();
            if app.board.panels.iter().flatten().any(|&slot| {
                app.board.gpu_sensor(slot).is_some_and(|(id, base)| {
                    id.starts_with("nvidia:GPU-") && base == GPU_ACTIVITY_INDEX
                })
            }) {
                break;
            }
            assert!(
                Instant::now() < until,
                "o preset não identificou a GPU automática"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        for primary in [GpuIndex::Nvidia(0), GpuIndex::Radeon(0)] {
            app.monitor
                .set_gpu_selections(vec![Selection::Index(primary)]);
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                app.refresh();
                if app
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.gpus.first())
                    .is_some_and(|g| !g.preview && g.index == primary)
                {
                    break;
                }
                assert!(Instant::now() < until, "GPU sem amostras: {primary:?}");
                std::thread::sleep(Duration::from_millis(50));
            }
            let snapshot = Arc::clone(app.snapshot.as_ref().unwrap());
            let info = snapshot
                .gpu_devices
                .iter()
                .find(|d| d.index == primary)
                .unwrap();
            let gpu = &snapshot.gpus[0];
            for preset in &PRESETS {
                let preview = preset.layout(&app);
                assert!(preset.apply(&mut app));
                assert_eq!(app.slots(), preview.panels.len());
                assert_eq!(app.board.panels, preview.panels);
                let Cells::Singles(ids) = preset.cells else {
                    assert_eq!((app.board.columns, app.board.rows), (6, 4));
                    assert_eq!(app.board.display(23), Display::List);
                    assert_eq!(app.board.display(18), Display::Counter);
                    for (index, cell) in preview.panels.iter().enumerate() {
                        if !cell.is_empty() {
                            assert!(app.board.supports(index, app.board.display(index)));
                        }
                        for &slot in cell {
                            if let Some((device, metric)) = app.board.gpu_sensor(slot) {
                                assert_eq!(device, info.id);
                                assert!(gpu.has_sensor(metric));
                            }
                        }
                    }
                    continue;
                };
                assert_eq!(preview.panels.len(), ids.len(), "{}", preset.name);
                for (index, panel) in preview.panels.into_iter().enumerate() {
                    assert_eq!(panel.len(), 1);
                    let slot = panel[0];
                    if app.board.supports(index, Display::Graph) {
                        assert_eq!(app.board.display(index), Display::Graph);
                    }
                    assert!(app.series_title(&snapshot, slot).is_some());
                    let base = ids[index];
                    if base < CPU_USAGE_INDEX {
                        let resolved = if info.persistent {
                            let (device, metric) = app.board.gpu_sensor(slot).unwrap();
                            assert_eq!(device, info.id);
                            metric
                        } else {
                            slot
                        };
                        assert!(gpu.has_sensor(resolved));
                        if base == NVIDIA_MEDIA_FIRST {
                            assert_eq!(resolved, gpu.encoder_index().unwrap_or(VRAM_USED_INDEX));
                        } else {
                            assert_eq!(resolved, base);
                        }
                    }
                }
            }
        }
    }
}
