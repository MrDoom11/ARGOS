//! USB HID Power Device page, tables 4.1.1 and 4.1.2.
//! Accept measured quantities inside an unambiguous Charger collection.
//! No control/output requests or nominal/configured ratings.
use super::{AsRawHandle, File, open, paths};
use windows_sys::Win32::Devices::{
    DeviceAndDriverInstallation::{CM_Get_Device_Interface_PropertyW, CR_SUCCESS},
    HumanInterfaceDevice::*,
    Properties::DEVPROP_TYPE_UINT16,
};

const POWER: u16 = 0x84;
const CHARGER: u16 = 0x14;
const VOLTAGE: u16 = 0x30;
const CURRENT: u16 = 0x31;
const ACTIVE_POWER: u16 = 0x34;

fn power_device(path: &[u16]) -> bool {
    let (mut value, mut kind, mut size) = (0u16, 0, 2);
    let status = unsafe {
        CM_Get_Device_Interface_PropertyW(
            path.as_ptr(),
            &DEVPKEY_DeviceInterface_HID_UsagePage,
            &mut kind,
            (&raw mut value).cast(),
            &mut size,
            0,
        )
    };
    status == CR_SUCCESS && kind == DEVPROP_TYPE_UINT16 && size == 2 && value == POWER
}

struct Descriptor(PHIDP_PREPARSED_DATA);
impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe {
            HidD_FreePreparsedData(self.0);
        }
    }
}

struct Field {
    id: u8,
    link: u16,
    usage: u16,
    index: usize,
    factor: f64,
}
impl Field {
    fn apply(&self, sample: &mut [Option<f64>; 3], status: i32, value: i32) {
        if status == HIDP_STATUS_SUCCESS {
            sample[self.index] = Some(f64::from(value) * self.factor);
        }
    }
}
fn measure(usage: u16, unit: u32, exp: u32) -> Option<(usize, f64)> {
    // HID uses grams and centimetres. V and W both carry a 10^-7 factor.
    let (index, base) = match (usage, unit) {
        (VOLTAGE, 0x00f0d121) => (0, 7),
        (CURRENT, 0x00100001) => (1, 0),
        (ACTIVE_POWER, 0xd121) => (2, 7),
        _ => return None,
    };
    let exponent = ((exp & 15) as i32 ^ 8) - 8;
    Some((index, 10f64.powi(exponent - base)))
}

