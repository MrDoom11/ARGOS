//! Intel integrated and discrete GPUs via Windows. Match DXGI, WDDM and
//! performance counters by adapter LUID, never by GPU number or model name.
use std::collections::{HashMap, HashSet};
use std::ptr::null_mut;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows_sys::{
    Wdk::Graphics::Direct3D::*,
    Win32::{Foundation::LUID, System::Performance::*},
    core::w,
};

const MIB: f64 = 1_048_576.;

pub(crate) struct Adapter {
    pub name: String,
    pub bus: Option<String>,
    luid: LUID,
    dedicated: usize,
}

pub(crate) fn adapters() -> Result<Vec<Adapter>, String> {
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.map_err(|e| e.to_string())?;
    let mut adapters = Vec::new();
    for i in 0..64 {
        let Ok(gpu) = (unsafe { factory.EnumAdapters1(i) }) else {
            break;
        };
        let Ok(desc) = (unsafe { gpu.GetDesc1() }) else {
            continue;
        };
        if desc.VendorId != 0x8086 || desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue;
        }
        let luid = LUID {
            HighPart: desc.AdapterLuid.HighPart,
            LowPart: desc.AdapterLuid.LowPart,
        };
        let Some(handle) = Handle::open(luid) else {
            continue;
        };
        let end = desc
            .Description
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(desc.Description.len());
        adapters.push(Adapter {
            name: String::from_utf16_lossy(&desc.Description[..end])
                .trim()
                .to_owned(),
            bus: handle.bus(),
            luid,
            dedicated: desc.DedicatedVideoMemory,
        });
    }
    // Prefer the discrete board in the automatic selection on an Intel-only hybrid.
    adapters.sort_by_key(|a| std::cmp::Reverse(a.dedicated));
    Ok(adapters)
}

impl Adapter {
    pub fn open(&self) -> Result<Sampler, String> {
        let handle = Handle::open(self.luid).ok_or("GPU Intel indisponível no Windows")?;
        if self.bus.is_some() && self.bus != handle.bus() {
            return Err("A identidade da GPU Intel mudou".into());
        }
        let caps =
            unsafe { handle.query::<D3DKMT_ADAPTER_PERFDATACAPS>(KMTQAITYPE_ADAPTERPERFDATA_CAPS) };
        Ok(Sampler {
            handle,
            temperature_supported: caps
                .is_some_and(|c| c.TemperatureMax != 0 || c.TemperatureWarning != 0),
            counters: Counters::open(self.luid),
            total: (self.dedicated != 0).then_some(self.dedicated as f64 / MIB),
        })
    }
}

struct Handle(u32);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 });
        }
    }
}
impl Handle {
    fn open(luid: LUID) -> Option<Self> {
        let mut req = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            hAdapter: 0,
        };
        if unsafe { D3DKMTOpenAdapterFromLuid(&mut req) } != 0 {
            return None;
        }
        let h = Self(req.hAdapter);
        let count =
            unsafe { h.query::<D3DKMT_PHYSICAL_ADAPTER_COUNT>(KMTQAITYPE_PHYSICALADAPTERCOUNT) }?;
        (count.Count == 1).then_some(h)
    }
    fn bus(&self) -> Option<String> {
        let a = unsafe { self.query::<D3DKMT_ADAPTERADDRESS>(KMTQAITYPE_ADAPTERADDRESS) }?;
        Some(format!(
            "{:02x}:{:02x}.{}",
            a.BusNumber, a.DeviceNumber, a.FunctionNumber
        ))
    }
    // Each caller pairs the WDK query type with the corresponding structure.
    unsafe fn query<T: Default>(&self, kind: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
        let mut data = T::default();
        let mut req = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: kind,
            pPrivateDriverData: (&raw mut data).cast(),
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        (unsafe { D3DKMTQueryAdapterInfo(&mut req) } == 0).then_some(data)
    }
}

