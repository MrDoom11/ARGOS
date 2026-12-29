use super::*;
use chart::{fill, rgb};
use skin::{Colors, label, shape};

pub(super) fn graph_range(unit: &str, min: f64, max: f64) -> (f64, f64) {
    if unit.trim() == "°C" {
        return (0., crate::watch::TEMPERATURE_AXIS_MAX);
    }
    let margin = if min == max {
        (min.abs() * 0.04).max(1.)
    } else {
        (max - min) * 0.06
    };
    let low = if min >= 0. {
        (min - margin).max(0.)
    } else {
        min - margin
    };
    (low, max + margin)
}

fn fmt(value: f64) -> String {
    if value != 0. && value.abs() < 0.01 {
        format!("{value:.4}")
    } else {
        format!("{value:.2}")
    }
    .replace('.', ",")
}

impl Viewer {
    fn event_color(&self, opened: bool) -> COLORREF {
        match (self.theme, opened) {
            (Theme::Dark, true) => rgb(80, 218, 169),
            (Theme::Dark, false) => rgb(255, 157, 101),
            (Theme::Light, true) => rgb(0, 116, 84),
            (Theme::Light, false) => rgb(174, 60, 12),
        }
    }
    pub(super) fn paint(&mut self, front: HDC) {
        let bounds = client(self.hwnd);
        if width(bounds) < 2 || height(bounds) < 2 {
            return;
        }
        let dc = self.buffer.target(front, width(bounds), height(bounds));
        skin::paint(dc, || self.content(dc, bounds));
        if dc != front {
            unsafe {
                BitBlt(
                    front,
                    0,
                    0,
                    width(bounds),
                    height(bounds),
                    dc,
                    0,
                    0,
                    SRCCOPY,
                );
            }
        }
    }

    fn heading(&self, dc: HDC, r: RECT, icon: Icon, text: &str, font: HFONT) {
        let c = self.theme.menu_colors();
        let symbol = char::from_u32(icon as u32).unwrap_or_default().to_string();
        label(
            dc,
            RECT {
                right: r.left + scale(20, self.dpi),
                ..r
            },
            &symbol,
            self.fonts.icon,
            c.icon,
            DT_CENTER,
        );
        label(
            dc,
            RECT {
                left: r.left + scale(28, self.dpi),
                ..r
            },
            text,
            font,
            c.text,
            DT_LEFT,
        );
    }

