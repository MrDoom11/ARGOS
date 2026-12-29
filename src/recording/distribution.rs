//! Nearest-rank quantiles with a bounded number of ordered buckets. Coarsening
//! preserves cumulative counts and the observed endpoints of each bucket.
use std::io::{self, Write};

const LIMIT: usize = 2048;
struct Bucket {
    key: u64,
    n: u64,
    lo: f64,
    hi: f64,
}
#[derive(Default)]
pub(crate) struct Distribution {
    buckets: Vec<Bucket>,
    count: u64,
    shift: u32,
    run: Option<(u64, u64)>,
    high_ms: u64,
    longest: u64,
    start: Option<u64>,
    hits: u64,
}
fn threshold(key: &str) -> Option<f64> {
    match key {
        "cpu-usage" | "cpu-busiest" | "gpu-activity" | "storage-activity" | "apps-cpu"
        | "apps-gpu" | "CPU" | "GPU" => Some(90.),
        "cpu-temperature" | "gpu-temperature" => Some(80.),
        "cpu-thermal-cap" | "gpu-thermal-cap" | "gpu-power-cap" => Some(1.),
        _ => None,
    }
}
impl Distribution {
    pub fn interrupt(&mut self) {
        self.run = None;
    }
    pub fn push(&mut self, key: &str, ms: u64, value: Option<f64>) {
        let Some(x) = value.filter(|x| x.is_finite()) else {
            self.run = None;
            return;
        };
        let bits = x.to_bits();
        let ordered = if x.is_sign_negative() {
            !bits
        } else {
            bits ^ (1 << 63)
        };
        let id = ordered >> self.shift;
        let bins = &mut self.buckets;
        match bins.binary_search_by_key(&id, |b| b.key) {
            Ok(i) => {
                let bin = &mut bins[i];
                bin.n += 1;
                bin.lo = bin.lo.min(x);
                bin.hi = bin.hi.max(x);
            }
            Err(i) => {
                if bins.len() == bins.capacity() {
                    bins.reserve_exact(bins.len().clamp(4, 64));
                }
                bins.insert(
                    i,
                    Bucket {
                        key: id,
                        n: 1,
                        lo: x,
                        hi: x,
                    },
                );
            }
        }
        self.count += 1;
        if bins.len() > LIMIT {
            self.shift += 4;
            // Shifting preserves order. Merge adjacent ranges without allocating
            // another complete histogram or changing the rank boundaries.
            for bin in bins.iter_mut() {
                bin.key >>= 4;
            }
            bins.dedup_by(|later, first| {
                if first.key != later.key {
                    return false;
                }
                first.n += later.n;
                first.hi = later.hi;
                true
            });
            if bins.capacity() > bins.len() + 128 {
                bins.shrink_to_fit();
            }
        }
        if threshold(key).is_none_or(|t| x < t) {
            self.run = None;
            return;
        }
        self.hits += 1;
        let (start, last) = self
            .run
            .filter(|&(_, last)| ms >= last && ms - last <= 2000)
            .unwrap_or((ms, ms));
        self.high_ms += ms - last;
        if self.start.is_none() || ms - start > self.longest {
            self.start = Some(start);
            self.longest = ms - start;
        }
        self.run = Some((start, ms));
    }
    fn percentile(&self, p: u64) -> Option<(f64, f64)> {
        let mut rank = (p * self.count).div_ceil(100);
        for &Bucket { n, lo, hi, .. } in &self.buckets {
            if rank <= n {
                return Some((lo, hi));
            }
            rank -= n;
        }
        None
    }
    pub fn row(&self, key: &str) -> String {
        let quantile = |p| {
            self.percentile(p).map_or_else(
                || "-".into(),
                |(lo, hi)| {
                    if lo == hi {
                        format!("{lo:.6}")
                    } else {
                        format!("{lo:.6}..{hi:.6}")
                    }
                },
            )
        };
        let high = if let Some(level) = threshold(key) {
            let start = self.start.map_or_else(|| "-".into(), |ms| ms.to_string());
            format!(
                "{level}\t{}\t{}\t{}\t{start}",
                self.hits, self.high_ms, self.longest
            )
        } else {
            "-\t-\t-\t-\t-".into()
        };
        format!("{}\t{}\t{high}", quantile(95), quantile(99))
    }
    pub fn header(out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "# P95/P99 por posto superior das leituras válidas. a..b indica a faixa que contém o percentil quando há agrupamento. Não interpole ausências."
        )?;
        writeln!(
            out,
            "# Alta = valor >= limiar em unidades da série, uma referência de análise. Tempo entre amostras consecutivas altas, sem extrapolar picos isolados nem ligar lacunas acima de 2 s. Maior trecho inclui o início em ms."
        )?;
        Ok(())
    }
}
pub(crate) const COLUMNS: &str =
    "p95\tp99\tlimiar\tleituras_altas\ttotal_alto_ms\tmaior_trecho_ms\tinício_trecho_ms";
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_ranks_and_high_intervals_stop_on_missing_samples() {
        let mut d = Distribution::default();
        for i in 1..=100 {
            d.push("cpu-usage", i * 200, Some(i as f64));
        }
        assert_eq!(d.percentile(95), Some((95., 95.)));
        assert_eq!(d.percentile(99), Some((99., 99.)));
        assert_eq!((d.high_ms, d.longest, d.start), (2000, 2000, Some(18000)));
        d.push("cpu-usage", 20200, None);
        d.push("cpu-usage", 20400, Some(93.));
        d.push("cpu-usage", 25400, Some(96.));
        d.push("cpu-usage", 25600, Some(99.));
        assert_eq!((d.high_ms, d.longest), (2200, 2000));
    }
    #[test]
    fn bounded_bins_contain_true_quantiles() {
        let mut d = Distribution::default();
        for i in 0..40000 {
            d.push("power", i, Some(i as f64 - 20000.));
        }
        assert!(d.buckets.len() <= LIMIT);
        for p in [1, 50, 95, 99] {
            let (a, b) = d.percentile(p).unwrap();
            assert!((a..=b).contains(&(p as f64 * 400. - 20001.)));
        }
    }
}
