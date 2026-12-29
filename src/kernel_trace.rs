use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_WMI_INSTANCE_NOT_FOUND,
    GetLastError, SetLastError,
};
use windows_sys::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, CloseTrace, ControlTraceW, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP,
    EVENT_TRACE_CONTROL_UPDATE, EVENT_TRACE_LOGFILEW, EVENT_TRACE_LOGFILEW_0,
    EVENT_TRACE_LOGFILEW_1, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE,
    EVENT_TRACE_SYSTEM_LOGGER_MODE, OpenTraceW, PROCESS_TRACE_MODE_EVENT_RECORD,
    PROCESS_TRACE_MODE_RAW_TIMESTAMP, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE,
    ProcessTrace, StartTraceW, WNODE_FLAG_TRACED_GUID,
};
use windows_sys::Win32::System::Performance::QueryPerformanceCounter;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::core::GUID;

const LOST_EVENT: GUID = GUID::from_u128(0x6a399ae0_4bc6_4de9_870b_3657f8947e7e);
const NAME_CAPACITY: usize = 64;

// Same raw timestamp domain as the system loggers (ClientContext = 1).
pub(crate) fn counter() -> i64 {
    let mut tick = 0;
    unsafe {
        QueryPerformanceCounter(&mut tick);
    }
    tick
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TraceError {
    pub stage: &'static str,
    pub code: Option<u32>,
}

impl TraceError {
    fn at(stage: &'static str, error: io::Error) -> Self {
        Self {
            stage,
            code: error.raw_os_error().map(|n| n as u32),
        }
    }
}

impl std::fmt::Display for TraceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.stage)?;
        if let Some(n) = self.code {
            write!(f, " · Win32 {n}")?;
        }
        Ok(())
    }
}

pub(crate) struct Trace {
    trace: PROCESSTRACE_HANDLE,
    session: Option<Session>,
    worker: Option<JoinHandle<u32>>,
    loss: Arc<AtomicBool>,
}

