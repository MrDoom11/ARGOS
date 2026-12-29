//! Keep control placement, painting and mouse hit testing on the same DPI grid.
use super::*;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;

pub(super) struct Geometry {
    pub split: i32,
    pub graph: RECT,
    pub list: RECT,
    pub row: i32,
    pub rows: usize,
    pub rank_y: i32,
    pub rank_height: i32,
    pub controls: [RECT; SENSOR],
}

impl Geometry {
    pub fn new(bounds: RECT, dpi: u32) -> Self {
        let p = |v| scale(v, dpi);
        let split = (bounds.right / 4).clamp(p(268), p(306));
        let row = p(46).max(1);
        let top = p(164);
        let rows = ((bounds.bottom - p(119) - top) / row).max(1) as usize;
        let rank_y = bounds.bottom - p(202);
        let right = bounds.right - p(16);
        let left = split + p(16);
        let mid = left + (right - left - p(112)) * 44 / 100;
        let half = split / 2;
        let export = bounds.bottom - p(80);
        let controls = [
            area(p(14), p(88), half - p(4), p(120)),
            area(half + p(4), p(88), split - p(14), p(120)),
            area(p(14), export, half - p(10), export + p(32)),
            area(half - p(2), export, split - p(14), export + p(32)),
            area(right - p(140), p(96), right - p(106), p(128)),
            area(right - p(100), p(96), right - p(66), p(128)),
            area(right - p(60), p(96), right, p(128)),
            area(right - p(104), p(36), right, p(72)),
            area(left, p(36), mid - p(6), p(72)),
            area(mid + p(6), p(36), right - p(112), p(72)),
        ];
        Self {
            split,
            row,
            rows,
            rank_y,
            rank_height: p(26).max(1),
            controls,
            graph: area(left + p(65), p(153), right - p(6), rank_y - p(101)),
            list: area(p(10), top, split - p(12), top + row * rows as i32),
        }
    }
    fn at(&self, x: i32, q: Query) -> u64 {
        let fraction = f64::from(x - self.graph.left) / f64::from((width(self.graph) - 1).max(1));
        q.from + (fraction.clamp(0., 1.) * (q.to - q.from) as f64).round() as u64
    }
    fn event(&self, pt: POINT, offset: usize) -> Option<usize> {
        inside(self.list, pt).then(|| offset + ((pt.y - self.list.top) / self.row) as usize)
    }
    fn hover(&self, pt: POINT, offset: usize, n: usize) -> Option<Hover> {
        if pt.x >= self.controls[APP - 1].left
            && pt.x < self.controls[COMPARE - 1].right
            && pt.y >= self.rank_y
        {
            let row = ((pt.y - self.rank_y) / self.rank_height) as usize;
            return (row < RES.len()).then_some(Hover::Rank(row));
        }
        self.event(pt, offset).filter(|&i| i < n).map(Hover::Event)
    }
}

fn inside(r: RECT, pt: POINT) -> bool {
    (r.left..r.right).contains(&pt.x) && (r.top..r.bottom).contains(&pt.y)
}

impl Viewer {
    pub(super) fn layout(&mut self) {
        let bounds = client(self.hwnd);
        let dpi = unsafe { GetDpiForWindow(self.hwnd) }
            .min((bounds.right.max(1) * 96 / 840) as u32)
            .min((bounds.bottom.max(1) * 96 / 540) as u32)
            .max(64);
        let fonts = (self.dpi != dpi).then(|| skin::Fonts::new(dpi as i32));
        self.dpi = dpi;
        let g = Geometry::new(bounds, dpi);
        self.hovered = None;
        if let Some(v) = &self.view {
            self.scroll = self.scroll.min(v.events.len().saturating_sub(g.rows));
        }
        let p = |v| scale(v, dpi);
        for (i, r) in g.controls.into_iter().enumerate() {
            let id = i + 1;
            unsafe {
                let ctrl = GetDlgItem(self.hwnd, id as i32);
                if let Some(f) = &fonts {
                    SendMessageW(ctrl, WM_SETFONT, f.normal as usize, 0);
                }
                if id >= APP {
                    SendMessageW(
                        ctrl,
                        CB_SETDROPPEDWIDTH,
                        p(if id == APP { 420 } else { 540 }) as usize,
                        0,
                    );
                    SendMessageW(
                        ctrl,
                        CB_SETITEMHEIGHT,
                        usize::MAX,
                        (height(r) - 6).max(1) as LPARAM,
                    );
                    SendMessageW(ctrl, CB_SETITEMHEIGHT, 0, p(30) as LPARAM);
                }
                MoveWindow(
                    ctrl,
                    r.left,
                    r.top,
                    width(r).max(1),
                    if id >= APP { p(388) } else { height(r) },
                    0,
                );
                invalidate(ctrl);
            }
        }
        if let Some(f) = fonts {
            self.fonts = f;
        }
        invalidate(self.hwnd);
    }