    fn content(&self, dc: HDC, bounds: RECT) {
        let p = |v| scale(v, self.dpi);
        let g = self.geometry(bounds);
        let c = Colors::new(self.theme);
        let f = &self.fonts;
        let right = bounds.right - p(16);
        let bottom = bounds.bottom;
        let left = g.split + p(16);
        let foot = bottom - p(34);
        fill(dc, bounds, c.background);
        fill(dc, area(g.split, 0, g.split + 1, foot), c.menu.border);
        fill(dc, area(0, foot, bounds.right, foot + 1), c.line);
        self.sidebar(dc, &g, bottom, c);
        for (id, icon, name) in [
            (APP, Icon::Application, "Aplicativo e PID"),
            (
                SENSOR,
                Icon::Sensors,
                if self.extra.is_empty() {
                    "Métrica e origem"
                } else {
                    "Métrica principal e origem"
                },
            ),
        ] {
            let r = g.controls[id - 1];
            self.heading(dc, area(r.left, p(5), r.right, p(34)), icon, name, f.normal);
        }
        fill(dc, area(left, p(84), right, p(84) + 1), c.line);
        let details = self.view.as_ref().and_then(|view| match self.hovered? {
            Hover::Curve(i) => {
                let c = self.info.as_ref()?;
                let (sensor, trace) = if i == 0 {
                    (self.q.series(c), &view.primary)
                } else {
                    let (id, t) = view.extra.get(i - 1)?;
                    (c.sensors[*id].clone(), t)
                };
                let at = trace
                    .nearest
                    .map(|(ms, reading)| {
                        let value = reading.map_or_else(
                            || trace.status.clone(),
                            |n| format!("{} {}", fmt(n), sensor.unit),
                        );
                        format!("{}   ·   {value}", c.time(ms))
                    })
                    .unwrap_or_else(|| "Sem amostra".into());
                let stats = trace.stats;
                let details = if stats.count == 0 {
                    format!("{} ausentes", stats.missing)
                } else {
                    format!(
                        "Mín. {}   ·   Média {}   ·   Máx. {} {}   ·   {} ausentes",
                        fmt(stats.min),
                        fmt(stats.mean),
                        fmt(stats.max),
                        sensor.unit,
                        stats.missing
                    )
                };
                Some(format!(
                    "{}     |     {at}     |     {details}",
                    sensor.name()
                ))
            }
            Hover::Rank(i) => view
                .ranks
                .get(i)
                .filter(|r| !r.leaders.is_empty())
                .map(|r| format!("{}   ·   {}", RES[i].0, r.leaders.join("     ·     "))),
            Hover::Event(i) => view
                .events
                .get(i)
                .map(|e| format!("{}   ·   PID {}   ·   {}", e.name, e.pid, e.action)),
        });
        let msg = if !self.message.is_empty() {
            &self.message
        } else if let Some(detail) = &details {
            detail
        } else if !self.extra.is_empty() {
            "Clique na legenda para ocultar ou mostrar uma curva. Arraste no gráfico para ampliar. O CSV mantém a série principal na unidade original."
        } else if let Some(view) = &self.view
            && !view.context.is_empty()
        {
            &view.context
        } else {
            "Clique no gráfico para mover o cursor. Arraste para ampliar ou use a roda do mouse. Revise os dados antes de compartilhar."
        };
        label(
            dc,
            area(p(16), foot, right, bottom),
            msg,
            f.small,
            if self.message.is_empty() {
                c.muted
            } else {
                c.menu.text
            },
            DT_LEFT,
        );
        let (Some(info), Some(v)) = (&self.info, &self.view) else {
            let y = (p(120) + foot) / 2;
            let (title, hint) = if self.loading {
                ("Abrindo sessão", "O painel continua coletando dados.")
            } else if self.info.is_some() {
                ("Analisando o intervalo", self.message.as_str())
            } else {
                (
                    "Analisador de telemetria",
                    "Use Abrir log para escolher o log.txt de uma sessão.",
                )
            };
            label(
                dc,
                area(left, y - p(36), right, y),
                title,
                f.title,
                c.menu.text,
                DT_CENTER,
            );
            label(
                dc,
                area(left, y, right, y + p(30)),
                hint,
                f.normal,
                c.muted,
                DT_CENTER,
            );
            return;
        };
        let q = self.q;
        let series = q.series(info);
        let unit = series.unit.trim();
        let s = v.primary.stats;
        let measure = |n| {
            if s.count > 0 {
                format!("{} {unit}", fmt(n))
            } else {
                "—".to_string()
            }
        };
        if v.extra.is_empty() {
            let stats_right = g.controls[LESS - 1].left - p(10);
            let col = (stats_right - left) / 5;
            let narrow = col < p(96);
            for (i, (text, value)) in [
                ("Mínimo", measure(s.min)),
                ("Média", measure(s.mean)),
                ("Máximo", measure(s.max)),
                ("Válidas", s.count.to_string()),
                ("Ausentes", s.missing.to_string()),
            ]
            .into_iter()
            .enumerate()
            {
                let x = left + i as i32 * col;
                label(
                    dc,
                    area(x, p(87), x + col - p(4), p(109)),
                    text,
                    f.small,
                    c.muted,
                    DT_LEFT,
                );
                label(
                    dc,
                    area(x, p(107), x + col - p(4), p(134)),
                    &value,
                    if narrow { f.normal } else { f.title },
                    c.menu.text,
                    DT_LEFT,
                );
            }
        }
        self.graph(dc, &g, v, info, &series);
        let y = g.graph.bottom + p(33);
        let value = match v.primary.nearest {
            Some((at, reading)) => {
                let mut value = reading.map_or_else(
                    || v.primary.status.clone(),
                    |n| format!("{} {unit}", fmt(n)),
                );
                if at != q.cursor {
                    value.push_str(&format!("   ·   {}", info.time(at)));
                }
                value
            }
            None => "Sem amostra".to_string(),
        };
        let cursor_text = if v.extra.is_empty() {
            format!(
                "Cursor  {}   ·   {} ms     |     {value}",
                info.time(q.cursor),
                q.cursor
            )
        } else {
            let skew = std::iter::once(&v.primary)
                .chain(v.extra.iter().map(|(_, s)| s))
                .enumerate()
                .filter(|(i, _)| self.hidden & (1 << i) == 0)
                .filter_map(|(_, trace)| trace.nearest.map(|(ms, _)| q.cursor.abs_diff(ms)))
                .max()
                .unwrap_or(0);
            let delta = if skew == 0 {
                "leituras simultâneas".to_string()
            } else {
                format!("diferença máxima de {skew} ms em relação ao cursor")
            };
            format!("Cursor  {}     ·     {delta}", info.time(q.cursor))
        };
        let legend = if right - left > p(665) { p(205) } else { 0 };
        label(
            dc,
            area(left, y, right - legend, y + p(27)),
            &cursor_text,
            f.normal,
            c.menu.text,
            DT_LEFT,
        );
        if legend != 0 {
            label(
                dc,
                area(right - legend, y, right - p(111), y + p(27)),
                "▲  Abertura",
                f.small,
                self.event_color(true),
                DT_RIGHT,
            );
            label(
                dc,
                area(right - p(107), y, right, y + p(27)),
                "▼  Encerramento",
                f.small,
                self.event_color(false),
                DT_RIGHT,
            );
        }
        let divider = g.rank_y - p(39);
        fill(dc, area(left, divider, right, divider + 1), c.line);
        self.heading(
            dc,
            area(left, divider + p(2), right, g.rank_y - p(1)),
            Icon::List,
            "Maiores consumidores até o cursor",
            f.title,
        );
        let short = right - left < p(755);
        let clock_x = left + if short { p(61) } else { p(108) };
        let leaders = clock_x + p(90);
        for (i, rank) in v.ranks.iter().enumerate() {
            let h = g.rank_height;
            let y = g.rank_y + i as i32 * h;
            if self.hovered == Some(Hover::Rank(i)) {
                shape(
                    dc,
                    area(left - p(6), y, right + p(6), y + h),
                    c.hover,
                    c.hover,
                    p(10),
                );
            }
            let name = if short && i == 3 { "VRAM" } else { RES[i].0 };
            label(
                dc,
                area(left, y, clock_x, y + h),
                name,
                f.small,
                c.menu.text,
                DT_LEFT,
            );
            let time = rank.ms.map(|t| info.time(t)).unwrap_or_default();
            label(
                dc,
                area(clock_x, y, leaders - p(6), y + h),
                &time,
                f.small,
                c.muted,
                DT_LEFT,
            );
            if rank.leaders.is_empty() {
                label(
                    dc,
                    area(leaders, y, right, y + h),
                    "Sem leitura no intervalo",
                    f.small,
                    c.muted,
                    DT_LEFT,
                );
            }
            let size = (right - leaders) / 3;
            for (slot, app) in rank.leaders.iter().enumerate() {
                let x = leaders + size * slot as i32;
                if let Some((name, value)) = app.rsplit_once("  ") {
                    let value = value.replacen('.', ",", 1);
                    if slot > 0 {
                        let bar = x - p(8);
                        fill(
                            dc,
                            area(bar, y + p(6), bar + 1, y + h - p(6)),
                            c.menu.border,
                        );
                    }
                    let end = x + size - if slot == 2 { 0 } else { p(16) };
                    let units = wide(&value);
                    let mut extent = SIZE::default();
                    unsafe {
                        SelectObject(dc, f.small);
                        GetTextExtentPoint32W(
                            dc,
                            units.as_ptr(),
                            units.len() as i32 - 1,
                            &mut extent,
                        );
                    }
                    let limit = (end - extent.cx - p(5)).max(x);
                    label(
                        dc,
                        area(x, y, limit, y + h),
                        name,
                        f.small,
                        c.menu.text,
                        DT_LEFT,
                    );
                    label(
                        dc,
                        area(limit, y, end, y + h),
                        &value,
                        f.small,
                        c.muted,
                        DT_RIGHT,
                    );
                } else {
                    label(dc, area(x, y, right, y + h), app, f.small, c.muted, DT_LEFT);
                }
            }
        }
    }