#[derive(Default, Debug)]
pub(crate) struct Sample {
    pub temperature: Option<f64>,
    pub activity: Option<f64>,
    pub dedicated: Option<f64>,
    pub total: Option<f64>,
    pub shared: Option<f64>,
    pub graphics_mhz: Option<f64>,
    pub memory_mhz: Option<f64>,
    pub video: [Option<f64>; 3],
}

impl Sample {
    fn adapter_data(
        &mut self,
        data: &D3DKMT_ADAPTER_PERFDATA,
        temperature: bool,
        supported: bool,
        memory: bool,
    ) {
        if temperature && (data.Temperature != 0 || supported) {
            self.temperature = Some(f64::from(data.Temperature) / 10.);
        }
        if memory && (data.MemoryFrequency != 0 || data.MaxMemoryFrequency != 0) {
            self.memory_mhz = Some(data.MemoryFrequency as f64 / 1e6);
        }
        // WDDM Power is relative. It cannot populate a watt sensor.
    }

    fn node_data(&mut self, node: &D3DKMT_NODE_PERFDATA) {
        if node.Frequency != 0 || node.MaxFrequency != 0 {
            self.graphics_mhz = Some(node.Frequency as f64 / 1e6);
        }
    }
}

pub(crate) struct Sampler {
    handle: Handle,
    counters: Result<Counters, u32>,
    temperature_supported: bool,
    pub total: Option<f64>,
}

impl Sampler {
    pub fn counter_error(&self) -> Option<u32> {
        self.counters.as_ref().err().copied()
    }
    pub fn read(
        &mut self,
        temperature: bool,
        graphics: bool,
        memory: bool,
        utilization_or_memory: bool,
    ) -> Sample {
        let mut sample = Sample {
            total: self.total,
            ..Sample::default()
        };
        if utilization_or_memory && let Ok(counters) = &mut self.counters {
            counters.read(&mut sample);
        }
        if (temperature || memory)
            && let Some(data) = unsafe {
                self.handle
                    .query::<D3DKMT_ADAPTER_PERFDATA>(KMTQAITYPE_ADAPTERPERFDATA)
            }
        {
            sample.adapter_data(&data, temperature, self.temperature_supported, memory);
        }
        if graphics
            && let Some(node) = unsafe {
                self.handle
                    .query::<D3DKMT_NODE_PERFDATA>(KMTQAITYPE_NODEPERFDATA)
            }
        {
            sample.node_data(&node);
        }
        sample
    }
}

struct Counters {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    dedicated: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
    id: String,
    buffer: Vec<u64>,
    engines: Engines,
}
impl Drop for Counters {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}
impl Counters {
    fn adapter_id(luid: LUID) -> String {
        format!(
            "luid_0x{:08x}_0x{:08x}_phys_0",
            luid.HighPart as u32, luid.LowPart
        )
    }
    fn memory(id: &str, name: &str, bytes: Option<f64>, out: &mut Option<f64>) {
        if name == id {
            *out = bytes.map(|v| v / MIB)
        }
    }
    fn open(luid: LUID) -> Result<Self, u32> {
        let mut query = null_mut();
        let status = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) };
        if status != 0 || query.is_null() {
            return Err(status);
        }
        let mut failure = 0;
        let mut counter = |path| {
            let mut c = null_mut();
            let status = unsafe { PdhAddEnglishCounterW(query, path, 0, &mut c) };
            if status == 0 {
                c
            } else {
                failure = status;
                null_mut()
            }
        };
        let counters = Self {
            query,
            engine: counter(w!(r"\GPU Engine(*)\Utilization Percentage")),
            dedicated: counter(w!(r"\GPU Adapter Memory(*)\Dedicated Usage")),
            shared: counter(w!(r"\GPU Adapter Memory(*)\Shared Usage")),
            id: Self::adapter_id(luid),
            buffer: Vec::new(),
            engines: Engines::default(),
        };
        if counters.engine.is_null() && counters.dedicated.is_null() && counters.shared.is_null() {
            return Err(failure);
        }
        unsafe { PdhCollectQueryData(query) };
        Ok(counters)
    }
    fn read(&mut self, sample: &mut Sample) {
        use crate::gpu_video::visit_values;
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return;
        }
        let id = &self.id;
        for (counter, slot) in [
            (self.dedicated, &mut sample.dedicated),
            (self.shared, &mut sample.shared),
        ] {
            if counter.is_null() {
                continue;
            }
            let mut mib = None;
            if visit_values(counter, &mut self.buffer, |name, v| {
                Self::memory(id, name, v, &mut mib);
            }) {
                *slot = mib;
            }
        }
        let engines = &mut self.engines;
        engines.nodes.clear();
        engines.seen.clear();
        if !self.engine.is_null()
            && visit_values(self.engine, &mut self.buffer, |name, value| {
                engines.record(id, name, value);
            })
        {
            engines.fill(sample)
        }
    }
}

