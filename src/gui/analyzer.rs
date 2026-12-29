//! Modeless analysis window. Only Win32 controls and drawing run on the panel's
//! message loop. A single cancellable reader owns the file and the block index.
use super::*;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_TAB;

mod controls;
mod data;
mod draw;
mod layout;
mod overlay;
use layout::Geometry;
#[cfg(test)]
mod tests;
use data::{Catalog, Format, Log, Query, RES, View};

#[cfg(test)]
pub(super) fn verify_capture(path: &Path, pid: u32) -> u64 {
    let mut log = Log::open(path, &|| false).unwrap();
    assert_eq!(log.info.warnings, 0);
    assert_eq!(log.info.lost, Some(0));
    let mut q = log.info.initial();
    // One physical line can now represent several CPU samples.
    assert_eq!(q.series(&log.info).key, "cpu-usage");
    let system = log.view(q, &|| false).unwrap().primary.stats;
    q.app = log.info.apps.iter().position(|(_, id)| *id == pid);
    assert!(q.app.is_some());
    q.sensor = 1;
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(v.events.len(), 2);
    assert!(v.primary.stats.max > 0.);
    let out = path.with_file_name("test-analysis.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = std::fs::read_to_string(&out).unwrap();
    std::fs::remove_file(out).unwrap();
    assert!(report.contains("# ranking\tCPU\t1"));
    assert!(!report.contains("-noprofile") && !report.contains("\\powershell.exe"));
    let live = std::fs::read_to_string(path).unwrap();
    let ranks = |s: &str| {
        s.lines()
            .filter(|l| l.starts_with("# ranking\t"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(ranks(&live), ranks(&report));
    system.count + system.missing
}

const OPEN: usize = 1;
const RELOAD: usize = 2;
const CSV: usize = 3;
const AI: usize = 4;
const LESS: usize = 5;
const MORE: usize = 6;
const ALL: usize = 7;
const COMPARE: usize = 8;
const APP: usize = 9;
const SENSOR: usize = 10;
const BUTTONS: [&str; 8] = [
    "Abrir log…",
    "Atualizar",
    "Série CSV…",
    "Resumo para IA…",
    "−",
    "+",
    "Tudo",
    "Comparar",
];
const POLL: usize = 1;

enum Task {
    Open(PathBuf),
    Read(Query, Vec<usize>),
    Save(Query, Format, PathBuf),
}
enum Reply {
    Opened(PathBuf, Arc<Catalog>),
    Chart(Box<View>),
    Saved(PathBuf),
}
type Answer = (u64, io::Result<Reply>);
struct Worker {
    tx: mpsc::Sender<(u64, Task)>,
    rx: mpsc::Receiver<Answer>,
    revision: Arc<AtomicU64>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

fn resolve(path: PathBuf) -> io::Result<PathBuf> {
    if path.is_dir() {
        let direct = path.join("log.txt");
        if direct.is_file() {
            return Ok(direct);
        }
        return std::fs::read_dir(path)?
            .flatten()
            .filter(|d| {
                d.file_type().is_ok_and(|ty| ty.is_dir())
                    && d.file_name().to_string_lossy().starts_with("20")
            })
            .map(|d| d.path().join("log.txt"))
            .filter(|f| f.is_file())
            .max()
            .ok_or_else(|| {
                io::Error::other("Nenhum log na pasta. Use Abrir log para escolher um arquivo.")
            });
    }
    if path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("timeline.txt"))
    {
        return Ok(path.with_file_name("log.txt"));
    }
    Ok(path)
}

impl Worker {
    fn start() -> io::Result<Self> {
        let (tx, jobs) = mpsc::channel();
        let (replies, rx) = mpsc::channel();
        let revision = Arc::new(AtomicU64::new(0));
        let current = revision.clone();
        std::thread::Builder::new()
            .name("argos-analise".into())
            .spawn(move || {
                let mut log: Option<Log> = None;
                while let Ok((id, task)) = jobs.recv() {
                    let cancelled = || current.load(Ordering::Relaxed) != id;
                    if cancelled() {
                        continue;
                    }
                    let answer = (|| {
                        if let Task::Open(path) = task {
                            let path = resolve(path)?;
                            let next = Log::open(&path, &cancelled)?;
                            let info = next.info.clone();
                            log = Some(next);
                            return Ok(Reply::Opened(path, info));
                        }
                        let active = log
                            .as_mut()
                            .ok_or_else(|| io::Error::other("Abra uma sessão."))?;
                        match task {
                            Task::Read(q, extra) => Ok(Reply::Chart(Box::new(
                                active.compare(q, &extra, &cancelled)?,
                            ))),
                            Task::Save(q, f, path) => {
                                active.export(q, f, &path, &cancelled)?;
                                Ok(Reply::Saved(path))
                            }
                            Task::Open(_) => unreachable!(),
                        }
                    })();
                    if !cancelled() && replies.send((id, answer)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { tx, rx, revision })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hover {
    Curve(usize),
    Event(usize),
    Rank(usize),
}

struct Viewer {
    hwnd: HWND,
    theme: Theme,
    dpi: u32,
    fonts: skin::Fonts,
    buffer: BackBuffer,
    worker: Worker,
    path: Option<PathBuf>,
    root: Option<PathBuf>,
    info: Option<Arc<Catalog>>,
    q: Query,
    view: Option<Box<View>>,
    extra: Vec<usize>,
    hidden: u8,
    mb: bool,
    message: String,
    loading: bool,
    saving: bool,
    drag: Option<(i32, i32)>,
    scroll: usize,
    hovered: Option<Hover>,
}

// One UI thread, one analyzer. A temporary Rc keeps the state alive across
// synchronous messages and common file dialogs, including panel shutdown.
thread_local! {
    static ACTIVE: RefCell<Option<Rc<RefCell<Viewer>>>>=const { RefCell::new(None) };
    static HANDLE: std::cell::Cell<HWND>=const {std::cell::Cell::new(null_mut())};
}

pub(super) fn keyboard(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN || msg.wParam != VK_TAB as usize {
        return false;
    }
    let hwnd = HANDLE.get();
    !hwnd.is_null()
        && unsafe { GetAncestor(msg.hwnd, GA_ROOT) == hwnd && IsDialogMessageW(hwnd, msg) != 0 }
}
pub(super) fn close() {
    let hwnd = HANDLE.get();
    if !hwnd.is_null() {
        unsafe { DestroyWindow(hwnd) };
    }
}

pub(super) fn sync_theme(theme: Theme) {
    if let Some(cell) = ACTIVE.with_borrow(Clone::clone)
        && let Ok(mut v) = cell.try_borrow_mut()
        && v.theme != theme
    {
        v.theme = theme;
        v.restyle();
    }
}

pub(super) fn open(
    theme: Theme,
    root: Option<PathBuf>,
    last: Option<PathBuf>,
) -> Result<(), String> {
    let old = HANDLE.get();
    if !old.is_null() {
        sync_theme(theme);
        unsafe {
            if IsIconic(old) != 0 {
                ShowWindow(old, SW_RESTORE);
            }
            SetForegroundWindow(old);
        }
        return Ok(());
    }
    let initial = last.or_else(|| root.clone().filter(|p| p.is_dir()));
    let hwnd = create(theme, root)?;
    unsafe {
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
    }
    if let Some(path) = initial
        && let Some(cell) = ACTIVE.with_borrow(Clone::clone)
    {
        cell.borrow_mut().send(Task::Open(path));
    }
    Ok(())
}

fn create(theme: Theme, root: Option<PathBuf>) -> Result<HWND, String> {
    let worker = Worker::start().map_err(|e| e.to_string())?;
    unsafe {
        let class = w!("ArgosTelemetryViewer");
        let instance = GetModuleHandleW(null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hIcon: LoadIconW(instance, ARGOS_ICON),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class,
            ..Default::default()
        });
        let mut work = RECT::default();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut work).cast(), 0);
        let dpi = GetDpiForSystem().max(96);
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class,
            w!("ARGOS — Analisador de Telemetria"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            scale(1180, dpi).min(width(work).max(880)),
            scale(760, dpi).min(height(work).max(580)),
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(window_error("abrir o analisador"));
        }
        let guard = OwnedWindow(hwnd);
        for id in [OPEN, RELOAD, APP, SENSOR, COMPARE, LESS, MORE, ALL, CSV, AI] {
            let (kind, title, style) = if id >= APP {
                (
                    w!("COMBOBOX"),
                    wide(""),
                    WS_VSCROLL | (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32,
                )
            } else {
                (w!("BUTTON"), wide(BUTTONS[id - 1]), BS_OWNERDRAW as u32)
            };
            let control = CreateWindowExW(
                0,
                kind,
                title.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
                0,
                0,
                1,
                1,
                hwnd,
                id as HMENU,
                instance,
                null(),
            );
            if control.is_null() || !controls::attach(control, id) {
                return Err(window_error("criar os controles da análise"));
            }
        }
        let mut viewer = Viewer {
            hwnd,
            theme,
            dpi: 0,
            fonts: skin::Fonts::new(96),
            buffer: BackBuffer::default(),
            worker,
            root,
            path: None,
            info: None,
            q: Query::default(),
            view: None,
            extra: Vec::new(),
            hidden: 0,
            mb: false,
            message: "Abra o log.txt de uma sessão do ARGOS.".into(),
            loading: false,
            saving: false,
            drag: None,
            scroll: 0,
            hovered: None,
        };
        viewer.layout();
        viewer.controls();
        viewer.restyle();
        HANDLE.set(hwnd);
        ACTIVE.set(Some(Rc::new(RefCell::new(viewer))));
        std::mem::forget(guard);
        Ok(hwnd)
    }
}

fn choose(hwnd: HWND, root: Option<&Path>, id: usize) -> Option<PathBuf> {
    let (filter, name, extension, title) = match id {
        CSV => (
            "Dados CSV\0*.csv\0",
            "serie.csv",
            "csv",
            "Exportar série e intervalo",
        ),
        AI => (
            "Texto UTF-8\0*.txt\0",
            "analise-ia.txt",
            "txt",
            "Salvar resumo local · inclui processos e origens",
        ),
        _ => (
            "Logs do ARGOS\0*.txt\0Todos os arquivos\0*.*\0",
            "",
            "txt",
            "Abrir log de telemetria",
        ),
    };
    let mut buffer = vec![0u16; 32768];
    let name = wide(name);
    buffer[..name.len()].copy_from_slice(&name);
    let (filter, ext, title) = (wide(filter), wide(extension), wide(title));
    let initial = root.map(|p| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>());
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrDefExt: ext.as_ptr(),
        lpstrInitialDir: initial.as_ref().map_or(null(), |s| s.as_ptr()),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_DONTADDTORECENT
            | if id == OPEN { OFN_FILEMUSTEXIST } else { 0 },
        ..Default::default()
    };
    let ok = unsafe {
        if id == OPEN {
            GetOpenFileNameW(&mut ofn)
        } else {
            GetSaveFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let mut path = PathBuf::from(OsString::from_wide(
        &buffer[..buffer.iter().position(|&c| c == 0)?],
    ));
    if id != OPEN {
        path.set_extension(extension);
    }
    Some(path)
}

fn combo(hwnd: HWND, id: usize, names: impl Iterator<Item = String>, index: usize) {
    unsafe {
        let cb = GetDlgItem(hwnd, id as i32);
        SendMessageW(cb, WM_SETREDRAW, 0, 0);
        SendMessageW(cb, CB_RESETCONTENT, 0, 0);
        for name in names {
            SendMessageW(cb, CB_ADDSTRING, 0, wide(&name).as_ptr() as LPARAM);
        }
        SendMessageW(cb, CB_SETCURSEL, index, 0);
        SendMessageW(cb, WM_SETREDRAW, 1, 0);
        invalidate(cb);
    }
}

impl Viewer {
    fn controls(&self) {
        for id in OPEN..=SENSOR {
            let enable = !self.loading
                && !self.saving
                && (id == OPEN || self.info.is_some())
                && (!matches!(id, AI | CSV) || self.view.is_some());
            unsafe {
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    GetDlgItem(self.hwnd, id as i32),
                    i32::from(enable),
                );
            }
        }
    }
    fn send(&mut self, task: Task) {
        self.loading = matches!(task, Task::Open(_));
        self.saving = matches!(task, Task::Save(..));
        self.message = match task {
            Task::Open(_) => "Indexando sessão…",
            Task::Read(..) => "Lendo intervalo…",
            Task::Save(..) => "Exportando para o computador…",
        }
        .into();
        self.controls();
        let id = self.worker.revision.fetch_add(1, Ordering::Relaxed) + 1;
        if self.worker.tx.send((id, task)).is_err() {
            self.error("Leitor indisponível. Reabra o analisador.".into());
            return;
        }
        unsafe {
            SetTimer(self.hwnd, POLL, 40, None);
        }
        invalidate(self.hwnd);
    }
    fn error(&mut self, message: String) {
        self.message = message;
        self.loading = false;
        self.saving = false;
        self.controls();
        unsafe {
            KillTimer(self.hwnd, POLL);
        }
        invalidate(self.hwnd);
    }
    fn poll(&mut self) {
        let reply = match self.worker.rx.try_recv() {
            Ok((id, reply)) if id == self.worker.revision.load(Ordering::Relaxed) => reply,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error("O leitor foi encerrado.".into());
                return;
            }
            _ => return,
        };
        self.loading = false;
        self.saving = false;
        unsafe {
            KillTimer(self.hwnd, POLL);
        }
        match reply {
            Err(e) => self.error(e.to_string()),
            Ok(Reply::Opened(path, info)) => {
                let mut q = info.initial();
                let previous = std::mem::take(&mut self.extra);
                self.hidden = 0;
                if self.path.as_ref() == Some(&path)
                    && let Some(old) = &self.info
                {
                    self.extra = previous
                        .iter()
                        .filter_map(|&i| {
                            let sensor = old.sensors.get(i)?;
                            info.sensors.iter().position(|s| s == sensor)
                        })
                        .collect();
                    if let Some(i) = self.q.app {
                        if let Some(j) = info.apps.iter().position(|a| a == &old.apps[i]) {
                            q.app = Some(j);
                            q.sensor = if self.q.sensor < RES.len() {
                                self.q.sensor
                            } else {
                                info.devices
                                    .iter()
                                    .position(|id| id == &old.devices[self.q.sensor - RES.len()])
                                    .map_or(3, |i| i + RES.len())
                            };
                        }
                    } else if let Some(i) = info
                        .sensors
                        .iter()
                        .position(|s| s == &old.sensors[self.q.sensor])
                    {
                        q.sensor = i;
                    }
                    q.to = if self.q.to == old.end {
                        info.end
                    } else {
                        self.q.to.min(info.end)
                    };
                    q.from = self.q.from.min(q.to);
                    q.cursor = if self.q.cursor == old.end {
                        q.to
                    } else {
                        self.q.cursor.clamp(q.from, q.to)
                    };
                }
                self.path = Some(path);
                self.q = q;
                self.info = Some(info.clone());
                combo(
                    self.hwnd,
                    APP,
                    (0..=info.apps.len()).filter_map(|i| self.option_label(APP, i)),
                    q.app.map_or(0, |i| i + 1),
                );
                self.sensors();
                self.refresh();
            }
            Ok(Reply::Chart(view)) => {
                let rows = Geometry::new(client(self.hwnd), self.dpi).rows;
                self.scroll = view
                    .events
                    .partition_point(|e| e.ms < self.q.cursor)
                    .saturating_sub(rows / 2)
                    .min(view.events.len().saturating_sub(rows));
                self.hovered = None;
                self.view = Some(view);
                self.message.clear();
            }
            Ok(Reply::Saved(path)) => self.message = format!("Salvo em {}", path.display()),
        }
        self.controls();
        invalidate(self.hwnd);
    }
    fn sensors(&self) {
        if let Some(c) = &self.info {
            let count = if self.q.app.is_some() {
                RES.len() + c.devices.len()
            } else {
                c.sensors.len()
            };
            combo(
                self.hwnd,
                SENSOR,
                (0..count).filter_map(|i| self.option_label(SENSOR, i)),
                self.q.sensor,
            );
        }
    }
    fn refresh(&mut self) {
        self.view = None;
        self.drag = None;
        self.hovered = None;
        overlay::normalize(self);
        self.send(Task::Read(self.q, self.extra.clone()));
    }
    fn zoom(&mut self, inward: bool, focus: u64) {
        let Some(info) = &self.info else {
            return;
        };
        let length = self.q.to - self.q.from;
        self.q.zoom(
            info.end,
            focus,
            if inward {
                length / 2
            } else {
                length.max(1) * 2
            },
        );
        self.refresh();
    }
    fn command(&mut self, id: usize, code: u32) {
        if self.loading || self.saving {
            return;
        }
        let Some(c) = &self.info else {
            return;
        };
        match id {
            RELOAD => {
                if let Some(path) = &self.path {
                    self.send(Task::Open(path.clone()));
                }
            }
            MORE | LESS => self.zoom(id == MORE, self.q.cursor),
            ALL => {
                self.q.from = 0;
                self.q.to = c.end;
                self.refresh();
            }
            APP | SENSOR if code == CBN_SELCHANGE => {
                let index = unsafe { SendDlgItemMessageW(self.hwnd, id as i32, CB_GETCURSEL, 0, 0) }
                    as usize;
                if id == APP && index <= c.apps.len() {
                    let previous = self.q.app;
                    self.q.app = index.checked_sub(1);
                    if self.q.app.is_none() && c.sensors.is_empty() {
                        self.q.app = Some(0);
                        unsafe {
                            SendDlgItemMessageW(self.hwnd, APP as i32, CB_SETCURSEL, 1, 0);
                        }
                    }
                    if previous.is_some() != self.q.app.is_some() {
                        self.q.sensor = if self.q.app.is_some() {
                            0
                        } else {
                            c.initial().sensor
                        };
                        self.sensors();
                    }
                } else if id == SENSOR
                    && index
                        < if self.q.app.is_some() {
                            RES.len() + c.devices.len()
                        } else {
                            c.sensors.len()
                        }
                {
                    self.q.sensor = index;
                } else {
                    return;
                }
                self.hidden = 0;
                self.refresh();
            }
            _ => (),
        }
    }
}

fn file_command(cell: &RefCell<Viewer>, id: usize) {
    let (hwnd, dir, q) = {
        let Ok(v) = cell.try_borrow() else {
            return;
        };
        if v.loading || v.saving || (id != OPEN && v.view.is_none()) {
            return;
        }
        let dir = if id == OPEN {
            v.root.clone()
        } else {
            v.path.as_deref().and_then(Path::parent).map(Path::to_owned)
        };
        (v.hwnd, dir, v.q)
    };
    if let Some(path) = choose(hwnd, dir.as_deref(), id)
        && HANDLE.get() == hwnd
    {
        let task = match id {
            CSV => Task::Save(q, Format::Csv, path),
            AI => Task::Save(q, Format::Report, path),
            _ => Task::Open(path),
        };
        cell.borrow_mut().send(task);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if hwnd != HANDLE.get() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_NCDESTROY {
            HANDLE.set(null_mut());
            ACTIVE.set(None);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let Some(cell) = ACTIVE.with_borrow(Clone::clone) else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        if msg == WM_COMMAND && wp & 0xffff == COMPARE {
            overlay::picker::show(&cell);
            return 0;
        }
        if msg == WM_COMMAND && matches!(wp & 0xffff, OPEN | CSV | AI) {
            file_command(&cell, wp & 0xffff);
            return 0;
        }
        let Ok(mut v) = cell.try_borrow_mut() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_GETMINMAXINFO => {
                let target = &mut *(lp as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(hwnd).min(120);
                target.ptMinTrackSize = POINT {
                    x: scale(880, dpi),
                    y: scale(600, dpi),
                };
            }
            WM_COMMAND => {
                let id = wp & 0xffff;
                if matches!(id, APP | SENSOR) {
                    invalidate(GetDlgItem(hwnd, id as i32));
                }
                v.command(id, (wp >> 16) as u32);
            }
            WM_TIMER if wp == POLL => v.poll(),
            WM_CTLCOLORLISTBOX => {
                let dc = wp as HDC;
                let colors = skin::Colors::new(v.theme);
                SetBkColor(dc, colors.field);
                SetTextColor(dc, colors.menu.text);
                SetDCBrushColor(dc, colors.field);
                return GetStockObject(DC_BRUSH) as LRESULT;
            }
            WM_DPICHANGED => {
                let area = *(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    area.left,
                    area.top,
                    width(area),
                    height(area),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                v.layout();
            }
            WM_SIZE if wp != SIZE_MINIMIZED as usize => v.layout(),
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                if !dc.is_null() {
                    v.paint(dc);
                }
                EndPaint(hwnd, &ps);
            }
            WM_DRAWITEM if (APP..=SENSOR).contains(&wp) => {
                v.choice(&*(lp as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_DRAWITEM if (OPEN..=COMPARE).contains(&wp) => {
                v.button(wp, &*(lp as *const DRAWITEMSTRUCT));
                return 1;
            }
            windows_sys::Win32::UI::Controls::WM_MOUSELEAVE
            | WM_MOUSEWHEEL
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_MOUSEMOVE
            | WM_CAPTURECHANGED
                if !v.loading && !v.saving =>
            {
                v.pointer(msg, wp, lp);
            }
            _ => {
                drop(v);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
        }
        0
    }
}
