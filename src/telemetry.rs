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

    // Ordinary polling is start-to-start. The timestamp is still the end of
    // the real measurement. Never replay missed ticks after a stall or resume.
    pub(crate) fn complete_poll(&mut self, started: Instant, finished: Instant) {
        self.last_completion = Some(finished);
        let next = started + self.interval;
        self.deadline = if next <= finished {
            finished + self.interval
        } else {
            next
        };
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HistoryWindow {
    duration: Duration,
    // Keep the cutoff even if the user expands the window before the next
    // collection, or ETW delivers an old measurement after the change.
    discarded_through: Option<Instant>,
}

impl HistoryWindow {
    pub(crate) fn new(duration: Duration) -> Self {
        Self {
            duration,
            discarded_through: None,
        }
    }

    pub(crate) fn resize(&mut self, now: Instant, duration: Duration) {
        let cutoff = now.checked_sub(self.duration.min(duration));
        self.discarded_through = self.discarded_through.max(cutoff);
        self.duration = duration;
    }

    pub(crate) fn contains(self, now: Instant, at: Instant) -> bool {
        self.discarded_through.is_none_or(|cutoff| at > cutoff)
            && now.saturating_duration_since(at) < self.duration
    }

    fn capacity(self, fastest: Duration) -> usize {
        self.duration.as_nanos().div_ceil(fastest.as_nanos()) as usize
    }
}

pub(crate) struct History<T> {
    points: VecDeque<(Instant, T)>,
    window: HistoryWindow,
    fastest: Duration,
    capacity: usize,
}

impl<T> History<T> {
    pub(crate) fn new(retention: Duration, fastest: Duration) -> Self {
        let window = HistoryWindow::new(retention);
        Self {
            points: VecDeque::new(),
            window,
            fastest,
            capacity: window.capacity(fastest),
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    /// Also expire idle series, which may not receive another push for a while.
    pub(crate) fn retain_window(&mut self, now: Instant, window: HistoryWindow) -> bool {
        let resized = self.window != window;
        let shrinking = window.duration < self.window.duration;
        let len = self.len();
        if resized {
            self.window = window;
            self.capacity = window.capacity(self.fastest);
            // A burst can contain more points than the new window allows.
            self.points.drain(..len.saturating_sub(self.capacity));
        }
        self.prune(now);
        if self.points.is_empty() && len != 0 {
            self.points.shrink_to_fit();
        } else if shrinking || (resized && self.len() < len) {
            self.points.shrink_to(16);
        }
        self.len() != len || resized
    }

    fn reserve_point(&mut self) {
        let len = self.points.len();
        if len == self.points.capacity() && len < self.capacity {
            self.points
                .reserve_exact(len.max(16).min(self.capacity - len));
        }
    }

    pub(crate) fn push(&mut self, at: Instant, value: T) {
        debug_assert!(
            self.points
                .back()
                .is_none_or(|(previous, _)| *previous <= at)
        );
        if self.capacity == 0
            || self
                .window
                .discarded_through
                .is_some_and(|cutoff| at <= cutoff)
        {
            return;
        }
        self.prune(at);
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
        if !self.window.contains(latest, at) {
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
        while self
            .points
            .front()
            .is_some_and(|&(time, _)| !self.window.contains(at, time))
        {
            self.points.pop_front();
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.points.len()
    }

    pub(crate) fn within(
        &self,
        now: Instant,
    ) -> impl ExactSizeIterator<Item = (Instant, &T)> + DoubleEndedIterator + Clone + '_ {
        let first = self
            .points
            .partition_point(|(at, _)| !self.window.contains(now, *at));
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
    fn polling_accounts_for_driver_time_but_skips_overruns_and_sleep() {
        let t = Instant::now();
        let period = Duration::from_millis(200);
        let cost = Duration::from_millis(67);
        let mut c = Cadence::new(t, period);
        for n in 0..1000 {
            let start = t + period * n;
            assert_eq!(c.deadline(), start);
            c.complete_poll(start, start + cost);
            assert_eq!(c.last_completion(), Some(start + cost));
        }
        let late = t + Duration::from_secs(3600);
        c.complete_poll(late, late + cost);
        assert_eq!(c.deadline(), late + period);
        c.complete_poll(late + period, late + period * 2);
        assert_eq!(c.deadline(), late + period * 3);
        let resumed = late + Duration::from_secs(7200);
        c.complete_poll(late + period * 3, resumed);
        assert_eq!(c.deadline(), resumed + period);
    }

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
        let mut history = History::new(Duration::from_secs(5), Duration::from_secs(2));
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
        let mut history = History::new(Duration::from_secs(3), Duration::from_millis(300));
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
        let mut history = History::new(Duration::from_secs(300), Duration::from_millis(100));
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
    fn selected_window_bounds_samples_and_releases_the_larger_allocation() {
        let start = Instant::now();
        for ms in [100, 101, 200, 500, 1000] {
            let interval = Duration::from_millis(ms);
            let mut window = HistoryWindow::new(Duration::from_secs(300));
            let mut history = History::new(window.duration, interval);
            let count = history.capacity();
            let at = |i: usize| start + interval * i as u32;
            for i in 1..=count {
                history.push(at(i), i);
            }
            for seconds in [300, 120, 60, 30] {
                window.resize(at(count), Duration::from_secs(seconds));
                history.retain_window(at(count), window);
                let expected = (seconds * 1000).div_ceil(ms) as usize;
                assert_eq!(history.capacity(), expected);
                assert_eq!(history.len(), expected);
                assert_eq!(history.points.capacity(), expected);
                assert_eq!(*history.iter().next().unwrap().1, count - expected + 1);
            }
            let kept = history.len();
            window.resize(at(count), Duration::from_secs(300));
            history.retain_window(at(count), window);
            assert_eq!(history.len(), kept);
            assert_eq!(history.points.capacity(), kept);
            history.push(at(count + 1), count + 1);
            assert_eq!(history.len(), kept + 1);
        }
    }

    #[test]
    fn quick_resize_and_late_samples_cannot_restore_discarded_data() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut window = HistoryWindow::new(Duration::from_secs(300));
        let mut history = History::new(window.duration, Duration::from_millis(100));
        for second in 0..=90 {
            history.push(at(second), second);
        }
        // Both changes arrive before the worker polls again.
        window.resize(at(90), Duration::from_secs(30));
        window.resize(at(91), Duration::from_secs(120));
        history.retain_window(at(91), window);
        history.upsert(at(61), 61);
        history.upsert(at(80), 800);
        assert_eq!(history.len(), 29);
        assert_eq!(history.iter().next().unwrap().1, &62);
        assert!(history.iter().any(|(_, value)| *value == 800));
        assert!(history.retain_window(at(210), window));
        assert_eq!(history.len(), 0);
        assert_eq!(history.points.capacity(), 0);
        history.upsert(at(61), 61);
        assert_eq!(history.len(), 0);
    }

    #[test]
    fn full_history_replaces_the_oldest_point() {
        let start = Instant::now();
        let mut history = History::new(Duration::from_secs(60), Duration::from_secs(30));
        for value in 0..10 {
            history.push(start + Duration::from_secs(value), value);
        }

        assert_eq!(history.len(), 2);
        assert!(history.iter().map(|(_, value)| *value).eq([8, 9]));
    }
}
