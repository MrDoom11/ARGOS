//! Pull only new hardware errors and warnings. No log scan, no external process.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_ITEMS, ERROR_TIMEOUT, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::EventLog::*;
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows_sys::core::w;

struct Subscription {
    signal: OwnedHandle,
    handle: EVT_HANDLE,
    count: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe { EvtClose(self.handle) };
    }
}

impl Subscription {
    fn open() -> Option<Self> {
        // Auto-reset avoids losing wakeups between draining the queue and waiting again.
        let signal = unsafe { CreateEventW(null(), 0, 0, null()) };
        if signal.is_null() {
            return None;
        }
        let signal = unsafe { OwnedHandle::from_raw_handle(signal) };
        let handle = unsafe {
            EvtSubscribe(
                0,
                signal.as_raw_handle(),
                w!("System"),
                w!(
                    "*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2 or Level=3)]]"
                ),
                0,
                null(),
                None,
                EvtSubscribeToFutureEvents | EvtSubscribeStrict,
            )
        };
        #[cfg(test)]
        if handle == 0 {
            eprintln!("WHEA · EvtSubscribe: {}", std::io::Error::last_os_error());
        }
        (handle != 0).then(|| Self {
            signal,
            handle,
            count: 0,
        })
    }

    fn poll(&mut self) -> Option<u64> {
        match unsafe { WaitForSingleObject(self.signal.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => return Some(self.count),
            WAIT_OBJECT_0 => (),
            _ => return None,
        }
        let mut events = [0isize; 16];
        // Bound the work even if the machine is flooding the System log.
        for _ in 0..16 {
            let mut returned = 0;
            if unsafe {
                EvtNext(
                    self.handle,
                    events.len() as u32,
                    events.as_mut_ptr(),
                    0,
                    0,
                    &mut returned,
                )
            } == 0
            {
                let code = std::io::Error::last_os_error().raw_os_error()? as u32;
                return matches!(code, ERROR_NO_MORE_ITEMS | ERROR_TIMEOUT).then_some(self.count);
            }
            for &event in &events[..returned as usize] {
                unsafe { EvtClose(event) };
            }
            self.count += u64::from(returned);
        }
        unsafe { windows_sys::Win32::System::Threading::SetEvent(self.signal.as_raw_handle()) };
        Some(self.count)
    }
}

#[derive(Default)]
pub(crate) struct Counter {
    subscription: Option<Subscription>,
    retry_at: Option<Instant>,
}

impl Counter {
    pub(crate) fn sample(&mut self, enabled: bool) -> Option<u64> {
        if !enabled {
            *self = Self::default();
            return None;
        }
        let now = Instant::now();
        if self.subscription.is_none() && self.retry_at.is_none_or(|at| now >= at) {
            self.retry_at = Some(now + Duration::from_secs(30));
            self.subscription = Subscription::open();
        }
        let count = self.subscription.as_mut()?.poll();
        if count.is_none() {
            self.subscription = None;
        }
        count
    }
}
