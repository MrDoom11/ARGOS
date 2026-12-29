//! Keep Win32 focus, keyboard navigation, scrolling and type-ahead. Only
//! the control faces and drop-down rows are painted by ARGOS.
use super::*;
use skin::{Colors, label, shape};
use windows_sys::Win32::UI::Controls::{
    ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};

thread_local! {
    static HOT: std::cell::Cell<HWND> = const {std::cell::Cell::new(null_mut())};
}

pub(super) fn is_hot(hwnd: HWND) -> bool {
    HOT.get() == hwnd
}
pub(super) fn attach(hwnd: HWND, id: usize) -> bool {
    unsafe { SetWindowSubclass(hwnd, Some(control_proc), id, 0) != 0 }
}
pub(super) fn track_leave(hwnd: HWND) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        TrackMouseEvent(&mut track);
    }
}

unsafe extern "system" fn control_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEMOVE if HOT.get() != hwnd => {
                HOT.set(hwnd);
                track_leave(hwnd);
                invalidate(hwnd);
            }
            WM_MOUSELEAVE => {
                if HOT.get() == hwnd {
                    HOT.set(null_mut());
                }
                invalidate(hwnd);
            }
            WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE | WM_LBUTTONUP => invalidate(hwnd),
            WM_KEYDOWN if id < APP && wp == VK_RETURN as usize => {
                SendMessageW(hwnd, BM_CLICK, 0, 0);
                return 0;
            }
            WM_PAINT | WM_PRINTCLIENT if matches!(id, APP | SENSOR) => {
                if let Some(cell) = ACTIVE.with_borrow(Clone::clone)
                    && let Ok(viewer) = cell.try_borrow()
                {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = if msg == WM_PAINT {
                        BeginPaint(hwnd, &mut ps)
                    } else {
                        wp as HDC
                    };
                    if !dc.is_null() {
                        viewer.selector(hwnd, dc, id);
                    }
                    if msg == WM_PAINT {
                        EndPaint(hwnd, &ps);
                    }
                    return 0;
                }
            }
            WM_NCDESTROY => {
                if HOT.get() == hwnd {
                    HOT.set(null_mut());
                }
                RemoveWindowSubclass(hwnd, Some(control_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

impl Viewer {
    pub(super) fn restyle(&self) {
        let colors = Colors::new(self.theme);
        dialog::apply_caption(self.hwnd, self.theme, colors.background);
        for id in OPEN..=SENSOR {
            invalidate(unsafe { GetDlgItem(self.hwnd, id as i32) });
        }
        invalidate(self.hwnd);
    }

    pub(super) fn option_label(&self, id: usize, index: usize) -> Option<String> {
        let info = self.info.as_ref()?;
        if id == APP {
            if index == 0 {
                return Some("Sistema · todos os aplicativos".into());
            }
            return info
                .apps
                .get(index - 1)
                .map(|(name, pid)| format!("{name}   ·   PID {pid}"));
        }
        if self.q.app.is_some() {
            info.metric_label(index)
        } else {
            info.sensors.get(index).map(data::Sensor::name)
        }
    }

    fn selector(&self, hwnd: HWND, dc: HDC, id: usize) {
        let c = Colors::new(self.theme);
        let r = client(hwnd);
        let p = |v| scale(v, self.dpi);
        let enabled = unsafe { IsWindowEnabled(hwnd) != 0 };
        let focused = unsafe { GetFocus() == hwnd };
        let down = unsafe { SendMessageW(hwnd, CB_GETDROPPEDSTATE, 0, 0) != 0 };
        let (bg, edge) = c.control(enabled && (HOT.get() == hwnd || focused), down);
        let index = if id == APP {
            self.q.app.map_or(0, |i| i + 1)
        } else {
            self.q.sensor
        };
        let value = self.option_label(id, index).unwrap_or_else(|| {
            if id == APP {
                "Todos os aplicativos".into()
            } else {
                "Selecione uma sessão".into()
            }
        });
        skin::paint(dc, || {
            chart::fill(dc, r, c.background);
            shape(dc, r, bg, edge, p(12));
            let fg = if enabled {
                c.menu.text
            } else {
                c.menu.disabled
            };
            label(
                dc,
                area(p(11), 0, r.right - p(34), r.bottom),
                &value,
                self.fonts.normal,
                fg,
                DT_LEFT,
            );
            label(
                dc,
                area(r.right - p(30), 0, r.right - p(6), r.bottom),
                if down { "\u{e70e}" } else { "\u{e70d}" },
                self.fonts.icon,
                c.muted,
                DT_CENTER,
            );
        });
    }

    pub(super) fn choice(&self, item: &DRAWITEMSTRUCT) {
        let c = Colors::new(self.theme);
        let mut r = item.rcItem;
        let dc = item.hDC;
        let p = |v| scale(v, self.dpi);
        let selected = item.itemState & ODS_SELECTED != 0;
        let index = item.itemID as usize;
        skin::paint(dc, || {
            chart::fill(dc, r, c.field);
            let Some(text) = self.option_label(item.CtlID as usize, index) else {
                return;
            };
            if selected {
                let row = area(r.left + p(3), r.top + 1, r.right - p(3), r.bottom - 1);
                shape(dc, row, c.active, c.active, p(12));
                let mid = (r.top + r.bottom) / 2;
                shape(
                    dc,
                    area(row.left + p(1), mid - p(9), row.left + p(4), mid + p(9)),
                    c.menu.accent,
                    c.menu.accent,
                    p(2),
                );
            }
            r.left += p(12);
            r.right -= p(6);
            label(dc, r, &text, self.fonts.normal, c.menu.text, DT_LEFT);
        });
    }

    pub(super) fn button(&self, id: usize, item: &DRAWITEMSTRUCT) {
        let c = Colors::new(self.theme);
        let p = |v| scale(v, self.dpi);
        let disabled = item.itemState & ODS_DISABLED != 0;
        let focus = item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS;
        let hot = HOT.get() == item.hwndItem || focus;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let (bg, edge) = c.control(!disabled && hot, pressed);
        let color = if disabled {
            c.menu.disabled
        } else {
            c.menu.text
        };
        let dc = item.hDC;
        let mut r = item.rcItem;
        skin::paint(dc, || {
            chart::fill(dc, r, c.background);
            shape(dc, r, bg, edge, p(12));
            let glyph = match id {
                OPEN => Some(Icon::Folder),
                RELOAD => Some(Icon::Update),
                CSV => Some(Icon::Grid),
                AI => Some(Icon::Guide),
                COMPARE => Some(Icon::Layers),
                _ => None,
            };
            if let Some(icon) = glyph {
                let symbol = char::from_u32(icon as u32).unwrap_or_default().to_string();
                let slot = area(p(6), r.top, p(26), r.bottom);
                label(dc, slot, &symbol, self.fonts.icon, color, DT_CENTER);
                r.left += p(20);
            }
            label(
                dc,
                r,
                BUTTONS[id - 1],
                if matches!(id, LESS | MORE) {
                    self.fonts.title
                } else {
                    self.fonts.small
                },
                color,
                DT_CENTER,
            );
        });
    }
}
