use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Devices::HumanInterfaceDevice::{
    HidP_GetButtonCaps, HidP_GetCaps, HidP_GetScaledUsageValue, HidP_GetUsageValue,
    HidP_GetUsages, HidP_GetValueCaps, HidP_Input, HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_STATUS_SUCCESS,
    HIDP_VALUE_CAPS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::UI::Input::{
    GetRawInputDeviceInfoW, RAWINPUT, RIDI_PREPARSEDDATA,
};

use crate::gesture::TouchContact;

const USAGE_PAGE_GENERIC_DESKTOP: u16 = 0x01;
const USAGE_PAGE_DIGITIZER: u16 = 0x0D;

const USAGE_X: u16 = 0x30;
const USAGE_Y: u16 = 0x31;
const USAGE_TIP_SWITCH: u16 = 0x42;
const USAGE_CONFIDENCE: u16 = 0x47;
const USAGE_CONTACT_ID: u16 = 0x51;
const USAGE_CONTACT_COUNT: u16 = 0x54;

#[derive(Debug, Clone)]
struct AxisCap {
    usage_page: u16,
    usage: u16,
    link_collection: u16,
    logical_min: i32,
    logical_max: i32,
}

#[derive(Debug, Clone)]
struct FingerSlot {
    link_collection: u16,
    x: AxisCap,
    y: AxisCap,
    contact_id: Option<AxisCap>,
    has_tip: bool,
    has_confidence: bool,
}

struct DeviceInfo {
    preparsed: Vec<u8>,
    slots: Vec<FingerSlot>,
    contact_count: Option<AxisCap>,
    max_buttons: usize,
}

pub struct TouchParser {
    devices: HashMap<isize, Option<DeviceInfo>>,
}

impl TouchParser {
    pub fn new() -> Self {
        Self {
            devices: HashMap::new(),
        }
    }

    pub fn parse_raw_input(&mut self, raw: &RAWINPUT, debug: bool) -> Vec<TouchContact> {
        let hdev = raw.header.hDevice;
        let key = hdev.0 as isize;

        let entry = self.devices.entry(key).or_insert_with(|| {
            let info = Self::inspect_device(hdev);
            if debug {
                match &info {
                    Some(d) => println!(
                        "[hid] Registered touchpad device {:?}: {} finger slots, contact_count={}",
                        hdev,
                        d.slots.len(),
                        d.contact_count.is_some()
                    ),
                    None => println!("[hid] Device {:?} has no usable touchpad slots", hdev),
                }
            }
            info
        });

        let Some(dev) = entry.as_ref() else {
            return Vec::new();
        };

        // Access RAWHID safely.
        let hid = unsafe { &raw.data.hid };
        let report_size = hid.dwSizeHid as usize;
        let report_count = hid.dwCount as usize;
        if report_size == 0 || report_count == 0 {
            return Vec::new();
        }

        let base_ptr = hid.bRawData.as_ptr();
        let ppd = PHIDP_PREPARSED_DATA(dev.preparsed.as_ptr() as isize);

        let mut contacts = Vec::new();
        let mut usage_buf = vec![0u16; dev.max_buttons.max(16)];
        let mut report_mut = vec![0u8; report_size];

        for r in 0..report_count {
            let report = unsafe { std::slice::from_raw_parts(base_ptr.add(r * report_size), report_size) };
            report_mut.copy_from_slice(report);

            let reported_count = dev
                .contact_count
                .as_ref()
                .and_then(|cc| Self::read_unsigned(ppd, cc, report));

            for (idx, slot) in dev.slots.iter().enumerate() {
                // Check Tip Switch & Confidence via HidP_GetUsages on digitizer page.
                let mut tip = !slot.has_tip;
                let mut confidence = true;

                if slot.has_tip || slot.has_confidence {
                    let mut len = usage_buf.len() as u32;
                    let status = unsafe {
                        HidP_GetUsages(
                            HidP_Input,
                            USAGE_PAGE_DIGITIZER,
                            slot.link_collection,
                            usage_buf.as_mut_ptr(),
                            &mut len,
                            ppd,
                            &mut report_mut,
                        )
                    };
                    if status == HIDP_STATUS_SUCCESS {
                        let active = &usage_buf[..len as usize];
                        if slot.has_tip {
                            tip = active.contains(&USAGE_TIP_SWITCH);
                        }
                        if slot.has_confidence {
                            confidence = active.contains(&USAGE_CONFIDENCE);
                        }
                    } else {
                        continue;
                    }
                }

                if !tip {
                    continue;
                }

                let (Some(x), Some(y)) = (
                    Self::read_normalized(ppd, &slot.x, report),
                    Self::read_normalized(ppd, &slot.y, report),
                ) else {
                    continue;
                };

                let id = slot
                    .contact_id
                    .as_ref()
                    .and_then(|cid| Self::read_unsigned(ppd, cid, report))
                    .unwrap_or(idx as u32);

                contacts.push(TouchContact {
                    id,
                    x,
                    y,
                    confidence,
                });

                if let Some(limit) = reported_count {
                    if limit > 0 && contacts.len() as u32 >= limit {
                        break;
                    }
                }
            }
        }

        contacts
    }

    fn read_unsigned(ppd: PHIDP_PREPARSED_DATA, cap: &AxisCap, report: &[u8]) -> Option<u32> {
        let mut val = 0u32;
        let status = unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                cap.usage_page,
                cap.link_collection,
                cap.usage,
                &mut val,
                ppd,
                report,
            )
        };
        if status == HIDP_STATUS_SUCCESS {
            Some(val)
        } else {
            None
        }
    }

    fn read_normalized(ppd: PHIDP_PREPARSED_DATA, cap: &AxisCap, report: &[u8]) -> Option<f32> {
        let span = (cap.logical_max - cap.logical_min) as f32;
        if span <= 0.0 {
            return None;
        }
        let raw_i32 = if cap.logical_min < 0 {
            let mut val = 0i32;
            let status = unsafe {
                HidP_GetScaledUsageValue(
                    HidP_Input,
                    cap.usage_page,
                    cap.link_collection,
                    cap.usage,
                    &mut val,
                    ppd,
                    report,
                )
            };
            if status != HIDP_STATUS_SUCCESS {
                return None;
            }
            val
        } else {
            Self::read_unsigned(ppd, cap, report)? as i32
        };

        let norm = (raw_i32 - cap.logical_min) as f32 / span;
        Some(norm.clamp(0.0, 1.0))
    }

    fn inspect_device(hdev: HANDLE) -> Option<DeviceInfo> {
        let mut size = 0u32;
        let res = unsafe {
            GetRawInputDeviceInfoW(hdev, RIDI_PREPARSEDDATA, None, &mut size)
        };
        if res == u32::MAX || size == 0 {
            return None;
        }

        let mut preparsed = vec![0u8; size as usize];
        let res = unsafe {
            GetRawInputDeviceInfoW(
                hdev,
                RIDI_PREPARSEDDATA,
                Some(preparsed.as_mut_ptr() as *mut c_void),
                &mut size,
            )
        };
        if res == u32::MAX || res == 0 {
            return None;
        }

        let ppd = PHIDP_PREPARSED_DATA(preparsed.as_ptr() as isize);
        let mut caps = HIDP_CAPS::default();
        if unsafe { HidP_GetCaps(ppd, &mut caps) } != HIDP_STATUS_SUCCESS {
            return None;
        }

        // Verify this is indeed a Touch Pad (0x0D / 0x05).
        if caps.UsagePage != USAGE_PAGE_DIGITIZER || caps.Usage != 0x05 {
            return None;
        }

        let mut btn_len = caps.NumberInputButtonCaps;
        let mut btn_caps = vec![HIDP_BUTTON_CAPS::default(); btn_len as usize];
        if btn_len > 0 {
            let _ = unsafe {
                HidP_GetButtonCaps(HidP_Input, btn_caps.as_mut_ptr(), &mut btn_len, ppd)
            };
            btn_caps.truncate(btn_len as usize);
        }

        let mut val_len = caps.NumberInputValueCaps;
        let mut val_caps = vec![HIDP_VALUE_CAPS::default(); val_len as usize];
        if val_len > 0 {
            let _ = unsafe {
                HidP_GetValueCaps(HidP_Input, val_caps.as_mut_ptr(), &mut val_len, ppd)
            };
            val_caps.truncate(val_len as usize);
        }

        let mut x_map: HashMap<u16, AxisCap> = HashMap::new();
        let mut y_map: HashMap<u16, AxisCap> = HashMap::new();
        let mut id_map: HashMap<u16, AxisCap> = HashMap::new();
        let mut contact_count: Option<AxisCap> = None;

        for vc in &val_caps {
            let usage = if vc.IsRange.as_bool() {
                unsafe { vc.Anonymous.Range.UsageMin }
            } else {
                unsafe { vc.Anonymous.NotRange.Usage }
            };
            let axis = AxisCap {
                usage_page: vc.UsagePage,
                usage,
                link_collection: vc.LinkCollection,
                logical_min: vc.LogicalMin,
                logical_max: vc.LogicalMax,
            };
            match (vc.UsagePage, usage) {
                (USAGE_PAGE_GENERIC_DESKTOP, USAGE_X) => {
                    x_map.insert(vc.LinkCollection, axis);
                }
                (USAGE_PAGE_GENERIC_DESKTOP, USAGE_Y) => {
                    y_map.insert(vc.LinkCollection, axis);
                }
                (USAGE_PAGE_DIGITIZER, USAGE_CONTACT_ID) => {
                    id_map.insert(vc.LinkCollection, axis);
                }
                (USAGE_PAGE_DIGITIZER, USAGE_CONTACT_COUNT) => {
                    contact_count = Some(axis);
                }
                _ => {}
            }
        }

        let mut tip_set: HashMap<u16, bool> = HashMap::new();
        let mut conf_set: HashMap<u16, bool> = HashMap::new();
        for bc in &btn_caps {
            if bc.UsagePage != USAGE_PAGE_DIGITIZER {
                continue;
            }
            if bc.IsRange.as_bool() {
                let r = unsafe { bc.Anonymous.Range };
                if r.UsageMin <= USAGE_TIP_SWITCH && USAGE_TIP_SWITCH <= r.UsageMax {
                    tip_set.insert(bc.LinkCollection, true);
                }
                if r.UsageMin <= USAGE_CONFIDENCE && USAGE_CONFIDENCE <= r.UsageMax {
                    conf_set.insert(bc.LinkCollection, true);
                }
            } else {
                let u = unsafe { bc.Anonymous.NotRange.Usage };
                if u == USAGE_TIP_SWITCH {
                    tip_set.insert(bc.LinkCollection, true);
                } else if u == USAGE_CONFIDENCE {
                    conf_set.insert(bc.LinkCollection, true);
                }
            }
        }

        let mut collections: Vec<u16> = x_map.keys().copied().collect();
        collections.sort_unstable();

        let mut slots = Vec::new();
        for lc in collections {
            let (Some(x), Some(y)) = (x_map.remove(&lc), y_map.remove(&lc)) else {
                continue;
            };
            slots.push(FingerSlot {
                link_collection: lc,
                x,
                y,
                contact_id: id_map.remove(&lc),
                has_tip: tip_set.contains_key(&lc),
                has_confidence: conf_set.contains_key(&lc),
            });
        }

        if slots.is_empty() {
            return None;
        }

        Some(DeviceInfo {
            preparsed,
            slots,
            contact_count,
            max_buttons: (caps.NumberInputButtonCaps as usize).max(16),
        })
    }
}
