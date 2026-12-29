//! Read-only Windows battery class queries. Poll in a separate thread only
//! while a power sensor is selected. No WMI, subprocesses or elevated service.
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::*,
    System::{IO::DeviceIoControl, Power::*},
};
use windows_sys::core::GUID;

mod charger;
pub(crate) const PERIOD: Duration = Duration::from_secs(1);
pub(crate) const CHARGER: usize = 12;
const HID: usize = CHARGER + 1;
pub(crate) const SENSORS: [(&str, &str, &str, f64); 16] = [
    ("battery-level", "Nível da bateria", "%", 100.),
    ("battery-voltage", "Tensão da bateria", " V", 24.),
    ("battery-current", "Corrente da bateria", " A", 10.),
    ("battery-power", "Potência da bateria", " W", 100.),
    ("battery-discharge", "Consumo da bateria", " W", 100.),
    ("battery-charge", "Potência de carga da bateria", " W", 100.),
    ("battery-energy", "Energia restante da bateria", " Wh", 100.),
    ("battery-full", "Capacidade de carga completa", " Wh", 100.),
    (
        "battery-design",
        "Capacidade de projeto da bateria",
        " Wh",
        100.,
    ),
    (
        "battery-health",
        "Saúde da bateria por capacidade",
        "%",
        100.,
    ),
    ("battery-cycles", "Ciclos da bateria", " ciclos", 1000.),
    ("battery-charging", "Bateria em carga", "", 1.),
    ("charger-online", "Alimentação externa", "", 1.),
    ("charger-voltage", "Tensão do carregador HID", " V", 48.),
    ("charger-current", "Corrente do carregador HID", " A", 10.),
    (
        "charger-power",
        "Potência ativa do carregador HID",
        " W",
        200.,
    ),
];
pub(crate) const COUNT: usize = SENSORS.len();
pub(crate) type Values = [Option<f64>; COUNT];

// Each reader is owned by its worker. Dropping the receiver stops the worker
// even if it was blocked sending its last sample. A slow driver cannot stall FPS.
pub(crate) struct Worker {
    rx: mpsc::Receiver<(Instant, Values)>,
    _stop: mpsc::Sender<()>,
    hid: bool,
}
impl Worker {
    pub(crate) fn start(mask: u32) -> Option<Self> {
        let hid = mask >> HID != 0;
        let (tx, rx) = mpsc::sync_channel(1);
        let (stop, stopped) = mpsc::channel();
        let collector = thread::current();
        thread::Builder::new()
            .name("argos-energia".into())
            .spawn(move || {
                let mut source = Source::default();
                let mut cadence = crate::telemetry::Cadence::new(Instant::now(), PERIOD);
                loop {
                    let started = Instant::now();
                    let values = source.read(hid);
                    let measured = Instant::now();
                    if tx.send((measured, values)).is_err() {
                        return;
                    }
                    collector.unpark();
                    let now = Instant::now();
                    cadence.complete_poll(started, now);
                    if !matches!(
                        stopped.recv_timeout(cadence.deadline().saturating_duration_since(now)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return;
                    }
                }
            })
            .ok()?;
        Some(Self {
            rx,
            _stop: stop,
            hid,
        })
    }
    pub(crate) fn matches(&self, mask: u32) -> bool {
        self.hid == (mask >> HID != 0)
    }
    pub(crate) fn poll(&self) -> Result<(Instant, Values), mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}
pub(crate) fn present() -> bool {
    let mut system = SYSTEM_POWER_STATUS::default();
    unsafe {
        GetSystemPowerStatus(&mut system) != 0
            && system.BatteryFlag != 255
            && system.BatteryFlag & 128 == 0
    }
}

pub(crate) fn report() {
    if !present() {
        return;
    }
    let values = Source::default().read(true);
    println!("\nBateria e carregamento");
    for ((_, name, unit, _), value) in SENSORS.into_iter().zip(values) {
        if let Some(v) = value {
            if unit.is_empty() {
                println!("  {name}: {}", if v == 1. { "sim" } else { "não" })
            } else {
                println!("  {name}: {v:.2}{unit}")
            }
        }
    }
}

// Configuration Manager returns a MULTI_SZ. Keep the NUL for Win32 calls.
fn paths(guid: &GUID) -> Vec<Vec<u16>> {
    for _ in 0..3 {
        let mut len = 0;
        if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, guid, null(), 0) } != CR_SUCCESS
            || !(2..=1_048_576).contains(&len)
        {
            break;
        }
        let mut names = vec![0u16; len as usize];
        match unsafe { CM_Get_Device_Interface_ListW(guid, null(), names.as_mut_ptr(), len, 0) } {
            CR_BUFFER_SMALL => continue,
            CR_SUCCESS => {
                return names
                    .split_inclusive(|c| *c == 0)
                    .take_while(|s| s.len() > 1 && s.last() == Some(&0))
                    .map(<[u16]>::to_vec)
                    .collect();
            }
            _ => break,
        }
    }
    Vec::new()
}
fn open(path: &[u16], access: u32) -> Option<File> {
    let name = OsString::from_wide(path.strip_suffix(&[0])?);
    OpenOptions::new()
        .access_mode(access)
        .share_mode(3)
        .open(name)
        .ok()
}