#[derive(Default)]
struct Engines {
    nodes: HashMap<u32, (Option<usize>, Option<f64>)>,
    seen: HashSet<(u32, u32)>,
}
impl Engines {
    fn record(&mut self, id: &str, name: &str, value: Option<f64>) {
        let Some((pid, tail)) = name.strip_prefix("pid_").and_then(|s| s.split_once('_')) else {
            return;
        };
        let Some((node, kind)) = tail
            .strip_prefix(id)
            .and_then(|s| s.strip_prefix("_eng_"))
            .and_then(|s| s.split_once("_engtype_"))
        else {
            return;
        };
        let (Ok(pid), Ok(node)) = (pid.parse::<u32>(), node.parse::<u32>()) else {
            return;
        };
        let channel = crate::gpu_video::video_channel(kind);
        let (previous, usage) = self.nodes.entry(node).or_insert((channel, Some(0.)));
        if *previous != channel || !self.seen.insert((pid, node)) {
            *usage = None;
            return;
        }
        *usage = usage.zip(value).map(|(a, b)| a + b);
    }
    fn fill(&self, s: &mut Sample) {
        for &(channel, activity) in self.nodes.values() {
            if let Some(pct) = activity {
                s.activity = Some(s.activity.map_or(pct, |v| v.max(pct)));
                if let Some(i) = channel {
                    s.video[i] = Some(s.video[i].map_or(pct, |v| v.max(pct)));
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn hybrid(discrete: bool, sec: u32) -> Sample {
        let id = Counters::adapter_id(LUID {
            HighPart: 0,
            LowPart: if discrete { 0x211 } else { 0x112 },
        });
        let mut s = Sample {
            total: Some(if discrete { 8192. } else { 128. }),
            ..Default::default()
        };
        let mut engines = Engines::default();
        for (label, used, shared, load, media) in [
            (
                "luid_0x00000000_0x00000112_phys_0",
                80.,
                1536.,
                11.,
                "videodecode",
            ),
            (
                "luid_0x00000000_0x00000211_phys_0",
                4096.,
                96.,
                64.,
                "video encode 0",
            ),
        ] {
            if discrete && sec == 33 {
                continue;
            } // PDH failed, WDDM is still available.
            Counters::memory(&id, label, Some(used * 1048576.), &mut s.dedicated);
            Counters::memory(&id, label, Some(shared * 1048576.), &mut s.shared);
            for (pid, node, kind, usage) in
                [(42, 0, "3d", load), (77, 0, "3d", 6.), (77, 1, media, 35.)]
            {
                engines.record(
                    &id,
                    &format!("pid_{pid}_{label}_eng_{node}_engtype_{kind}"),
                    Some(usage),
                );
            }
        }
        engines.fill(&mut s);
        let data = D3DKMT_ADAPTER_PERFDATA {
            Temperature: if discrete {
                if sec == 22 { 1274 } else { 685 }
            } else {
                430
            },
            MemoryFrequency: if discrete { 2_000_000_000 } else { 0 },
            ..Default::default()
        };
        let node = D3DKMT_NODE_PERFDATA {
            Frequency: if discrete {
                2_450_000_000
            } else {
                1_150_000_000
            },
            ..Default::default()
        };
        s.adapter_data(&data, true, true, true);
        s.node_data(&node);
        s
    }

    #[test]
    fn synthetic_hybrid_separates_memory_and_engines_and_recovers_after_missing_counters() {
        let a = hybrid(false, 0);
        let b = hybrid(true, 0);
        assert_eq!(
            (a.dedicated, a.shared, a.activity),
            (Some(80.), Some(1536.), Some(35.))
        );
        assert_eq!(
            (b.dedicated, b.shared, b.activity),
            (Some(4096.), Some(96.), Some(70.))
        );
        assert_eq!(a.video, [None, Some(35.), None]);
        assert_eq!(b.video, [Some(35.), None, None]);
        assert_eq!((a.memory_mhz, a.graphics_mhz), (None, Some(1150.)));
        assert_eq!((b.memory_mhz, b.graphics_mhz), (Some(2000.), Some(2450.)));
        let gap = hybrid(true, 33);
        assert_eq!(
            (gap.temperature, gap.dedicated, gap.activity),
            (Some(68.5), None, None)
        );
        assert_eq!(hybrid(true, 34).activity, Some(70.));
        let mut empty = Sample::default();
        empty.adapter_data(&Default::default(), true, false, true);
        empty.node_data(&Default::default());
        assert_eq!(
            (empty.temperature, empty.memory_mhz, empty.graphics_mhz),
            (None, None, None)
        );
    }
    #[test]
    #[ignore = "requires real Windows GPU adapter and engine counters"]
    fn live_windows_gpu_counters_by_adapter_luid() {
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.unwrap();
        let mut found = 0;
        for i in 0..64 {
            let Ok(gpu) = (unsafe { factory.EnumAdapters1(i) }) else {
                break;
            };
            let desc = unsafe { gpu.GetDesc1() }.unwrap();
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let luid = LUID {
                HighPart: desc.AdapterLuid.HighPart,
                LowPart: desc.AdapterLuid.LowPart,
            };
            let handle = Handle::open(luid).unwrap();
            println!("Adaptador {:04x}, PCI {:?}", desc.VendorId, handle.bus());
            let mut counters =
                Counters::open(luid).unwrap_or_else(|code| panic!("PDH 0x{code:08X}"));
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_millis(250));
                let mut s = Sample::default();
                counters.read(&mut s);
                if s.dedicated.is_some() && s.shared.is_some() && s.activity.is_some() {
                    println!(
                        "PCI {:?} {:04x} {} {s:?}",
                        handle.bus(),
                        desc.VendorId,
                        counters.id
                    );
                    found += 1;
                    break;
                }
            }
        }
        assert!(found > 0);
    }

    #[test]
    fn engines_sum_per_node_and_keep_adapter_and_media_separate() {
        let mut e = Engines::default();
        let a = "luid_0x00000000_0x00000abc_phys_0";
        for (pid, node, label, value) in [
            (1, 0, "3d", 41.),
            (2, 0, "3d", 25.),
            (1, 1, "videoencode", 17.),
            (2, 2, "videodecode", 40.),
            (3, 3, "copy", 21.),
        ] {
            e.record(
                a,
                &format!("pid_{pid}_{a}_eng_{node}_engtype_{label}"),
                Some(value),
            );
        }
        e.record(
            a,
            "pid_2_luid_0x00000000_0x00000abc_phys_1_eng_2_engtype_3d",
            Some(99.),
        );
        e.record(
            a,
            "pid_2_luid_0x00000000_0x00000def_phys_0_eng_2_engtype_3d",
            Some(99.),
        );
        let mut s = Sample::default();
        e.fill(&mut s);
        assert_eq!(s.activity, Some(66.));
        assert_eq!(s.video, [Some(17.), Some(40.), None]);
    }
}
