use super::{Applications, Gpu, MIB, Ranking, Resource, Vram};
use crate::gpu_video::visit_values;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Performance::{
    PDH_HCOUNTER, PDH_HQUERY, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhOpenQueryW,
};
use windows_sys::core::w;

#[derive(Default)]
pub(super) struct Sampler {
    counters: [Counter; 2],
}

impl Sampler {
    pub(super) fn retain(&mut self, mask: u8) {
        for (counter, resource) in self.counters.iter_mut().zip([Gpu, Vram]) {
            if mask & resource.bit() == 0 {
                *counter = Counter::default();
            }
        }
    }

    pub(super) fn sample(
        &mut self,
        mask: u8,
        apps: &mut Applications,
        mut store: impl FnMut(Resource, Ranking),
    ) {
        for (counter, resource) in self.counters.iter_mut().zip([Gpu, Vram]) {
            if mask & resource.bit() == 0 {
                continue;
            }
            store(resource, counter.read(resource, apps));
        }
    }
}

#[derive(Default)]
struct Counter {
    query: Option<Query>,
    retry: Option<Instant>,
    buffer: Vec<u64>,
}

struct Query {
    handle: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.handle) };
    }
}

impl Query {
    fn open(resource: Resource) -> Option<Self> {
        let mut handle = null_mut();
        if unsafe { PdhOpenQueryW(null(), 0, &mut handle) } != 0 || handle.is_null() {
            return None;
        }
        let mut query = Self {
            handle,
            counter: null_mut(),
        };
        let path = match resource {
            Gpu => w!(r"\GPU Engine(*)\Utilization Percentage"),
            Vram => w!(r"\GPU Process Memory(*)\Dedicated Usage"),
            _ => return None,
        };
        if unsafe { PdhAddEnglishCounterW(handle, path, 0, &mut query.counter) } != 0
            || query.counter.is_null()
        {
            return None;
        }
        Some(query)
    }
}

impl Counter {
    fn read(&mut self, resource: Resource, apps: &mut Applications) -> Ranking {
        let now = Instant::now();
        let first = self.query.is_none();
        if first && self.retry.is_none_or(|t| now >= t) {
            self.retry = Some(now + Duration::from_secs(5));
            self.query = Query::open(resource);
        }
        let Some(query) = &self.query else {
            return Ranking::Unavailable;
        };
        if unsafe { PdhCollectQueryData(query.handle) } != 0 {
            self.query = None;
            self.retry = Some(now + Duration::from_secs(5));
            return Ranking::Unavailable;
        }
        if first && resource == Gpu {
            return Ranking::Pending;
        }
        let mut values = Values::default();
        let ok = visit_values(query.counter, &mut self.buffer, |name, value| {
            if let Some(value) = value {
                values.record(apps, resource, name, value);
            }
        });
        if !ok || !values.valid {
            return Ranking::Unavailable;
        }
        apps.rank(resource)
    }
}

#[derive(Default)]
struct Values {
    valid: bool,
    // (app, adapter LUID, physical GPU, engine)
    engines: HashMap<(usize, u64, u32, u32), f64>,
}

impl Values {
    fn record(&mut self, apps: &mut Applications, resource: Resource, name: &str, value: f64) {
        let Some((pid, adapter, physical, engine)) = parse(name) else {
            return;
        };
        let Some(&id) = apps.pids.get(&pid) else {
            return;
        };
        let usage = &mut apps.apps[id].usage[resource as usize];
        if let Some(row) = apps.recording.as_mut().and_then(|rows| rows.get_mut(&pid)) {
            let level = &mut row.usage[resource as usize];
            match (resource, engine) {
                (Vram, None) => {
                    *level.get_or_insert(0.0) += value / MIB;
                    row.adapters.push((adapter, physical, value / MIB));
                }
                (Gpu, Some(_)) => *level = Some(level.unwrap_or(0.0).max(value).min(100.0)),
                _ => {}
            }
        }
        match (resource, engine) {
            (Vram, None) => *usage += value / MIB,
            (Gpu, Some(node)) => {
                // Multiple engines can run in parallel. Sum the app's PIDs on each
                // engine, then report the busiest one, never the sum across engines.
                if value > 0.0 {
                    let total = self
                        .engines
                        .entry((id, adapter, physical, node))
                        .or_default();
                    *total += value;
                    *usage = usage.max(*total);
                }
            }
            _ => return,
        }
        self.valid = true;
    }
}

fn parse(name: &str) -> Option<(u32, u64, u32, Option<u32>)> {
    let (pid, tail) = name.strip_prefix("pid_")?.split_once("_luid_")?;
    let (luid, tail) = tail.split_once("_phys_")?;
    let (high, low) = luid.split_once('_')?;
    let hex = |s: &str| {
        u32::from_str_radix(s.strip_prefix("0x")?, 16)
            .ok()
            .map(u64::from)
    };
    let adapter = (hex(high)? << 32) | hex(low)?;
    let (physical, engine) = match tail.split_once("_eng_") {
        Some((physical, engine)) => (
            physical,
            Some(engine.split_once("_engtype_")?.0.parse().ok()?),
        ),
        None => (tail, None),
    };
    Some((pid.parse().ok()?, adapter, physical.parse().ok()?, engine))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sums_matching_engines_only_and_keeps_dedicated_memory_separate() {
        let mut apps = Applications::default();
        let app = apps.register(1, "Browser.exe".into());
        apps.register(2, "browser.exe".into());
        apps.recording = Some(HashMap::from([
            (1, Default::default()),
            (2, Default::default()),
        ]));
        let mut values = Values::default();
        for (pid, gpu, node, load) in [
            (1, 1, 2, 20.),
            (2, 1, 2, 25.),
            (1, 1, 3, 30.),
            (1, 2, 2, 40.),
        ] {
            values.record(
                &mut apps,
                Gpu,
                &format!("pid_{pid}_luid_0x0_0x{gpu}_phys_0_eng_{node}_engtype_3d"),
                load,
            );
        }
        values.record(&mut apps, Vram, "pid_2_luid_0x0_0x1_phys_0", 100.0 * MIB);
        values.record(&mut apps, Vram, "pid_1_luid_0x0_0x1_phys_0", 20.0 * MIB);
        assert_eq!(apps.apps[app].usage[Gpu as usize], 45.0);
        assert_eq!(apps.apps[app].usage[Vram as usize], 120.0);
        let rows = apps.recording.as_ref().unwrap();
        assert_eq!(rows[&1].usage[Gpu as usize], Some(40.));
        assert_eq!(rows[&2].usage[Gpu as usize], Some(25.));
        assert_eq!(rows[&1].usage[Vram as usize], Some(20.));
        assert_eq!(rows[&2].usage[Vram as usize], Some(100.));
        assert_eq!(rows[&1].adapters, [(1, 0, 20.)]);
        values.record(&mut apps, Vram, "pid_1_luid_0x0_0x2_phys_0", 5.0 * MIB);
        let row = &apps.recording.as_ref().unwrap()[&1];
        assert_eq!(row.adapters, [(1, 0, 20.), (2, 0, 5.)]);
        assert_eq!(row.usage[Vram as usize], Some(25.));
        assert!(parse("pid_1_luid_0x0_0x1_phys_0#1").is_none());
    }
}