    fn sidebar(&self, dc: HDC, g: &Geometry, bottom: i32, c: Colors) {
        let p = |v| scale(v, self.dpi);
        let x = p(14);
        let right = g.split - x;
        let f = &self.fonts;
        self.heading(
            dc,
            area(x, p(5), right, p(37)),
            Icon::History,
            "Sessão",
            f.title,
        );
        let (session, quality) = if let Some(info) = &self.info {
            let raw = info.header.split('|').nth(1).unwrap_or("").trim();
            let name = if let Some((date, time)) = raw.split_once('_')
                && let Some(clock) = time.get(..8)
            {
                format!(
                    "{}   ·   {}",
                    date.split('-').rev().collect::<Vec<_>>().join("/"),
                    clock.replace('-', ":")
                )
            } else {
                raw.to_owned()
            };
            (name, info.quality())
        } else {
            ("Nenhuma sessão aberta".into(), "".into())
        };
        label(
            dc,
            area(x, p(36), right, p(58)),
            &session,
            f.normal,
            c.menu.text,
            DT_LEFT,
        );
        label(
            dc,
            area(x, p(57), right, p(79)),
            &quality,
            f.small,
            c.muted,
            DT_LEFT,
        );
        let export = bottom - p(116);
        for y in [p(131), export] {
            fill(dc, area(x, y, right, y + 1), c.line);
        }
        self.heading(
            dc,
            area(x, export + p(1), right, export + p(34)),
            Icon::Download,
            "Exportar intervalo",
            f.normal,
        );
        self.heading(
            dc,
            area(x, p(132), right - p(51), g.list.top),
            Icon::List,
            "Linha do tempo",
            f.normal,
        );
        let Some(v) = &self.view else { return };
        let Some(info) = &self.info else { return };
        let n = v.events.len();
        let count = format!("{n}{}", if n == 8192 { "+" } else { "" });
        label(
            dc,
            area(right - p(50), p(132), right, g.list.top),
            &count,
            f.small,
            c.muted,
            DT_RIGHT,
        );
        if n == 0 {
            label(
                dc,
                area(x, g.list.top, right, g.list.top + p(36)),
                "Nenhum evento no intervalo.",
                f.small,
                c.muted,
                DT_LEFT,
            );
        }
        for (i, event) in v.events.iter().skip(self.scroll).take(g.rows).enumerate() {
            let y = g.list.top + i as i32 * g.row;
            let row = area(g.list.left, y, g.list.right, y + g.row - p(2));
            let selected = event.ms == self.q.cursor;
            let hot = Some(Hover::Event(i + self.scroll)) == self.hovered;
            if selected || hot {
                let bg = if selected { c.active } else { c.hover };
                shape(dc, row, bg, bg, p(12));
            }
            let opened = event.action == "abriu";
            let edge = self.event_color(opened);
            let name_x = row.left + p(11);
            let end = row.right - p(8);
            label(
                dc,
                area(name_x, y + p(1), end, y + p(23)),
                &event.name,
                f.normal,
                c.menu.text,
                DT_LEFT,
            );
            label(
                dc,
                area(name_x, y + p(20), end, y + p(42)),
                &format!(
                    "{}   ·   {}   ·   PID {}",
                    info.time(event.ms),
                    if opened { "Abriu" } else { "Fechou" },
                    event.pid
                ),
                f.small,
                c.muted,
                DT_LEFT,
            );
            shape(
                dc,
                area(
                    row.left + p(2),
                    y + p(11),
                    row.left + p(5),
                    row.bottom - p(11),
                ),
                edge,
                edge,
                p(2),
            );
        }
        if n > g.rows {
            let height = height(g.list);
            let thumb = (height * g.rows as i32 / n as i32).max(p(22));
            let y = g.list.top + self.scroll as i32 * (height - thumb) / (n - g.rows) as i32;
            shape(
                dc,
                area(g.split - p(8), y, g.split - p(4), y + thumb),
                c.menu.disabled,
                c.menu.disabled,
                p(4),
            );
        }
    }

