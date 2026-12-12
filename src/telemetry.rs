use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) struct Cadence {
    deadline: Instant,
    interval: Duration,
    last_completion: Option<Instant>,
}

impl Cadence {
    pub(crate) fn new(now: Instant, interval: Duration) -> Self {
        assert!(
            !interval.is_zero(),
            "o intervalo de coleta deve ser positivo"
        );
        Self {
            deadline: now,
            interval,
            last_completion: None,
        }
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    pub(crate) fn complete(&mut self, at: Instant) {
        self.last_completion = Some(at);
        self.deadline = at + self.interval;
    }

    pub(crate) fn last_completion(&self) -> Option<Instant> {
        self.last_completion
    }

    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    pub(crate) fn set_interval(&mut self, interval: Duration) {
        assert!(
            !interval.is_zero(),
            "o intervalo de coleta deve ser positivo"
        );
        self.interval = interval;
        if let Some(last) = self.last_completion {
            self.deadline = last + interval;
        }
    }
}

pub(crate) struct History<T> {
    points: VecDeque<(Instant, T)>,
    retention: Duration,
    capacity: usize,
}

impl<T> History<T> {
    pub(crate) fn new(retention: Duration, capacity: usize) -> Self {
        Self {
            // Do not reserve five minutes at the fastest rate for every
            // inactive sensor. Grow in bounded steps as points arrive.
            points: VecDeque::with_capacity(capacity.min(300)),
            retention,
            capacity,
        }
    }

    fn reserve_point(&mut self) {
        let len = self.points.len();
        if len == self.points.capacity() && len < self.capacity {
            self.points
                .reserve_exact(len.max(1).min(self.capacity - len));
        }
    }

    pub(crate) fn push(&mut self, at: Instant, value: T) {
        debug_assert!(
            self.points
                .back()
                .is_none_or(|(previous, _)| *previous <= at)
        );
        self.prune(at);
        if self.capacity == 0 || self.retention.is_zero() {
            return;
        }
        if self.points.len() == self.capacity {
            self.points.pop_front();
        }
        self.reserve_point();
        self.points.push_back((at, value));
    }

    /// ETW can deliver a measured window after a newer status marker was recorded.
    pub(crate) fn upsert(&mut self, at: Instant, value: T) {
        let Some(&(latest, _)) = self.points.back() else {
            return self.push(at, value);
        };
        if at > latest {
            return self.push(at, value);
        }
        if latest.duration_since(at) >= self.retention {
            return;
        }
        match self.points.binary_search_by_key(&at, |(time, _)| *time) {
            Ok(index) => self.points[index].1 = value,
            Err(mut index) => {
                if self.points.len() == self.capacity {
                    if index == 0 {
                        return;
                    }
                    self.points.pop_front();
                    index -= 1;
                }
                self.reserve_point();
                self.points.insert(index, (at, value));
            }
        }
    }

    pub(crate) fn prune(&mut self, at: Instant) {
        while self.points.front().is_some_and(|(timestamp, _)| {
            at.saturating_duration_since(*timestamp) >= self.retention
        }) {
            self.points.pop_front();
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.points.len()
    }

    pub(crate) fn within(
        &self,
        now: Instant,
        window: Duration,
    ) -> impl ExactSizeIterator<Item = (Instant, &T)> + Clone + '_ {
        let first = self
            .points
            .partition_point(|(at, _)| now.saturating_duration_since(*at) >= window);
        self.points.range(first..).map(|(at, value)| (*at, value))
    }

    pub(crate) fn iter(
        &self,
    ) -> impl DoubleEndedIterator<Item = (Instant, &T)> + ExactSizeIterator + '_ {
        self.points
            .iter()
            .map(|(timestamp, value)| (*timestamp, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_collection_waits_a_full_interval_before_the_next() {
        let start = Instant::now();
        let interval = Duration::from_millis(101);
        let mut cadence = Cadence::new(start, interval);
        assert_eq!(cadence.deadline(), start);

        let completion = start + Duration::from_secs(5);
        cadence.complete(completion);
        assert_eq!(cadence.deadline(), completion + interval);
    }

    #[test]
    fn new_period_applies_from_the_last_completed_sample() {
        let start = Instant::now();
        let initial = Duration::from_secs(1);
        let fast = Duration::from_millis(101);
        let slow = Duration::from_millis(500);
        let mut cadence = Cadence::new(start, initial);
        cadence.set_interval(fast);
        assert_eq!(cadence.deadline(), start);

        let completion = start + initial;
        cadence.complete(completion);
        cadence.set_interval(slow);
        assert_eq!(cadence.deadline(), completion + slow);
        cadence.set_interval(fast);
        assert_eq!(cadence.interval(), fast);
        assert_eq!(cadence.deadline(), completion + fast);
    }

    #[test]
    fn backfilled_samples_update_their_window_and_preserve_later_gaps() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut history = History::new(Duration::from_secs(5), 3);
        history.push(at(3), Some(16));
        history.push(at(6), None);
        history.upsert(at(4), Some(50));
        history.upsert(at(4), Some(80));
        history.upsert(at(1), Some(90));
        assert!(
            history
                .iter()
                .map(|(_, v)| *v)
                .eq([Some(16), Some(80), None])
        );
        history.upsert(at(5), Some(12));
        assert!(
            history
                .iter()
                .map(|(_, v)| *v)
                .eq([Some(80), Some(12), None])
        );
    }

    #[test]
    fn expiration_preserves_a_gap_and_a_valid_zero_inside_the_window() {
        let start = Instant::now();
        let mut history = History::new(Duration::from_secs(3), 10);
        history.push(start, Some(12));
        history.push(start + Duration::from_secs(1), None);
        history.push(start + Duration::from_secs(2), Some(0));

        history.prune(start + Duration::from_secs(3));
        let points: Vec<_> = history.iter().map(|(at, value)| (at, *value)).collect();
        assert_eq!(
            points,
            vec![
                (start + Duration::from_secs(1), None),
                (start + Duration::from_secs(2), Some(0)),
            ]
        );

        history.prune(start + Duration::from_secs(5));
        assert_eq!(history.len(), 0);
    }

    #[test]
    fn growing_history_keeps_five_minutes_with_a_late_event_and_a_rate_change() {
        let start = Instant::now();
        let mut history = History::new(Duration::from_secs(300), 3000);
        assert!(history.points.capacity() < 3000);
        for tick in 0..3000 {
            if tick != 150 {
                history.push(start + Duration::from_millis(tick * 100), tick);
            }
        }
        history.upsert(start + Duration::from_secs(15), 150);
        assert!(history.iter().map(|(_, value)| *value).eq(0..3000));
        history.push(start + Duration::from_millis(300_900), 3009);
        assert_eq!(history.len(), 2991);
        assert_eq!(*history.iter().next().unwrap().1, 10);
        assert!(history.points.capacity() <= 3000);
    }

    #[test]
    fn full_history_replaces_the_oldest_point() {
        let start = Instant::now();
        let mut history = History::new(Duration::from_secs(60), 2);
        for value in 0..10 {
            history.push(start + Duration::from_secs(value), value);
        }

        assert_eq!(history.len(), 2);
        assert!(history.iter().map(|(_, value)| *value).eq([8, 9]));
    }
}