// Callers supply only the fixed-size native battery IOCTL layouts.
unsafe fn query<I, O: Default>(file: &File, code: u32, input: &I) -> Option<O> {
    let mut output = O::default();
    let mut n = 0;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            std::ptr::from_ref(input).cast(),
            size_of::<I>() as u32,
            (&raw mut output).cast(),
            size_of::<O>() as u32,
            &mut n,
            null_mut(),
        )
    };
    (ok != 0 && n as usize == size_of::<O>()).then_some(output)
}
struct Pack {
    file: File,
    tag: u32,
    info: BATTERY_INFORMATION,
}
impl Pack {
    fn open(path: &[u16]) -> Option<Self> {
        let file = open(path, windows_sys::Win32::Foundation::GENERIC_READ)?;
        let tag: u32 = unsafe { query(&file, IOCTL_BATTERY_QUERY_TAG, &0u32) }?;
        if tag == BATTERY_TAG_INVALID {
            return None;
        }
        let request = BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: BatteryInformation,
            AtRate: 0,
        };
        let info: BATTERY_INFORMATION =
            unsafe { query(&file, IOCTL_BATTERY_QUERY_INFORMATION, &request) }?;
        Some(Self { file, tag, info })
    }
    fn system_battery(&self) -> bool {
        self.info.Capabilities & (BATTERY_SYSTEM_BATTERY | BATTERY_IS_SHORT_TERM)
            == BATTERY_SYSTEM_BATTERY
    }
    fn status(&self) -> Option<BATTERY_STATUS> {
        let wait = BATTERY_WAIT_STATUS {
            BatteryTag: self.tag,
            Timeout: 0,
            ..Default::default()
        };
        unsafe { query(&self.file, IOCTL_BATTERY_QUERY_STATUS, &wait) }
    }
}

#[derive(Default)]
struct Source {
    refresh: Option<Instant>,
    packs: Vec<Pack>,
    only_peripherals: bool,
    charger: Option<charger::Charger>,
    last_ac: Option<u8>,
}
impl Source {
    fn read(&mut self, with_hid: bool) -> Values {
        let mut system = SYSTEM_POWER_STATUS::default();
        let ok = unsafe { GetSystemPowerStatus(&mut system) } != 0;
        let ac = ok.then_some(system.ACLineStatus).filter(|v| *v <= 1);
        let now = Instant::now();
        if self.refresh.is_none_or(|t| now >= t) || ac != self.last_ac {
            let batteries = paths(&GUID_DEVICE_BATTERY);
            self.packs = batteries
                .iter()
                .filter_map(|path| Pack::open(path))
                .collect();
            // GetSystemPowerStatus can report a UPS as a battery. Only fall
            // back to it when a notebook pack has not been ruled out.
            let identified_all = !batteries.is_empty() && self.packs.len() == batteries.len();
            self.packs.retain(Pack::system_battery);
            self.only_peripherals = identified_all && self.packs.is_empty();
            self.charger = if with_hid && ac != Some(0) {
                charger::Charger::find()
            } else {
                None
            };
            self.refresh = Some(now + Duration::from_secs(30));
            self.last_ac = ac;
        }
        let mut data = [None; COUNT];
        let states: Option<Vec<_>> = self
            .packs
            .iter()
            .map(|p| p.status().map(|s| (p.info, s)))
            .collect();
        if let Some(packs) = states {
            data = measure(&packs);
        } else {
            // The tag can expire when the pack is replaced. Never reuse its data.
            let retry = now + Duration::from_secs(5);
            self.refresh = Some(self.refresh.map_or(retry, |next| next.min(retry)));
        }
        if !self.packs.is_empty()
            || (!self.only_peripherals
                && ok
                && system.BatteryFlag != 255
                && system.BatteryFlag & 128 == 0)
        {
            if ok && system.BatteryLifePercent <= 100 && data[0].is_none() {
                data[0] = Some(f64::from(system.BatteryLifePercent));
            }
            if let Some(v) = ac {
                data[CHARGER] = Some(f64::from(v))
            }
            if ok && system.BatteryFlag != 255 && data[11].is_none() {
                data[11] = Some(f64::from(system.BatteryFlag & 8 != 0));
            }
        }
        if let Some(charger) = &mut self.charger {
            data[HID..].copy_from_slice(&charger.read());
        }
        data
    }
}

