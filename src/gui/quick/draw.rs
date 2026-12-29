//! Menu layout and pictograms. Field colors, typography and controls are shared with the analyzer.
use super::*;
pub(super) use skin::Fonts;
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
        skin::shape(
            self.dc,
            self.rect(b),
            color,
            border,
            px(radius * 2, self.p.dpi),
        );
    }
    fn label(&self, text: &str, font: HFONT, b: RECT, color: COLORREF, align: u32) {
        skin::label(self.dc, self.rect(b), text, font, color, align);
    }
    fn symbol(&self, icon: Icon, b: RECT, color: COLORREF) {
        skin::symbol(
            self.dc,
            self.rect(b),
            icon,
            self.p.fonts.icon,
            color,
            self.p.dpi as u32,
        );
    }
    fn item(&self, item: &Item, b: RECT, hot: bool) {
        use Style::*;
        let colors = skin::Colors::new(self.p.theme);
        let c = colors.menu;
        let accent = c.accent;
        let skin::Colors {
            muted,
            line,
            hover,
            active,
            field: base,
            ..
        } = colors;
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
                    let (fill, edge) = if matches!(item.style, Button | Filled) && !item.danger {
                        colors.control(hot, selected)
                    } else {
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
                        (fill, edge)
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
        let colors = skin::Colors::new(p.theme);
        let c = colors.menu;
        let bg = colors.background;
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
            skin::paint(dc, || Canvas { dc, p }.scene(p.width));
            if front != dc {
                BitBlt(front, 0, 0, b.right, b.bottom, dc, 0, 0, SRCCOPY);
            }
        }
        EndPaint(hwnd, &ps);
    }
}