impl Trace {
    pub(crate) fn open<F: FnMut(&Event<'_>) + Send + 'static>(
        name: &'static str,
        id: GUID,
        flags: u32,
        callback: F,
    ) -> Result<Self, TraceError> {
        let session = Session::start(name, id, flags)?;
        let loss = Arc::new(AtomicBool::new(false));
        let context = Context {
            callback,
            loss: Arc::clone(&loss),
        };
        let (startup, ready) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("argos-kernel-etw".into())
            .spawn(move || consume(name, context, startup))
            .map_err(|e| TraceError::at("thread ETW", e))?;
        let trace = match ready.recv() {
            Ok(Ok(trace)) => trace,
            result => {
                let _ = worker.join();
                return Err(match result {
                    Ok(Err(e)) => TraceError::at("OpenTraceW", e),
                    _ => TraceError {
                        stage: "thread ETW",
                        code: None,
                    },
                });
            }
        };
        Ok(Self {
            trace,
            session: Some(session),
            worker: Some(worker),
            loss,
        })
    }

    pub(crate) fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    pub(crate) fn stopped(mut self) -> TraceError {
        debug_assert!(!self.is_running());
        let code = self.worker.take().and_then(|w| w.join().ok());
        TraceError {
            stage: "ProcessTrace encerrado",
            code,
        }
    }

    // Update just this system logger. Retain real-time consumption and
    // specify every provider to keep, including ones already active.
    pub(crate) fn set_flags(&self, flags: u32) -> Result<(), TraceError> {
        let session = self.session.as_ref().expect("sessão ETW");
        let mut props = SessionProperties::new(session.id, flags);
        props.native.BufferSize = 0;
        props.native.FlushTimer = 0;
        props.native.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        let code = unsafe {
            ControlTraceW(
                session.handle,
                null(),
                &raw mut props.native,
                EVENT_TRACE_CONTROL_UPDATE,
            )
        };
        status("ControlTraceW UPDATE", code)
    }

    pub(crate) fn take_loss(&self) -> bool {
        self.loss.swap(false, Ordering::Relaxed)
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        // A real-time consumer can be closed while ProcessTrace is running.
        unsafe { CloseTrace(self.trace) };
        drop(self.session.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[repr(C)]
struct SessionProperties {
    native: EVENT_TRACE_PROPERTIES,
    name: [u16; NAME_CAPACITY],
}

impl SessionProperties {
    fn new(id: GUID, flags: u32) -> Self {
        let mut native = EVENT_TRACE_PROPERTIES::default();
        native.Wnode.BufferSize = size_of::<Self>() as u32;
        native.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        native.Wnode.ClientContext = 1;
        native.Wnode.Guid = id;
        native.BufferSize = 16; // KiB per buffer.
        native.LogFileMode = EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        native.EnableFlags = flags;
        native.FlushTimer = 1;
        native.LoggerNameOffset = offset_of!(Self, name) as u32;
        Self {
            native,
            name: [0; NAME_CAPACITY],
        }
    }
}

struct Session {
    handle: CONTROLTRACE_HANDLE,
    id: GUID,
    _marker: OwnedHandle,
}

impl Session {
    fn start(label: &str, id: GUID, flags: u32) -> Result<Self, TraceError> {
        let name = session_name(label);
        // The marker lives as long as the owner, including while stopping the session.
        let marker = acquire_marker(label).map_err(|e| TraceError::at("CreateEventW", e))?;
        let mut handle = CONTROLTRACE_HANDLE::default();
        let mut result = start_session(&mut handle, &name, id, flags);
        if result == ERROR_ALREADY_EXISTS {
            // With exclusive ownership of the marker, this named session was left by ARGOS.
            let stopped = stop_session(CONTROLTRACE_HANDLE::default(), name.as_ptr());
            if !matches!(stopped, ERROR_WMI_INSTANCE_NOT_FOUND | ERROR_MORE_DATA) {
                status("ControlTraceW STOP", stopped)?;
            }
            result = start_session(&mut handle, &name, id, flags);
            status("StartTraceW após limpeza", result)?;
        } else {
            status("StartTraceW", result)?;
        }
        Ok(Self {
            handle,
            id,
            _marker: marker,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        stop_session(self.handle, null());
    }
}

fn session_name(label: &str) -> [u16; NAME_CAPACITY] {
    let mut name = [0; NAME_CAPACITY];
    for (destination, unit) in name.iter_mut().zip(label.encode_utf16()) {
        *destination = unit;
    }
    name
}

fn acquire_marker(label: &str) -> io::Result<OwnedHandle> {
    let marker: Vec<u16> = format!("Global\\{label}\0").encode_utf16().collect();
    // A named event is used for its atomic creation and kernel-managed lifetime.
    unsafe { SetLastError(ERROR_SUCCESS) };
    let handle = unsafe { CreateEventW(null(), 0, 0, marker.as_ptr()) };
    let error = unsafe { GetLastError() };
    if handle.is_null() {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    if error == ERROR_ALREADY_EXISTS {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    Ok(handle)
}

fn start_session(
    handle: &mut CONTROLTRACE_HANDLE,
    name: &[u16; NAME_CAPACITY],
    id: GUID,
    flags: u32,
) -> u32 {
    let mut properties = SessionProperties::new(id, flags);
    unsafe { StartTraceW(handle, name.as_ptr(), &raw mut properties.native) }
}

fn stop_session(handle: CONTROLTRACE_HANDLE, name: *const u16) -> u32 {
    let mut properties = SessionProperties::new(GUID::from_u128(0), 0);
    unsafe {
        ControlTraceW(
            handle,
            name,
            &raw mut properties.native,
            EVENT_TRACE_CONTROL_STOP,
        )
    }
}

struct Context<F> {
    callback: F,
    loss: Arc<AtomicBool>,
}

fn consume<F: FnMut(&Event<'_>)>(
    label: &str,
    mut context: Context<F>,
    ready: SyncSender<io::Result<PROCESSTRACE_HANDLE>>,
) -> u32 {
    let mut name = session_name(label);
    let mut logfile = EVENT_TRACE_LOGFILEW {
        LoggerName: name.as_mut_ptr(),
        Anonymous1: EVENT_TRACE_LOGFILEW_0 {
            // ClientContext = 1. Retain QPC ticks to group delayed transfers by
            // event time rather than the instant ProcessTrace delivers a buffer.
            ProcessTraceMode: PROCESS_TRACE_MODE_EVENT_RECORD
                | PROCESS_TRACE_MODE_REAL_TIME
                | PROCESS_TRACE_MODE_RAW_TIMESTAMP,
        },
        Anonymous2: EVENT_TRACE_LOGFILEW_1 {
            EventRecordCallback: Some(on_event::<F>),
        },
        Context: (&raw mut context).cast(),
        ..Default::default()
    };
    let trace = unsafe { OpenTraceW(&mut logfile) };
    if trace.Value == usize::MAX as u64 {
        let error = unsafe { GetLastError() };
        let _ = ready.send(Err(io::Error::from_raw_os_error(error as i32)));
        return error;
    }
    if ready.send(Ok(trace)).is_err() {
        unsafe { CloseTrace(trace) };
        return ERROR_SUCCESS;
    }
    // The callback context stays at a stable address until ProcessTrace returns.
    unsafe { ProcessTrace(&trace, 1, null(), null()) }
}

unsafe extern "system" fn on_event<F: FnMut(&Event<'_>)>(record: *mut EVENT_RECORD) {
    let Some(record) = (unsafe { record.as_ref() }) else {
        return;
    };
    // ProcessTrace invokes this on the consumer thread with the context set by OpenTrace.
    let Some(context) = (unsafe { record.UserContext.cast::<Context<F>>().as_mut() }) else {
        return;
    };
    let header = &record.EventHeader;
    if same_provider(&header.ProviderId, &LOST_EVENT)
        && matches!(header.EventDescriptor.Opcode, 32 | 33)
    {
        context.loss.store(true, Ordering::Relaxed);
    } else if !record.UserData.is_null() {
        // ProcessTrace owns both regions until this callback returns.
        let data = unsafe {
            std::slice::from_raw_parts(record.UserData.cast(), record.UserDataLength.into())
        };
        (context.callback)(&Event { header, data });
    }
}

pub(crate) struct Event<'a> {
    pub(crate) header: &'a windows_sys::Win32::System::Diagnostics::Etw::EVENT_HEADER,
    pub(crate) data: &'a [u8],
}

pub(crate) fn same_provider(left: &GUID, right: &GUID) -> bool {
    left.data1 == right.data1
        && left.data2 == right.data2
        && left.data3 == right.data3
        && left.data4 == right.data4
}

fn status(stage: &'static str, code: u32) -> Result<(), TraceError> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(TraceError {
            stage,
            code: Some(code),
        })
    }
}
