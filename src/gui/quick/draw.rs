//! GDI painter. Fonts and the backing bitmap live only until the menu closes.
use super::*;
use chart::rgb;
pub(super) struct Fonts {
    pub normal: HFONT,
    small: HFONT,
    title: HFONT,
    icon: HFONT,
}
impl Fonts {
    pub fn new(dpi: i32) -> Self {
        let font = |size, weight, name| unsafe {
            CreateFontW(
                -px(size, dpi),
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
pub(super) fn field(theme: Theme) -> COLORREF {
    if theme == Theme::Dark {
        rgb(18, 18, 18)
    } else {
        rgb(255, 255, 255)
    }
}
struct Canvas<'a> {
    dc: HDC,
    p: &'a Popup,
}
impl Canvas<'_> {
    fn rect(&self, b: RECT) -> RECT {
        let scale = |v| px(v, self.p.dpi);
        area(scale(b.left), scale(b.top), scale(b.right), scale(b.bottom))
    }
    fn fill(&self, b: RECT, color: COLORREF, border: COLORREF, radius: i32) {
        let r = self.rect(b);
        unsafe {
            SetDCBrushColor(self.dc, color);
            if radius == 0 {
                FillRect(self.dc, &r, GetStockObject(DC_BRUSH));
            } else {
                SetDCPenColor(self.dc, border);
                let d = px(radius * 2, self.p.dpi);
                RoundRect(self.dc, r.left, r.top, r.right, r.bottom, d, d);
            }
        }
    }
    fn label(&self, text: &str, font: HFONT, b: RECT, color: COLORREF, align: u32) {
        if text.is_empty() {
            return;
        }
        let mut rect = self.rect(b);
        let mut value = wide(text);
        unsafe {
            SelectObject(self.dc, font);
            SetTextColor(self.dc, color);
            DrawTextW(
                self.dc,
                value.as_mut_ptr(),
                -1,
                &mut rect,
                DT_END_ELLIPSIS | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | align,
            );
        }
    }
    // Symbols with no matching pictogram in the Windows 10/11 icon font.
    fn symbol(&self, icon: Icon, b: RECT, color: COLORREF) {
        let x = (b.left + b.right) / 2 - 8;
        let y = (b.top + b.bottom) / 2 - 8;
        let stroke = |l, t, r, b| self.fill(area(x + l, y + t, x + r, y + b), color, color, 0);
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
            _ => self.label(
                &char::from_u32(icon as u32).unwrap_or_default().to_string(),
                self.p.fonts.icon,
                b,
                color,
                DT_CENTER,
            ),
        }
    }
    fn item(&self, item: &Item, b: RECT, hot: bool) {
        use Style::*;
        let theme = self.p.theme;
        let dark = theme == Theme::Dark;
        let c = theme.menu_colors();
        let accent = c.accent;
        let muted = if dark {
            rgb(189, 189, 189)
        } else {
            rgb(84, 84, 84)
        };
        let line = if dark {
            rgb(62, 62, 62)
        } else {
            rgb(202, 202, 202)
        };
        let hover = if dark {
            rgb(50, 50, 50)
        } else {
            rgb(228, 228, 228)
        };
        let active = if dark {
            rgb(75, 75, 75)
        } else {
            rgb(197, 197, 197)
        };
        let base = field(theme);
        let f = &self.p.fonts;
        let mid = (b.top + b.bottom) / 2;
        let mut inner = b;
        let grid_hover = self
            .p
            .hover
            .and_then(|i| self.p.layout.items.get(i))
            .and_then(|item| match item.action {
                Action::Grid(c, r) => Some((c, r)),
                _ => None,
            });
        let selected = match (item.action, grid_hover) {
            (Action::Grid(col, row), Some((c, r))) => col <= c && row <= r,
            _ => item.selected && item.style != Check,
        };
        let mut color = if selected { accent } else { c.text };
        let mut align = DT_LEFT;
        let mut font = f.normal;
        match item.style {
            Divider => {
                self.fill(b, line, line, 0);
                return;
            }
            Slider(value) => {
                let start = b.left + 8;
                let end = b.right - 8;
                let Action::Slide(track) = item.action else {
                    return;
                };
                let x = track.thumb(b, value);
                self.fill(area(start, mid - 2, end, mid + 2), line, line, 2);
                self.fill(area(start, mid - 2, x, mid + 2), accent, accent, 2);
                self.fill(
                    area(x - 7, mid - 7, x + 7, mid + 7),
                    accent,
                    if hot { c.text } else { accent },
                    7,
                );
                return;
            }
            GroupHeader => {
                let bg = if hot { hover } else { base };
                self.fill(b, bg, if hot { muted } else { line }, 5);
                inner.left += 7;
                inner.right -= 9;
                font = f.normal;
            }
            Spine => {
                self.fill(b, line, line, 0);
                return;
            }
            Header => font = f.title,
            Text => {}
            Caption => {
                color = muted;
                font = f.small;
            }
            Filled | Matrix | Button | Row | Check | Icon => {
                if matches!(item.style, Button | Matrix | Filled) || hot || selected {
                    let fill = if hot && item.danger {
                        accent
                    } else if selected {
                        active
                    } else if hot {
                        hover
                    } else {
                        base
                    };
                    let edge = if hot || (selected && item.style == Matrix) {
                        accent
                    } else if matches!(item.style, Button | Filled | Matrix) {
                        line
                    } else {
                        fill
                    };
                    self.fill(b, fill, edge, if item.style == Matrix { 4 } else { 6 });
                }
                if matches!(item.style, Matrix | Button | Icon) {
                    align = DT_CENTER;
                    font = f.small;
                    if !item.enabled() {
                        color = c.disabled;
                    }
                } else {
                    inner.left += 9;
                    inner.right -= 8;
                }
                if item.danger && hot {
                    color = base;
                }
                if item.style == Check {
                    let check = area(inner.left, mid - 8, inner.left + 16, mid + 8);
                    if item.selected {
                        self.fill(check, accent, accent, 4);
                        self.label("✓", f.normal, check, base, DT_CENTER);
                    } else {
                        self.fill(check, base, muted, 4);
                    }
                    inner.left += 25;
                }
            }
        }
        if let Some(icon) = item.icon {
            let mut r = inner;
            if item.style == Button && !item.text.is_empty() {
                r.left += 3;
                r.right = r.left + 17;
                inner.left += 17;
            } else if !item.text.is_empty() || item.style == Filled {
                r.right = r.left + 20;
                inner.left += 28;
            }
            self.symbol(icon, r, if item.style == Filled { muted } else { color });
        }
        if item.style == Filled {
            color = muted;
        }
        if let (Caption, Some((c, r))) = (item.style, grid_hover)
            && item.body
        {
            self.label(
                &format!("{c} colunas × {r} linhas   ·   {} posições", c * r),
                f.normal,
                inner,
                accent,
                DT_LEFT,
            );
            return;
        }
        if selected && item.style == Row {
            self.fill(
                area(b.left + 1, mid - 9, b.left + 4, mid + 9),
                accent,
                accent,
                1,
            );
        }
        if !item.hint.is_empty() {
            let reserve = (item.hint.chars().count() as i32 * 7 + 10).min(130);
            let hint = area(inner.right - reserve, inner.top, inner.right, inner.bottom);
            self.label(
                &item.hint,
                f.small,
                hint,
                if selected { accent } else { muted },
                DT_RIGHT,
            );
            inner.right = hint.left - 4;
        }
        self.label(&item.text, font, inner, color, align);
    }
    fn scene(&self, width: i32) {
        let p = self.p;
        let dark = p.theme == Theme::Dark;
        let c = p.theme.menu_colors();
        let bg = if dark {
            rgb(29, 29, 29)
        } else {
            rgb(245, 245, 245)
        };
        let bounds = area(0, 0, width, HEIGHT);
        self.fill(bounds, c.border, c.border, 0);
        self.fill(area(1, 1, width - 1, HEIGHT - 1), bg, bg, 0);
        if width > LEFT {
            self.fill(area(LEFT, 1, LEFT + 1, HEIGHT - 1), c.border, c.border, 0);
        }
        let mut clipped = false;
        for (i, item) in p.layout.items.iter().enumerate() {
            let b = item.bounds(p.scroll);
            if item.body {
                if b.top >= BOTTOM || b.bottom <= p.layout.top {
                    continue;
                }
                if !clipped {
                    let r = self.rect(area(LEFT + 1, p.layout.top, width - 1, BOTTOM));
                    unsafe {
                        IntersectClipRect(self.dc, r.left, r.top, r.right, r.bottom);
                    }
                    clipped = true;
                }
            }
            self.item(item, b, Some(i) == p.hover);
        }
        let limit = p.layout.limit();
        if limit > 0 {
            let h = BOTTOM - p.layout.top;
            let size = (h * h / (h + limit)).max(22);
            let y = p.layout.top + p.scroll * (h - size) / limit;
            self.fill(
                area(width - 8, y, width - 4, y + size),
                c.disabled,
                c.disabled,
                2,
            );
        }
    }
}

pub(super) fn paint(hwnd: HWND, p: &mut Popup) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let front = BeginPaint(hwnd, &mut ps);
        if !front.is_null() {
            let b = client(hwnd);
            let dc = p.buffer.target(front, b.right, b.bottom);
            let saved = SaveDC(dc);
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SelectObject(dc, GetStockObject(DC_PEN));
            SetBkMode(dc, TRANSPARENT as i32);
            Canvas { dc, p }.scene(p.width);
            RestoreDC(dc, saved);
            if front != dc {
                BitBlt(front, 0, 0, b.right, b.bottom, dc, 0, 0, SRCCOPY);
            }
        }
        EndPaint(hwnd, &ps);
    }
}