    fn graph(&self, dc: HDC, g: &Geometry, view: &View, info: &Catalog, main: &data::Sensor) {
        let q = self.q;
        let r = g.graph;
        if width(r) < 2 || height(r) < 2 {
            return;
        }
        let p = |v| scale(v, self.dpi);
        let c = Colors::new(self.theme);
        let multi = !view.extra.is_empty();
        let mut axes: Vec<Axis> = vec![];
        let mut curves = Vec::with_capacity(view.extra.len() + 1);
        let sources = std::iter::once((main, &view.primary))
            .chain(view.extra.iter().map(|(i, v)| (&info.sensors[*i], v)));
        for (i, (sensor, v)) in sources.enumerate() {
            let (unit, factor) = overlay::display(&sensor.unit, multi && self.mb);
            let axis = axes.iter().position(|a| a.unit == unit).unwrap_or_else(|| {
                axes.push(Axis {
                    unit,
                    low: 0.,
                    high: 0.,
                });
                axes.len() - 1
            });
            let stats = v.stats;
            let a = &mut axes[axis];
            let visible = !multi || self.hidden & (1 << i) == 0;
            if !multi {
                (a.low, a.high) = graph_range(unit, stats.min, stats.max);
            } else if visible && stats.count > 0 {
                a.low = a.low.min(stats.min * factor);
                a.high = a.high.max(stats.max * factor);
            }
            let dense = stats.count > width(r) as u64 * 2;
            let color = if multi {
                ink(self.theme, i)
            } else if dense {
                c.muted
            } else {
                c.menu.text
            };
            curves.push(Curve {
                visible,
                v,
                axis,
                sensor,
                factor,
                color,
                dense,
            });
        }
        if multi {
            for axis in &mut axes {
                axis.finish();
            }
            let cols = overlay::columns(g, self.dpi, curves.len());

            let compact = curves.len() > cols;
            for (i, line) in curves.iter().enumerate() {
                let cell = overlay::legend_rect(g, self.dpi, curves.len(), i);
                if self.hovered == Some(Hover::Curve(i)) {
                    shape(dc, cell, c.hover, c.hover, p(8));
                }
                let (x, col, top) = (cell.left, width(cell), cell.top);
                let desc = short_name(line.sensor, info, i == 0 && q.app.is_some());
                let reading = line
                    .v
                    .nearest
                    .and_then(|(_, v)| v)
                    .map_or_else(|| "—".into(), |v| fmt(v * line.factor));
                let text = if line.visible {
                    format!("{} {}", reading, axes[line.axis].unit)
                } else {
                    "Oculta".into()
                };
                let middle = top + if compact { p(9) } else { p(12) };
                shape(
                    dc,
                    area(x, middle - p(2), x + p(16), middle + p(2)),
                    if line.visible {
                        line.color
                    } else {
                        c.background
                    },
                    line.color,
                    p(4),
                );
                label(
                    dc,
                    area(x + p(23), top, x + col - p(5), middle * 2 - top),
                    &desc,
                    self.fonts.small,
                    c.menu.text,
                    DT_LEFT,
                );
                label(
                    dc,
                    area(
                        x,
                        middle * 2 - top - p(1),
                        x + col - p(5),
                        top + if compact { p(39) } else { p(48) },
                    ),
                    &text,
                    if compact {
                        self.fonts.normal
                    } else {
                        self.fonts.title
                    },
                    if line.visible { line.color } else { c.muted },
                    DT_LEFT,
                );
            }
        }
        let x = |ms: u64| {
            r.left
                + (((ms - q.from) as f64 / (q.to - q.from).max(1) as f64) * (width(r) - 1) as f64)
                    .round() as i32
        };
        fill(dc, r, c.field);
        if let Some((a, b)) = self.drag {
            fill(dc, area(a.min(b), r.top, a.max(b), r.bottom), c.active);
        }
        for i in 0..=4 {
            let yy = r.top + (height(r) - 1) * i / 4;
            fill(dc, area(r.left, yy, r.right, yy + 1), c.line);
            if multi || view.primary.stats.count > 0 {
                for (j, a) in axes.iter().enumerate() {
                    if !curves.iter().any(|line| line.axis == j && line.visible) {
                        continue;
                    }
                    let value = a.high - (a.high - a.low) * i as f64 / 4.;
                    let text = if !multi {
                        fmt(value)
                    } else {
                        let number = if value.abs() > 99999. {
                            format!("{value:.1e}")
                        } else if value.fract().abs() < 1e-8 {
                            format!("{value:.0}")
                        } else if value.abs() < 0.01 {
                            format!("{value:.1e}")
                        } else {
                            fmt(value).trim_end_matches('0').to_string()
                        };
                        if i == 0 {
                            format!("{number} {}", a.unit)
                        } else {
                            number
                        }
                    };
                    let (left, right, alignment) = if j == 0 {
                        (g.split + p(2), r.left - p(7), DT_RIGHT)
                    } else {
                        (r.right + p(8), g.controls[COMPARE - 1].right, DT_LEFT)
                    };
                    label(
                        dc,
                        area(left, yy - p(10), right, yy + p(10)),
                        &text,
                        self.fonts.small,
                        c.muted,
                        alignment,
                    );
                }
            }
            let ms = q.from + (q.to - q.from) * i as u64 / 4;
            let xx = r.left + (width(r) - 1) * i / 4;
            fill(dc, area(xx, r.top, xx + 1, r.bottom), c.line);
            if width(r) < p(510) && i % 2 != 0 {
                continue;
            }
            let center = xx.clamp(r.left + p(46), (r.right - p(46)).max(r.left + p(46)));
            label(
                dc,
                area(
                    center - p(49),
                    r.bottom + p(9),
                    center + p(49),
                    r.bottom + p(33),
                ),
                &info.time(ms),
                self.fonts.small,
                c.muted,
                DT_CENTER,
            );
        }
        if curves.iter().all(|l| !l.visible || l.v.stats.count == 0) {
            label(
                dc,
                r,
                "Sem leituras válidas neste intervalo",
                self.fonts.normal,
                c.muted,
                DT_CENTER,
            );
        }
        for (i, bits) in view.markers.iter().enumerate() {
            if *bits == 0 {
                continue;
            }
            let xx = r.left + (i as i32 * (width(r) - 1) / data::BINS as i32);
            for (bit, color, sign) in [
                (1, self.event_color(true), 1),
                (2, self.event_color(false), -1),
            ] {
                if bits & bit != 0 {
                    let top = if sign == 1 {
                        r.bottom + p(2)
                    } else {
                        r.bottom + p(11)
                    };
                    for k in 0..=p(3) {
                        let row = top + sign * k;
                        fill(dc, area(xx - k, row, xx + k + 1, row + 1), color);
                    }
                }
            }
        }
        let mut points = Vec::with_capacity(data::BINS * 2);
        for line in curves.iter().filter(|l| l.visible) {
            let axis = &axes[line.axis];
            let saved = unsafe { SaveDC(dc) };
            if saved == 0 {
                continue;
            }
            let pen = unsafe { CreatePen(PS_SOLID, if line.dense { 1 } else { p(2) }, line.color) };
            unsafe {
                SelectObject(dc, pen);
                SelectObject(dc, GetStockObject(DC_BRUSH));
                SetDCBrushColor(dc, line.color);
                IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
            }
            points.clear();
            for bin in &line.v.bins {
                if bin.missing > 0 {
                    chart::draw_segment(dc, &points, p(2));
                    points.clear();
                }
                if bin.count > 0 {
                    let mut ends = [(bin.low_ms, bin.min), (bin.high_ms, bin.max)];
                    if bin.low_ms > bin.high_ms {
                        ends.swap(0, 1);
                    }
                    let n = if bin.min == bin.max { 1 } else { 2 };
                    for &(ms, value) in &ends[..n] {
                        if let Some(y) = axis.y(r, value * line.factor) {
                            points.push(POINT { x: x(ms), y });
                        } else {
                            chart::draw_segment(dc, &points, p(2));
                            points.clear();
                        }
                    }
                }
            }
            chart::draw_segment(dc, &points, p(2));
            unsafe {
                RestoreDC(dc, saved);
                DeleteObject(pen);
            }
        }
        let xx = x(q.cursor);
        fill(dc, area(xx, r.top, xx + 1, r.bottom), c.menu.accent);
        for line in curves.iter().filter(|l| l.visible) {
            if let Some((ms, Some(value))) = line.v.nearest
                && let Some(y) = axes[line.axis].y(r, value * line.factor)
            {
                let (x, d) = (x(ms), p(5));
                shape(
                    dc,
                    area(x - d, y - d, x + d + 1, y + d + 1),
                    if multi { line.color } else { c.menu.accent },
                    c.field,
                    2 * d + 1,
                );
            }
        }
    }
}