fn measure(packs: &[(BATTERY_INFORMATION, BATTERY_STATUS)]) -> Values {
    let mut data = [None; COUNT];
    if packs.is_empty() {
        return data;
    }
    let absolute = packs
        .iter()
        .all(|(info, _)| info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0);
    // Relative units are only comparable inside the same battery.
    let capacity = |get: fn(&BATTERY_INFORMATION, &BATTERY_STATUS) -> u32| -> Option<f64> {
        if !absolute && packs.len() != 1 {
            return None;
        }
        packs
            .iter()
            .map(|(info, state)| {
                let value = get(info, state);
                (value != BATTERY_UNKNOWN_CAPACITY).then_some(f64::from(value))
            })
            .sum()
    };
    let remaining = capacity(|_, s| s.Capacity);
    let full = capacity(|i, _| i.FullChargedCapacity).filter(|c| *c > 0.);
    let design = capacity(|i, _| i.DesignedCapacity).filter(|c| *c > 0.);
    let ratio = |a: Option<f64>, b| a.zip(b).map(|(x, y)| x * 100. / y);
    data[0] = ratio(remaining, full);
    data[9] = ratio(full, design);
    data[11] = Some(f64::from(
        packs
            .iter()
            .any(|(_, s)| s.PowerState & BATTERY_CHARGING != 0),
    ));
    data[CHARGER] = Some(f64::from(
        packs
            .iter()
            .any(|(_, s)| s.PowerState & BATTERY_POWER_ON_LINE != 0),
    ));
    if let [(info, state)] = packs {
        if !matches!(state.Voltage, 0 | BATTERY_UNKNOWN_VOLTAGE) {
            data[1] = Some(f64::from(state.Voltage) / 1000.)
        }
        if info.CycleCount != 0 && info.CycleCount != u32::MAX {
            data[10] = Some(f64::from(info.CycleCount))
        }
    }
    if absolute {
        data[6..9].copy_from_slice(&[remaining, full, design].map(|c| c.map(|mwh| mwh / 1000.)));
        let rate = |select: fn(f64) -> f64| {
            packs
                .iter()
                .map(|(_, state)| {
                    (state.Rate as u32 != BATTERY_UNKNOWN_RATE)
                        .then(|| select(f64::from(state.Rate) / 1000.))
                })
                .sum::<Option<f64>>()
        };
        data[3] = rate(|w| w);
        data[2] = data[3].zip(data[1]).map(|(w, v)| w / v);
        data[4] = rate(|w| (-w).max(0.));
        data[5] = rate(|w| w.max(0.));
    }
    data
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn simulated_worker() -> (Worker, mpsc::SyncSender<(Instant, Values)>) {
        let (tx, rx) = mpsc::sync_channel(1);
        let (stop, _) = mpsc::channel();
        (
            Worker {
                rx,
                _stop: stop,
                hid: true,
            },
            tx,
        )
    }

    // 60 seconds at 1 Hz. Feed battery driver units, not precomputed dashboard values.
    pub(crate) fn laptop(sec: u32) -> Values {
        let (mut info, mut state) = pack();
        info.Capabilities = BATTERY_SYSTEM_BATTERY;
        let (status, rate, capacity, charger) = match sec {
            0..=20 => (BATTERY_DISCHARGING, -36000, 27000 - 10 * sec, None),
            21..=40 => (
                BATTERY_POWER_ON_LINE | BATTERY_CHARGING,
                18000,
                26800 + 5 * (sec - 20),
                Some(60),
            ),
            41..=50 => (BATTERY_POWER_ON_LINE, 0, 26900, Some(18)),
            51 => return measure(&[]),
            _ => (BATTERY_DISCHARGING, -36000, 26900 - 10 * (sec - 50), None),
        };
        state.PowerState = status;
        state.Rate = rate;
        state.Capacity = capacity;
        let mut values = measure(&[(info, state)]);
        if let Some(watts) = charger {
            values[HID..].copy_from_slice(&charger::tests::fixture(Some(watts)));
        }
        values
    }

    #[test]
    fn synthetic_battery_keeps_zero_unknown_and_multiple_packs_distinct() {
        let (info, mut state) = pack();
        state.Voltage = 0;
        let low = measure(&[(info, state)]);
        assert_eq!(low[1..4], [None, None, Some(-24.)]);
        state.Voltage = 12000;
        state.Rate = BATTERY_UNKNOWN_RATE as i32;
        assert_eq!(
            measure(&[(info, state)])[1..6],
            [Some(12.), None, None, None, None]
        );
        state.Rate = 12000;
        state.PowerState = BATTERY_CHARGING | BATTERY_POWER_ON_LINE;
        let both = measure(&[pack(), (info, state)]);
        assert_eq!(
            both[1..7],
            [None, None, Some(-12.), Some(24.), Some(12.), Some(54.)]
        );
        assert_eq!(both[10..13], [None, Some(1.), Some(1.)]);
        assert_eq!(laptop(21)[HID..], [Some(20.), Some(3.), Some(60.)]);
        assert_eq!(laptop(41)[HID..], [Some(20.), Some(0.9), Some(18.)]);
        assert_eq!(laptop(51), [None; COUNT]);
        assert_eq!(laptop(52)[HID..], [None; 3]);
    }
    fn pack() -> (BATTERY_INFORMATION, BATTERY_STATUS) {
        (
            BATTERY_INFORMATION {
                DesignedCapacity: 60000,
                FullChargedCapacity: 54000,
                CycleCount: 212,
                ..Default::default()
            },
            BATTERY_STATUS {
                PowerState: BATTERY_DISCHARGING,
                Capacity: 27000,
                Voltage: 12000,
                Rate: -24000,
            },
        )
    }
    #[test]
    fn converts_discharge_and_charge_without_assuming_charger_input() {
        let (i, mut s) = pack();
        let v = measure(&[(i, s)]);
        assert_eq!(
            &v[..12],
            &[50., 12., -2., -24., 24., 0., 27., 54., 60., 90., 212., 0.].map(Some)
        );
        s.Rate = 12000;
        s.PowerState = BATTERY_CHARGING | BATTERY_POWER_ON_LINE;
        let v = measure(&[(i, s)]);
        assert_eq!(v[2..6], [Some(1.), Some(12.), Some(0.), Some(12.)]);
        assert_eq!(&v[11..], &[Some(1.), Some(1.), None, None, None]);
    }
    #[test]
    fn missing_relative_and_multiple_packs_do_not_invent_values() {
        assert_eq!(measure(&[]), [None; COUNT]);
        let (mut i, mut s) = pack();
        let v = measure(&[pack(), pack()]);
        assert_eq!(v[0..4], [Some(50.), None, None, Some(-48.)]);
        s.Rate = BATTERY_UNKNOWN_RATE as i32;
        s.Voltage = BATTERY_UNKNOWN_VOLTAGE;
        s.Capacity = BATTERY_UNKNOWN_CAPACITY;
        assert_eq!(measure(&[(i, s)])[..6], [None; 6]);
        i.Capabilities = BATTERY_CAPACITY_RELATIVE;
        let v = measure(&[(i, pack().1)]);
        assert_eq!(v[0], Some(50.));
        assert_eq!(v[2..9], [None; 7]);
        assert_eq!(measure(&[pack(), (i, pack().1)])[0], None);
    }
}