    pub(super) fn pointer(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) {
        if msg == WM_CAPTURECHANGED {
            self.drag = None;
            invalidate(self.hwnd);
            return;
        }
        let Some(view) = &self.view else { return };
        let mut pt = message_point(lp);
        let g = self.geometry(client(self.hwnd));
        let n = view.extra.len() + 1;
        let legend_hit = || {
            (n > 1)
                .then(|| (0..n).find(|&i| inside(overlay::legend_rect(&g, self.dpi, n, i), pt)))
                .flatten()
        };
        match msg {
            WM_LBUTTONDOWN if inside(g.graph, pt) => {
                self.drag = Some((pt.x, pt.x));
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            WM_MOUSEMOVE if self.drag.is_some() => {
                if let Some((start, _)) = self.drag {
                    self.drag = Some((start, pt.x.clamp(g.graph.left, g.graph.right)));
                    invalidate(self.hwnd);
                }
            }
            WM_LBUTTONUP if self.drag.is_some() => {
                let (start, _) = self.drag.take().unwrap();
                unsafe {
                    ReleaseCapture();
                }
                let x = g.at(start, self.q);
                let y = g.at(pt.x, self.q);
                if pt.x.abs_diff(start) > scale(5, self.dpi) as u32 && x != y {
                    self.q.from = x.min(y);
                    self.q.to = x.max(y);
                    self.q.cursor = (x + y) / 2;
                } else {
                    self.q.cursor = x;
                }
                self.refresh();
            }
            WM_LBUTTONDOWN => {
                if let Some(i) = legend_hit() {
                    let mask = self.hidden ^ (1 << i);
                    self.hidden = if mask.count_ones() == n as u32 {
                        0
                    } else {
                        mask
                    };
                    invalidate(self.hwnd);
                } else if let Some(i) = g.event(pt, self.scroll)
                    && let Some(e) = view.events.get(i)
                {
                    self.q.cursor = e.ms;
                    self.refresh();
                }
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                let hover = if msg == WM_MOUSELEAVE {
                    None
                } else {
                    legend_hit()
                        .map(Hover::Curve)
                        .or_else(|| g.hover(pt, self.scroll, view.events.len()))
                };
                if hover != self.hovered {
                    if self.hovered.is_none() {
                        controls::track_leave(self.hwnd);
                    }
                    let update = matches!(hover, Some(Hover::Curve(_)))
                        || matches!(self.hovered, Some(Hover::Curve(_)));
                    self.hovered = hover;
                    if update {
                        invalidate(self.hwnd);
                        return;
                    }
                    unsafe {
                        InvalidateRect(self.hwnd, &g.list, 0);
                        let rect = client(self.hwnd);
                        InvalidateRect(
                            self.hwnd,
                            &RECT {
                                top: g.rank_y,
                                ..rect
                            },
                            0,
                        );
                    }
                }
            }
            WM_MOUSEWHEEL => {
                unsafe {
                    ScreenToClient(self.hwnd, &mut pt);
                }
                let up = (wp >> 16) as i16 > 0;
                if inside(g.graph, pt) {
                    self.zoom(up, g.at(pt.x, self.q));
                } else if inside(g.list, pt) {
                    self.scroll = self
                        .scroll
                        .saturating_add_signed(if up { -3 } else { 3 })
                        .min(view.events.len().saturating_sub(g.rows));
                    self.hovered = g.hover(pt, self.scroll, view.events.len());
                    invalidate(self.hwnd);
                }
            }
            _ => {}
        }
    }
}