struct Curve<'a> {
    visible: bool,
    v: &'a data::Trace,
    axis: usize,
    sensor: &'a data::Sensor,
    factor: f64,
    color: COLORREF,
    dense: bool,
}

struct Axis<'a> {
    unit: &'a str,
    low: f64,
    high: f64,
}

impl Axis<'_> {
    fn finish(&mut self) {
        if self.unit == "°C" {
            self.low = 0.;
            self.high = crate::watch::TEMPERATURE_AXIS_MAX;
        } else if self.unit == "%" && self.high <= 100. && self.low >= 0. {
            self.high = 100.;
        } else {
            let extent = (self.high - self.low) / 4.;
            let base = 10f64.powf(extent.log10().floor());
            let step = [1., 1.25, 1.5, 2., 2.5, 3., 4., 5., 6., 8., 10.]
                .into_iter()
                .map(|x| x * base)
                .find(|&x| x >= extent && x > 0.)
                .unwrap_or(1.);
            self.low = (self.low / step).floor() * step;
            self.high = (self.low + step * 4.).max(self.high);
        }
    }
    fn y(&self, rect: RECT, value: f64) -> Option<i32> {
        if !(self.low..=self.high).contains(&value) || self.high <= self.low {
            return None;
        }
        Some(
            rect.bottom
                - 1
                - (((value - self.low) / (self.high - self.low)) * (height(rect) - 2) as f64)
                    .round() as i32,
        )
    }
}
pub(super) fn ink(theme: Theme, i: usize) -> COLORREF {
    if theme == Theme::Dark {
        [
            rgb(85, 197, 255),
            rgb(255, 181, 72),
            rgb(78, 222, 164),
            rgb(194, 145, 255),
            rgb(251, 117, 149),
            rgb(225, 227, 97),
        ][i]
    } else {
        [
            rgb(0, 103, 179),
            rgb(191, 77, 0),
            rgb(0, 125, 85),
            rgb(116, 55, 191),
            rgb(189, 23, 79),
            rgb(127, 118, 0),
        ][i]
    }
}
fn short_name(sensor: &data::Sensor, info: &Catalog, process: bool) -> String {
    if process {
        return format!("{} · app", sensor.key);
    }
    let key = sensor.key.as_str();
    let name = match key {
        "cpu-usage" => "CPU",
        "gpu-activity" => "GPU",
        "cpu-temperature" => "Temperatura CPU",
        "gpu-temperature" => "Temperatura GPU",
        "network-download" => "Download",
        "network-upload" => "Upload",
        "storage-read" => "Leitura",
        "storage-write" => "Escrita",
        _ => return sensor.name(),
    };
    if key.starts_with("storage-") || info.sensors.iter().filter(|s| s.key == key).count() > 1 {
        format!(
            "{} · {}",
            name,
            sensor.source.split(" · ").next().unwrap_or_default()
        )
    } else {
        name.into()
    }
}

#[cfg(test)]
mod axis_tests {
    use super::*;
    #[test]
    fn comparison_does_not_clamp_readings_at_the_temperature_limit() {
        let mut axis = Axis {
            unit: "°C",
            low: -5.,
            high: 112.,
        };
        axis.finish();
        assert_eq!((axis.low, axis.high), (0., 100.));
        let r = area(0, 0, 640, 320);
        assert_eq!(axis.y(r, 112.), None);
        assert_eq!(axis.y(r, 100.), Some(1));
        let mut load = Axis {
            unit: "%",
            low: 0.,
            high: 80.,
        };
        load.finish();
        assert_eq!(load.high, 100.);
        let mut mb = Axis {
            unit: "MB/s",
            low: 0.,
            high: 0.,
        };
        mb.finish();
        assert!(mb.high > 0.);
    }
}
