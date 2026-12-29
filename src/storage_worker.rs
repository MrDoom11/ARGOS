use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::WaitForSingleObject;

use crate::storage::{self, Sample, Sampler, Volume};
use crate::telemetry::Cadence;

const INVENTORY_INTERVAL: Duration = Duration::from_secs(5);
const SHUTDOWN_TIMEOUT_MS: u32 = 200;

type Selection = Arc<[(String, u8)]>;

pub(crate) struct Observation {
    pub(crate) id: String,
    pub(crate) mask: u8,
    pub(crate) sample: Sample,
}

pub(crate) struct Batch {
    pub(crate) interval: Duration,
    pub(crate) at: Instant,
    pub(crate) samples: Vec<Observation>,
}

pub(crate) struct Worker {
    state: Arc<Mutex<State>>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
struct State {
    interval: Duration,
    selection: Selection,
    generation: u64,
    inventory: Option<Vec<Volume>>,
    sample: Option<Batch>,
    stopped: bool,
}

impl Worker {
    pub(crate) fn start(consumer: Thread, interval: Duration) -> io::Result<Self> {
        let state = Arc::new(Mutex::new(State {
            interval,
            ..Default::default()
        }));
        let worker_state = Arc::clone(&state);
        // A volume operation can block while the hardware wakes up. Keep it off
        // the dashboard's collection thread.
        let worker = thread::Builder::new()
            .name("argos-armazenamento".into())
            .spawn(move || collect(&worker_state, &consumer))?;
        Ok(Self {
            state,
            thread: worker,
        })
    }

    pub(crate) fn set_interval(&self, interval: Duration) {
        self.state.lock().expect("coleta de armazenamento").interval = interval;
        self.thread.thread().unpark();
    }

    pub(crate) fn set_selection(&self, selection: Selection) {
        let mut state = self.state.lock().expect("coleta de armazenamento");
        if state.selection != selection {
            state.selection = selection;
            state.generation = state.generation.wrapping_add(1);
            state.sample = None;
            drop(state);
            self.thread.thread().unpark();
        }
    }

    pub(crate) fn take_inventory(&self) -> Option<Vec<Volume>> {
        self.state.lock().ok()?.inventory.take()
    }

    pub(crate) fn take_sample(&self) -> Option<Batch> {
        self.state.lock().ok()?.sample.take()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.stopped = true;
        }
        self.thread.thread().unpark();
        // Give the sampler a chance to release its driver counters without
        // making panel shutdown depend on a potentially stuck volume.
        unsafe { WaitForSingleObject(self.thread.as_raw_handle(), SHUTDOWN_TIMEOUT_MS) };
    }
}

fn collect(state: &Mutex<State>, consumer: &Thread) {
    let mut volumes = None;
    let mut selection_generation = None;
    let mut active: Vec<(Volume, u8)> = Vec::new();
    let mut sampler = Sampler::open(&[]);
    let mut next_inventory = Instant::now();
    let mut cadence = Cadence::new(
        next_inventory,
        state.lock().expect("coleta de armazenamento").interval,
    );

    loop {
        let mut inventory_changed = false;
        if Instant::now() >= next_inventory {
            if state.lock().expect("coleta de armazenamento").stopped {
                return;
            }
            if let Ok(inventory) = storage::volumes(volumes.as_deref().unwrap_or_default())
                && volumes.as_ref() != Some(&inventory)
            {
                let published = inventory.clone();
                let mut state = state.lock().expect("coleta de armazenamento");
                if state.stopped {
                    return;
                }
                state.inventory = Some(published);
                drop(state);
                volumes = Some(inventory);
                inventory_changed = true;
                consumer.unpark();
            }
            next_inventory = Instant::now() + INVENTORY_INTERVAL;
        }

        let (generation, selection, interval) = {
            let state = state.lock().expect("coleta de armazenamento");
            if state.stopped {
                return;
            }
            let changed = selection_generation != Some(state.generation) || inventory_changed;
            (
                state.generation,
                changed.then(|| Arc::clone(&state.selection)),
                state.interval,
            )
        };
        if interval != cadence.interval() {
            cadence.set_interval(interval);
        }
        if let Some(selection) = selection {
            selection_generation = Some(generation);
            let selected = volumes
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter_map(|volume| {
                    let (_, mask) = selection.iter().find(|(id, _)| *id == volume.id)?;
                    (*mask != 0).then(|| (volume.clone(), *mask))
                })
                .collect::<Vec<_>>();
            if selected != active {
                if active.is_empty() {
                    cadence = Cadence::new(Instant::now(), interval);
                }
                active = selected;
                let selected = active
                    .iter()
                    .map(|(volume, mask)| (volume, *mask))
                    .collect::<Vec<_>>();
                sampler.set_volumes(&selected);
            }
        }

        let started = Instant::now();
        if !active.is_empty() && started >= cadence.deadline() {
            let values = sampler.sample();
            let at = Instant::now();
            cadence.complete_poll(started, at);
            let samples = active
                .iter()
                .zip(values)
                .map(|((volume, mask), sample)| Observation {
                    id: volume.id.clone(),
                    mask: *mask,
                    sample,
                })
                .collect();
            let mut state = state.lock().expect("coleta de armazenamento");
            if !state.stopped && state.generation == generation {
                state.sample = Some(Batch {
                    at,
                    interval,
                    samples,
                });
                drop(state);
                consumer.unpark();
            }
        }

        let deadline = if active.is_empty() {
            next_inventory
        } else {
            next_inventory.min(cadence.deadline())
        };
        thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_interval_preserves_a_completed_batch_and_its_original_timing() {
        let initial = Duration::from_secs(1);
        let next = Duration::from_millis(100);
        let worker = Worker {
            state: Arc::new(Mutex::new(State {
                interval: initial,
                selection: Arc::from([("volume".to_owned(), storage::READ)]),
                generation: 7,
                sample: Some(Batch {
                    at: Instant::now(),
                    interval: initial,
                    samples: Vec::new(),
                }),
                ..Default::default()
            })),
            thread: thread::spawn(|| {}),
        };
        worker.set_interval(next);
        assert_eq!(worker.take_sample().unwrap().interval, initial);
        let state = worker.state.lock().unwrap();
        assert_eq!(state.interval, next);
        assert_eq!(state.generation, 7);
        assert_eq!(state.selection[0].1, storage::READ);
    }

    #[test]
    fn shutdown_waits_for_prompt_worker_cleanup() {
        let state = Arc::new(Mutex::new(State::default()));
        let worker_state = Arc::clone(&state);
        let (cleaned, result) = std::sync::mpsc::channel();
        let worker = Worker {
            state,
            thread: thread::spawn(move || {
                while !worker_state.lock().unwrap().stopped {
                    thread::park();
                }
                cleaned.send(()).unwrap();
            }),
        };
        drop(worker);
        assert!(result.try_recv().is_ok());
    }
}