fn charger_node(nodes: &[HIDP_LINK_COLLECTION_NODE], mut link: u16) -> Option<u16> {
    for _ in 0..nodes.len() {
        let n = nodes.get(link as usize)?;
        match (n.LinkUsagePage, n.LinkUsage) {
            (POWER, CHARGER) => return Some(link),
            (POWER, 0x12 | 0x1a) => return None, // battery or separate AC input
            _ if link == 0 => break,
            _ => link = n.Parent,
        }
    }
    None
}
pub(super) struct Charger {
    file: File,
    descriptor: Descriptor,
    fields: Vec<Field>,
    report: Vec<u8>,
}
impl Charger {
    pub(super) fn find() -> Option<Self> {
        let mut guid = windows_sys::core::GUID::default();
        unsafe { HidD_GetHidGuid(&mut guid) };
        let mut devices = paths(&guid)
            .into_iter()
            .filter(|path| power_device(path))
            .filter_map(|path| Self::open(&path));
        let device = devices.next()?;
        devices.next().is_none().then_some(device)
    }
    fn open(path: &[u16]) -> Option<Self> {
        // Zero access is sufficient for feature reports, no keyboard/mouse input.
        let file = open(path, 0)?;
        let mut data = 0;
        if !unsafe { HidD_GetPreparsedData(file.as_raw_handle(), &mut data) } {
            return None;
        }
        let descriptor = Descriptor(data);
        let mut caps = HIDP_CAPS::default();
        if unsafe { HidP_GetCaps(data, &mut caps) } != HIDP_STATUS_SUCCESS
            || caps.UsagePage != POWER
            || !matches!(caps.Usage, 0x05 | 0x10 | CHARGER)
            || caps.FeatureReportByteLength == 0
            || caps.NumberFeatureValueCaps == 0
            || caps.NumberLinkCollectionNodes == 0
        {
            return None;
        }
        let mut links = u32::from(caps.NumberLinkCollectionNodes);
        let mut nodes = vec![HIDP_LINK_COLLECTION_NODE::default(); links as usize];
        if unsafe { HidP_GetLinkCollectionNodes(nodes.as_mut_ptr(), &mut links, data) }
            != HIDP_STATUS_SUCCESS
        {
            return None;
        }
        let mut n = caps.NumberFeatureValueCaps;
        let mut values = vec![HIDP_VALUE_CAPS::default(); n as usize];
        if unsafe { HidP_GetValueCaps(HidP_Feature, values.as_mut_ptr(), &mut n, data) }
            != HIDP_STATUS_SUCCESS
        {
            return None;
        }
        let fields = Self::fields(nodes.get(..links as usize)?, values.get(..n as usize)?)?;
        Some(Self {
            file,
            descriptor,
            fields,
            report: vec![0; caps.FeatureReportByteLength as usize],
        })
    }
    fn fields(
        nodes: &[HIDP_LINK_COLLECTION_NODE],
        values: &[HIDP_VALUE_CAPS],
    ) -> Option<Vec<Field>> {
        let mut fields = Vec::<Field>::new();
        let mut charger = None;
        for cap in values {
            if cap.UsagePage != POWER
                || cap.IsAlias
                || !cap.IsAbsolute
                || cap.IsRange
                || cap.ReportCount != 1
            {
                continue;
            }
            let Some(node) = charger_node(nodes, cap.LinkCollection) else {
                continue;
            };
            // IsRange is false, so NotRange contains this control's usage.
            let usage = unsafe { cap.Anonymous.NotRange.Usage };
            let Some((index, factor)) = measure(usage, cap.Units, cap.UnitsExp) else {
                continue;
            };
            if charger.replace(node).is_some_and(|prev| prev != node)
                || fields.iter().any(|f| f.index == index)
            {
                return None;
            }
            fields.push(Field {
                id: cap.ReportID,
                link: cap.LinkCollection,
                usage,
                index,
                factor,
            });
        }
        if fields.is_empty() {
            return None;
        }
        fields.sort_by_key(|field| field.id);
        Some(fields)
    }
    pub(super) fn read(&mut self) -> [Option<f64>; 3] {
        let mut sample = [None; 3];
        let len = self.report.len() as u32;
        for group in self.fields.chunk_by(|a, b| a.id == b.id) {
            self.report.fill(0);
            self.report[0] = group[0].id;
            if !unsafe {
                HidD_GetFeature(
                    self.file.as_raw_handle(),
                    self.report.as_mut_ptr().cast(),
                    len,
                )
            } {
                continue;
            }
            for field in group {
                let mut value = 0;
                let status = unsafe {
                    HidP_GetScaledUsageValue(
                        HidP_Feature,
                        POWER,
                        field.link,
                        field.usage,
                        &mut value,
                        self.descriptor.0,
                        self.report.as_ptr(),
                        len,
                    )
                };
                field.apply(&mut sample, status, value);
            }
        }
        sample
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    fn cap(usage: u16, unit: u32, exp: u32) -> HIDP_VALUE_CAPS {
        let mut c = HIDP_VALUE_CAPS {
            UsagePage: POWER,
            Units: unit,
            UnitsExp: exp,
            IsAbsolute: true,
            ReportCount: 1,
            ReportID: 1,
            ..Default::default()
        };
        c.Anonymous.NotRange.Usage = usage;
        c
    }
    fn charger() -> HIDP_LINK_COLLECTION_NODE {
        HIDP_LINK_COLLECTION_NODE {
            LinkUsagePage: POWER,
            LinkUsage: CHARGER,
            ..Default::default()
        }
    }
    pub(in crate::power) fn fixture(watts: Option<i32>) -> [Option<f64>; 3] {
        // HID returns 20.00 V, 3.00 A and 60 W as 2000, 300 and 60.
        let fields = Charger::fields(
            &[charger()],
            &[
                cap(ACTIVE_POWER, 0xd121, 7),
                cap(VOLTAGE, 0xf0d121, 5),
                cap(CURRENT, 0x100001, 14),
            ],
        )
        .unwrap();
        let mut sample = [None; 3];
        for f in fields {
            let raw = match f.usage {
                VOLTAGE => Some(2000),
                CURRENT => Some(watts.unwrap_or(60) * 5),
                ACTIVE_POWER => watts,
                _ => unreachable!(),
            };
            let status = if raw.is_some() {
                HIDP_STATUS_SUCCESS
            } else {
                HIDP_STATUS_USAGE_NOT_FOUND
            };
            f.apply(&mut sample, status, raw.unwrap_or_default());
        }
        sample
    }
    #[test]
    fn synthetic_hid_distinguishes_missing_watts_from_zero_and_rejects_ambiguity() {
        assert_eq!(fixture(Some(60)), [Some(20.), Some(3.), Some(60.)]);
        assert_eq!(fixture(None), [Some(20.), Some(3.), None]);
        assert_eq!(fixture(Some(0))[2], Some(0.));
        let v = cap(VOLTAGE, 0xf0d121, 5);
        assert!(Charger::fields(&[charger()], &[v, v]).is_none());
        let mut a = cap(CURRENT, 0x100001, 14);
        a.LinkCollection = 1;
        assert!(Charger::fields(&[charger(), charger()], &[v, a]).is_none());
        assert!(Charger::fields(&[charger()], &[cap(0x40, 0xf0d121, 5)]).is_none());
    }

    #[test]
    fn hid_charger_requires_its_own_collection_and_rejects_invalid_links() {
        let mut nodes = [HIDP_LINK_COLLECTION_NODE::default(); 5];
        for (node, usage) in nodes.iter_mut().zip([CHARGER, 0x12, 0x1a, 0x1c, 0x1c]) {
            node.LinkUsagePage = POWER;
            node.LinkUsage = usage;
        }
        nodes[4].Parent = 4;
        assert_eq!(charger_node(&nodes, 3), Some(0));
        for n in [1, 2, 4, 7] {
            assert_eq!(charger_node(&nodes, n), None);
        }
    }

    #[test]
    fn hid_units_use_signed_exponents_and_actual_measurements() {
        assert_eq!(measure(VOLTAGE, 0xf0d121, 5), Some((0, 0.01)));
        assert_eq!(measure(CURRENT, 0x100001, 14), Some((1, 0.01)));
        assert_eq!(measure(ACTIVE_POWER, 0xd121, 7), Some((2, 1.)));
        assert!(measure(0x40, 0xf0d121, 5).is_none());
        assert!(measure(CURRENT, 0xf0d121, 5).is_none());
    }
}
