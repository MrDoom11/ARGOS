//! Compare sensors in a single recording on at most two axes.
use super::*;
pub(super) mod picker;

pub(super) const LIMIT: usize = 6;

pub(super) fn display(unit: &str, mb: bool) -> (&str, f64) {
    match (unit.trim(), mb) {
        ("Mbps", true) => ("MB/s", 1. / 8.),
        ("MiB/s", true) => ("MB/s", 1_048_576. / 1_000_000.),
        (s, _) => (s, 1.),
    }
}

fn fits(q: Query, info: &Catalog, extra: &[usize], mb: bool) -> bool {
    if extra.len() >= LIMIT {
        return false;
    }
    let main = q.series(info);
    let first = display(&main.unit, mb).0;
    let mut other = None;
    for &i in extra {
        let Some(s) = info.sensors.get(i) else {
            return false;
        };
        let u = display(&s.unit, mb).0;
        if u != first && u != *other.get_or_insert(u) {
            return false;
        }
    }
    true
}

pub(super) fn normalize(v: &mut Viewer) {
    let Some(c) = &v.info else { return };
    let q = v.q;
    v.extra
        .retain(|&i| i < c.sensors.len() && (q.app.is_some() || i != q.sensor));
    if v.extra.is_empty() {
        v.mb = false;
    } else if !fits(q, c, &v.extra, v.mb) {
        if fits(q, c, &v.extra, true) {
            v.mb = true
        } else {
            // Switching the primary to a third scale starts a fresh comparison.
            v.extra.clear();
            v.mb = false;
        }
    }
}

pub(super) fn columns(frame: &Geometry, dpi: u32, n: usize) -> usize {
    let space = frame.controls[LESS - 1].left - frame.controls[APP - 1].left - scale(8, dpi);
    let fit = (space / scale(132, dpi).max(1)).clamp(3, 6) as usize;
    n.div_ceil(n.div_ceil(fit))
}

pub(super) fn legend_rect(g: &Geometry, dpi: u32, n: usize, i: usize) -> RECT {
    let p = |v| scale(v, dpi);
    let cols = columns(g, dpi, n);
    let width = (g.controls[LESS - 1].left - g.controls[APP - 1].left - p(8)) / cols as i32;
    let x = g.controls[APP - 1].left + (i % cols) as i32 * width;
    let y = p(88 + (i / cols) as i32 * 39);
    area(x, y, x + width, y + if cols < n { p(39) } else { p(48) })
}

impl Viewer {
    pub(super) fn geometry(&self, bounds: RECT) -> Geometry {
        let mut g = Geometry::new(bounds, self.dpi);
        if let (Some(v), Some(info)) = (&self.view, &self.info)
            && !v.extra.is_empty()
        {
            let n = v.extra.len() + 1;
            let rows = n.div_ceil(columns(&g, self.dpi, n));
            let unit = self.q.series(info).unit;
            let dual = v.extra.iter().any(|(i, _)| {
                display(&info.sensors[*i].unit, self.mb).0 != display(&unit, self.mb).0
            });
            if dual {
                g.graph.right -= scale(74, self.dpi);
            }
            g.graph.top += scale((rows - 1) as i32 * 34, self.dpi);
        }
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_scales_are_explicit_and_unit_aware() {
        assert_eq!(display("Mbps", false), ("Mbps", 1.));
        assert_eq!(display("MiB/s", false), ("MiB/s", 1.));
        assert_eq!(display("Mbps", true).1 * 80., 10.);
        assert!((display("MiB/s", true).1 * 100. - 104.8576).abs() < 1e-8);
        assert_eq!(display("%", true), ("%", 1.));
        let mut c = Catalog::default();
        for u in ["%", "%", "MiB/s", "Mbps", "°C"] {
            c.sensors.push(data::Sensor {
                unit: u.into(),
                ..Default::default()
            });
        }
        let q = c.initial();
        assert!(fits(q, &c, &[1, 2], false));
        assert!(!fits(q, &c, &[1, 2, 3], false));
        assert!(fits(q, &c, &[1, 2, 3], true));
        assert!(!fits(q, &c, &[1, 2, 3, 4], true));
    }
}
