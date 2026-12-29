//! Shared GDI styling for the quick menu and the log viewer.
use super::*;
use appearance::MenuColors;
use chart::rgb;

pub(super) struct Fonts {
    pub(super) normal: HFONT,
    pub(super) small: HFONT,
    pub(super) title: HFONT,
    pub(super) icon: HFONT,
}
impl Fonts {
    pub(super) fn new(dpi: i32) -> Self {
        let font = |size, weight, name| unsafe {
            CreateFontW(
                -scale(size, dpi as u32),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                ANTIALIASED_QUALITY as u32,
                0,
                name,
            )
        };
        Self {
            normal: font(14, 400, w!("Segoe UI")),
            small: font(12, 400, w!("Segoe UI")),
            title: font(16, 600, w!("Segoe UI")),
            icon: font(15, 400, w!("Segoe MDL2 Assets")),
        }
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.normal, self.small, self.title, self.icon] {
            unsafe {
                DeleteObject(f);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub menu: MenuColors,
    pub background: COLORREF,
    pub field: COLORREF,
    pub muted: COLORREF,
    pub line: COLORREF,
    pub hover: COLORREF,
    pub active: COLORREF,
}
impl Colors {
    pub fn new(theme: Theme) -> Self {
        let gray = |dark, light| {
            let v = if theme == Theme::Dark { dark } else { light };
            rgb(v, v, v)
        };
        Self {
            menu: theme.menu_colors(),
            background: gray(29, 245),
            field: gray(18, 255),
            muted: gray(189, 84),
            line: gray(62, 202),
            hover: gray(50, 228),
            active: gray(75, 197),
        }
    }
    pub fn control(self, hot: bool, pressed: bool) -> (COLORREF, COLORREF) {
        let fill = if pressed {
            self.active
        } else if hot {
            self.hover
        } else {
            self.field
        };
        (fill, if hot { self.menu.accent } else { self.line })
    }
}

// The caller selects the stock DC brush and pen once per paint pass.
pub(super) fn shape(dc: HDC, r: RECT, color: COLORREF, border: COLORREF, diameter: i32) {
    unsafe {
        SetDCBrushColor(dc, color);
        if diameter == 0 {
            FillRect(dc, &r, GetStockObject(DC_BRUSH));
        } else {
            SetDCPenColor(dc, border);
            RoundRect(dc, r.left, r.top, r.right, r.bottom, diameter, diameter);
        }
    }
}
pub(super) fn label(dc: HDC, mut rect: RECT, text: &str, font: HFONT, color: COLORREF, align: u32) {
    if text.is_empty() || width(rect) <= 0 {
        return;
    }
    let value = wide(text);
    unsafe {
        SelectObject(dc, font);
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            value.as_ptr(),
            -1,
            &mut rect,
            DT_END_ELLIPSIS | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | align,
        );
    }
}
// Symbols with no matching pictogram in the Windows 10/11 icon font.
pub(super) fn symbol(dc: HDC, b: RECT, icon: Icon, font: HFONT, color: COLORREF, dpi: u32) {
    let x = (b.left + b.right) / 2 - scale(8, dpi);
    let y = (b.top + b.bottom) / 2 - scale(8, dpi);
    let stroke = |l, t, r, b| {
        let bounds = area(
            x + scale(l, dpi),
            y + scale(t, dpi),
            x + scale(r, dpi),
            y + scale(b, dpi),
        );
        shape(dc, bounds, color, color, 0);
    };
    let frame = |l, t, r, b| {
        stroke(l, t, r, t + 1);
        stroke(l, b - 1, r, b);
        stroke(l, t + 1, l + 1, b - 1);
        stroke(r - 1, t + 1, r, b - 1);
    };
    match icon {
        Icon::Memory => {
            frame(0, 3, 16, 12);
            for i in [2, 6, 10] {
                stroke(i, 5, i + 3, 9);
            }
            for i in [1, 3, 5, 9, 11, 13] {
                stroke(i, 12, i + 1, 14);
            }
        }
        Icon::Gpu => {
            stroke(0, 1, 3, 2);
            stroke(1, 2, 2, 14);
            frame(2, 3, 16, 12);
            frame(4, 5, 9, 10);
            stroke(6, 7, 7, 8);
            stroke(11, 5, 12, 10);
            stroke(13, 5, 14, 10);
            stroke(4, 12, 7, 14);
            stroke(8, 12, 13, 14);
        }
        Icon::Monitor => {
            frame(0, 1, 16, 12);
            stroke(7, 12, 9, 14);
            stroke(4, 14, 12, 15);
        }
        Icon::Width | Icon::Height => {
            let line = |l, t, r, b| {
                if matches!(icon, Icon::Width) {
                    stroke(l, t, r, b)
                } else {
                    stroke(t, l, b, r)
                }
            };
            line(1, 7, 15, 8);
            for i in 0..4 {
                for j in [i + 1, 14 - i] {
                    line(j, 7 - i, j + 1, 8 - i);
                    line(j, 7 + i, j + 1, 8 + i);
                }
            }
        }
        _ => label(
            dc,
            b,
            &char::from_u32(icon as u32).unwrap_or_default().to_string(),
            font,
            color,
            DT_CENTER,
        ),
    }
}

pub(super) fn paint(dc: HDC, draw: impl FnOnce()) {
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(DC_PEN));
        SetBkMode(dc, TRANSPARENT as i32);
        draw();
        RestoreDC(dc, saved);
    }
}
