use super::*;
use crate::recording::{Options, Session};
mod settings;
use board::DropdownHotkey;
use std::path::PathBuf;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};

pub(super) const HOTKEY: i32 = 2;

const STARTED: &str = "Log iniciado.";
const SAVED: &str = "Log encerrado e salvo.";
const START_FAILED: &str = "Falha ao iniciar o log. Veja Logs.";
const SAVE_FAILED: &str = "Log incompleto. Veja o erro em Logs.";

#[derive(Default)]
pub(super) struct Runtime {
    session: Option<Session>,
    stopping: bool,
    hotkey: Option<DropdownHotkey>,
    registered: bool,
    error: Option<String>,
    save_failed: bool,
    pub(super) timeline: Arc<std::sync::Mutex<crate::recording::Timeline>>,
    directory: Option<PathBuf>,
    settings: settings::Settings,
}

fn config() -> Option<PathBuf> {
    Some(board::config_path()?.with_file_name("recording.conf"))
}

fn root() -> io::Result<PathBuf> {
    board::config_path()
        .map(|path| path.with_file_name("Logs"))
        .ok_or_else(|| io::Error::other("Pasta local do ARGOS indisponível"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Off,
    Recording,
    Saving,
    Failed,
}

impl Runtime {
    pub(super) fn status(&self) -> Status {
        if self.stopping {
            Status::Saving
        } else if self.session.is_some() {
            Status::Recording
        } else if self.error.is_some() {
            Status::Failed
        } else {
            Status::Off
        }
    }

    pub(super) fn active(&self) -> bool {
        self.status() == Status::Recording
    }

    pub(super) fn sensors_only(&self) -> bool {
        self.settings.sensors_only
    }
    fn folder(&self) -> io::Result<PathBuf> {
        self.settings.path.clone().map_or_else(root, Ok)
    }

    pub(super) fn has_session(&self) -> bool {
        self.directory.is_some()
    }

    pub(super) fn finished(&self) -> bool {
        self.session.as_ref().is_some_and(Session::finished)
    }

    pub(super) fn toggle_item(&self, menu: &Menu) {
        match self.status() {
            Status::Saving => menu.label("Finalizando log…"),
            Status::Recording => menu.item_icon(LOG_TOGGLE, "Encerrar log", Icon::Stop),
            _ => menu.item_icon(LOG_TOGGLE, "Iniciar log", Icon::Sampling),
        }
    }

    pub(super) fn menu(&self, menu: &Menu) {
        self.toggle_item(menu);
        menu.item_icon(LOG_ANALYZE, "Analisar logs…", Icon::History);
        if self.error.is_some() {
            menu.item_icon(LOG_ERROR, "Ver erro do log", Icon::Error);
        }
        if let Some(key) = self.hotkey {
            menu.item_icon(
                LOG_HOTKEY,
                &format!("Atalho · {}", hotkey::label(key).replace('&', "&&")),
                Icon::Keyboard,
            );
            if !self.registered {
                menu.label("Atalho indisponível. Escolha outro.");
            }
            menu.item_icon(LOG_CLEAR_HOTKEY, "Remover atalho", Icon::Delete);
        } else {
            menu.item_icon(LOG_HOTKEY, "Definir atalho global…", Icon::Keyboard);
        }
        if self.session.is_none() {
            menu.item_icon(LOG_SETTINGS, "Configurações de log…", Icon::Settings);
        }
        if self.save_failed {
            menu.label("Alterações válidas só nesta sessão");
        }
        menu.item_icon(LOG_FOLDER, "Abrir pasta de logs", Icon::Storage);
    }

    fn bind(&mut self, hwnd: HWND) {
        if let Some(key) = self.hotkey {
            self.registered =
                unsafe { RegisterHotKey(hwnd, HOTKEY, key.modifiers | MOD_NOREPEAT, key.key) } != 0;
        }
    }

    pub(super) fn unbind(&mut self, hwnd: HWND) {
        if std::mem::take(&mut self.registered) {
            unsafe { UnregisterHotKey(hwnd, HOTKEY) };
        }
    }

    pub(super) fn matches(&self, lp: LPARAM) -> bool {
        self.registered
            && self.hotkey.is_some_and(|key| {
                (u32::from(lp as u16) & !MOD_NOREPEAT) == key.modifiers
                    && u32::from((lp >> 16) as u16) == key.key
            })
    }

    pub(super) fn restore(&mut self, hwnd: HWND) {
        if let Some(text) = config().and_then(|path| {
            use std::io::Read;
            let mut text = String::new();
            std::fs::File::open(path)
                .ok()?
                .take(32768)
                .read_to_string(&mut text)
                .ok()?;
            Some(text)
        }) {
            let mut lines = text.lines();
            self.hotkey = lines.next().and_then(DropdownHotkey::decode);
            self.settings = settings::Settings::decode(lines);
        }
        self.bind(hwnd);
    }

    fn save(&mut self) {
        let hotkey = self
            .hotkey
            .map_or_else(String::new, |k| format!("{},{}", k.modifiers, k.key));
        let bytes = self.settings.encode(&hotkey);
        self.save_failed =
            config().is_none_or(|path| board::replace_file(&path, bytes.as_bytes()).is_err());
    }

    pub(super) fn clear(&mut self, hwnd: HWND) {
        self.unbind(hwnd);
        self.hotkey = None;
        self.save();
    }
}

impl Window {
    fn log_tip(&mut self) {
        if let Some(tray) = &mut self.tray {
            tray.set_tip(match self.log.status() {
                Status::Recording => "ARGOS · Log ativo",
                Status::Saving => "ARGOS · Finalizando log",
                Status::Failed => "ARGOS · Falha no log. Veja Logs.",
                Status::Off => "ARGOS",
            });
        }
    }

    fn start_log(&mut self, root: io::Result<PathBuf>) {
        let options = Options {
            interval_ms: self.board.refresh_ms,
            sensors_only: self.log.settings.sensors_only,
            details: self.log.settings.details,
            limit_minutes: self.log.settings.limit_minutes,
        };
        let message = match root.and_then(|root| Session::start(&root, options)) {
            Ok(session) => {
                self.log.error = None;
                self.log.directory = Some(session.directory.clone());
                self.log.timeline = session.timeline.clone();
                self.monitor.set_recording(Some(session.producer.clone()));
                self.log.session = Some(session);
                STARTED
            }
            Err(error) => {
                self.log.error = Some(error.to_string());
                START_FAILED
            }
        };
        self.log_notice = Some(PanelNotice::new(message));
        self.log_tip();
    }

    pub(super) fn stop_log(&mut self) {
        self.monitor.set_recording(None);
        if let Some(mut session) = self.log.session.take() {
            // A stop request only closes the input queue. Report success after
            // the writer has drained it, written the footer and flushed both files.
            self.log.error = session.stop().err().map(|e| e.to_string());
            self.log_notice = Some(PanelNotice::new(if self.log.error.is_some() {
                SAVE_FAILED
            } else {
                SAVED
            }));
        }
        self.log.stopping = false;
        self.log_tip();
    }
}

pub(super) fn toggle(hwnd: HWND, state: &RefCell<Window>) {
    let Ok(mut app) = state.try_borrow_mut() else {
        return;
    };
    if app.log.finished() {
        // A timer expiry or writer failure can race a click on "Encerrar log".
        // Reap that session without opening a new one or hiding its result.
        app.stop_log();
    } else if let Some(session) = &app.log.session {
        app.monitor.set_recording(None);
        session.request_stop();
        app.log.stopping = true;
        app.log_notice = None;
        app.log_tip();
    } else {
        let folder = app.log.folder();
        app.start_log(folder);
    }
    let visible = unsafe { IsIconic(hwnd) == 0 && IsWindowVisible(hwnd) != 0 };
    let can_show = visible && app.can_show_notice(hwnd);
    app.tick_notices(Instant::now(), can_show);
    drop(app);
    invalidate(hwnd);
}

pub(super) fn choose(hwnd: HWND, state: &RefCell<Window>) {
    let (theme, old) = {
        let mut app = state.borrow_mut();
        app.log.unbind(hwnd);
        (app.board.appearance.theme, app.log.hotkey)
    };
    let chosen = hotkey::choose(hwnd, theme, "Atalho global do log");
    let mut app = state.borrow_mut();
    if let Some(key) = chosen
        && Some(key) != app.board.dropdown.hotkey
    {
        app.log.hotkey = Some(key);
        app.log.bind(hwnd);
        if app.log.registered {
            app.log.save();
            return;
        }
    }
    app.log.hotkey = old;
    app.log.bind(hwnd);
    drop(app);
    if chosen.is_some() {
        show_notice(
            hwnd,
            state,
            "Atalho do log",
            "Essa combinação está indisponível. Escolha outra.",
        );
    }
}

pub(super) fn details(hwnd: HWND, state: &RefCell<Window>) {
    let error = state.borrow().log.error.clone();
    if let Some(error) = error {
        show_notice(hwnd, state, "Logs do ARGOS", &error);
    }
}

pub(super) fn configure(hwnd: HWND, state: &RefCell<Window>) {
    let (theme, settings, interval) = {
        let app = state.borrow();
        if app.log.session.is_some() {
            return;
        }
        (
            app.board.appearance.theme,
            app.log.settings.clone(),
            app.board.refresh_ms,
        )
    };
    if let Some((next, ms)) = settings::choose(hwnd, theme, settings, interval) {
        {
            let mut app = state.borrow_mut();
            if app.log.session.is_some() {
                return;
            }
            if app.log.settings.path != next.path {
                app.log.directory = None;
            }
            app.log.settings = next;
            app.log.save();
        }
        if ms != interval {
            edit_board(hwnd, state, |app| {
                app.board.refresh_ms = ms;
                true
            });
        }
    }
}

pub(super) fn analyze(hwnd: HWND, state: &RefCell<Window>) {
    let (theme, last, folder) = {
        let app = state.borrow();
        (
            app.board.appearance.theme,
            app.log.directory.clone(),
            app.log.folder().ok(),
        )
    };
    if let Err(error) = analyzer::open(theme, folder, last) {
        show_notice(hwnd, state, "Analisador de Telemetria", &error);
    }
}

pub(super) fn open_folder(hwnd: HWND, state: &RefCell<Window>) {
    let last = state.borrow().log.directory.clone();
    let folder = state.borrow().log.folder();
    let result = folder.and_then(|root| {
        std::fs::create_dir_all(&root)?;
        let path = last.filter(|dir| dir.is_dir()).unwrap_or(root);
        crate::desktop_child::open_folder(&path, || open_target(hwnd, path.as_os_str()))
    });
    if let Err(error) = result {
        show_notice(hwnd, state, "Pasta de logs", &error.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_CONTROL, MOD_SHIFT, VK_F9};

    fn test_panel() -> Window {
        let board = Board::new([CPU_USAGE_INDEX, RAM_USED_INDEX]);
        let monitor = Monitor::idle(Vec::new(), 200, board.cpu_metrics());
        Window::new(monitor, board, 96, Source::PortableExact)
    }

    #[test]
    fn log_notice_waits_for_the_panel_and_preserves_remaining_update_time() {
        let mut app = test_panel();
        let now = Instant::now();
        app.update_notice = Some(UpdateNotice::new(CheckNotice::Current));
        assert!(app.tick_notices(now, true));
        let requested = now + Duration::from_secs(2);
        app.log_notice = Some(PanelNotice::new(STARTED));
        assert!(app.tick_notices(requested, true));
        assert!(app.log_notice.as_ref().unwrap().visible());
        assert!(!app.update_notice.as_ref().unwrap().visible());
        let resume = requested + LOG_NOTICE_DURATION;
        assert!(app.tick_notices(resume, true));
        assert!(app.log_notice.is_none());
        assert!(matches!(app.update_notice.as_ref().unwrap().visibility,
            NoticeVisibility::Showing(until) if until==now+UPDATE_NOTICE_DURATION+LOG_NOTICE_DURATION));
        assert!(app.tick_notices(now + UPDATE_NOTICE_DURATION + LOG_NOTICE_DURATION, true));
        assert!(!app.update_notice.as_ref().unwrap().visible());
    }

    #[test]
    fn hidden_panel_keeps_only_the_last_log_notice_and_defers_new_updates() {
        let mut app = test_panel();
        let now = Instant::now();
        app.log_notice = Some(PanelNotice::new(STARTED));
        assert!(!app.tick_notices(now, false));
        app.log_notice = Some(PanelNotice::new(SAVED));
        app.update_notice = Some(UpdateNotice::new(CheckNotice::Current));
        let opened = now + Duration::from_secs(60);
        assert!(!app.tick_notices(opened, false));
        assert!(app.tick_notices(opened, true));
        let log = app.log_notice.as_ref().unwrap();
        assert!(log.visible());
        assert_eq!(log.result, SAVED);
        assert!(matches!(
            app.update_notice.as_ref().unwrap().visibility,
            NoticeVisibility::Pending
        ));
        assert!(app.tick_notices(opened + LOG_NOTICE_DURATION, true));
        assert!(app.log_notice.is_none());
        assert!(app.update_notice.as_ref().unwrap().visible());
    }

    #[test]
    fn failed_log_start_never_announces_a_successful_capture() {
        let mut app = test_panel();
        app.start_log(Err(io::Error::other("destino indisponível")));
        assert!(matches!(app.log.status(), Status::Failed));
        assert_eq!(app.log.error.as_deref(), Some("destino indisponível"));
        assert_eq!(app.log_notice.as_ref().unwrap().result, START_FAILED);
        let now = Instant::now();
        assert!(app.tick_notices(now, true));
        assert!(app.tick_notices(now + LOG_NOTICE_DURATION, true));
        assert!(app.log_notice.is_none());
        assert!(matches!(app.log.status(), Status::Failed));
    }

    #[test]
    fn only_a_bound_recording_combination_can_toggle_the_log() {
        let key = DropdownHotkey::new(MOD_CONTROL | MOD_SHIFT, u32::from(VK_F9)).unwrap();
        let message = ((key.key << 16) | key.modifiers) as LPARAM;
        let mut runtime = Runtime {
            hotkey: Some(key),
            ..Default::default()
        };
        assert!(!runtime.matches(message));
        runtime.registered = true;
        assert!(runtime.matches(message));
        assert!(runtime.matches(message | MOD_NOREPEAT as LPARAM));
        assert!(!runtime.matches(message ^ 1));
        assert!(!runtime.matches(message ^ (1 << 16)));
        assert!(!runtime.active());
    }

    #[test]
    #[ignore = "isolated LocalAppData and live Windows process collection"]
    fn hidden_panel_records_a_real_process_and_stops_via_hotkey() {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        let _guard = TEST_DESKTOP.lock().unwrap_or_else(|p| p.into_inner());
        let temp = std::env::temp_dir();
        let root = root().unwrap();
        assert!(
            root.starts_with(&temp) && !root.exists(),
            "Use a fresh temporary LOCALAPPDATA"
        );
        let board = Board::new([CPU_USAGE_INDEX, RAM_USED_INDEX]);
        let monitor = Monitor::start(Vec::new(), 100, board.cpu_metrics(), 0).unwrap();
        let state = RefCell::new(Window::new(monitor, board, 96, Source::PortableExact));
        let module = unsafe { GetModuleHandleW(null()) };
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            lpszClassName: w!("ArgosHiddenRecordingTest"),
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.lpszClassName,
                null(),
                WS_POPUP,
                0,
                0,
                300,
                200,
                null_mut(),
                null_mut(),
                module,
                (&raw const state).cast(),
            )
        };
        assert!(!hwnd.is_null());
        let guard = OwnedWindow(hwnd);
        assert!(!root.exists() && !state.borrow().log.active());
        let key = DropdownHotkey::new(MOD_CONTROL | MOD_SHIFT, u32::from(VK_F9)).unwrap();
        {
            let mut app = state.borrow_mut();
            app.log.hotkey = Some(key);
            app.log.settings.details = true;
            app.log.save();
            app.log.hotkey = None;
            app.log.settings.details = false;
            app.log.restore(hwnd);
            assert_eq!(app.log.hotkey, Some(key));
            assert!(app.log.settings.details);
            // Simulate WM_HOTKEY even on test machines with this combination reserved.
            app.log.unbind(hwnd);
            app.log.registered = true;
        }
        let send = |key: DropdownHotkey| unsafe {
            SendMessageW(
                hwnd,
                WM_HOTKEY,
                HOTKEY as WPARAM,
                ((key.key << 16) | key.modifiers) as LPARAM,
            );
        };
        send(DropdownHotkey {
            key: key.key + 1,
            ..key
        });
        assert!(!state.borrow().log.active());
        send(key);
        assert!(state.borrow().log.active());
        {
            let app = state.borrow();
            let notice = app.log_notice.as_ref().unwrap();
            assert_eq!(notice.result, STARTED);
            assert!(!notice.visible());
        }
        let dir = state.borrow().log.directory.clone().unwrap();
        std::thread::sleep(Duration::from_millis(3300));
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        let mut child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Threading.Thread]::Sleep(1200)",
            ])
            .creation_flags(0x08000000)
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        let until = Instant::now() + Duration::from_secs(5);
        let observed = || {
            state
                .borrow()
                .log
                .timeline
                .lock()
                .unwrap()
                .events
                .iter()
                .filter(|e| e.pid == pid)
                .map(|e| e.opened)
                .collect::<Vec<_>>()
        };
        while observed() != [false, true] && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(40));
        }
        send(key);
        assert!(matches!(state.borrow().log.status(), Status::Saving));
        assert!(state.borrow().log_notice.is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.borrow().log.stopping && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            unsafe {
                SendMessageW(hwnd, WM_TIMER, TIMER, 0);
            }
        }
        assert!(matches!(state.borrow().log.status(), Status::Off));
        {
            let app = state.borrow();
            let notice = app.log_notice.as_ref().unwrap();
            assert_eq!(notice.result, SAVED);
            assert!(!notice.visible());
        }
        assert!(state.borrow().log.error.is_none());
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        drop(guard);
        drop(state);
        let log = fs::read_to_string(dir.join("log.txt")).unwrap();
        let events = fs::read_to_string(dir.join("timeline.txt")).unwrap();
        let system = super::super::analyzer::verify_capture(&dir.join("log.txt"), pid);
        fs::remove_file(dir.join("log.txt")).unwrap();
        fs::remove_file(dir.join("timeline.txt")).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
        fs::remove_file(config().unwrap()).unwrap();
        let sweeps = log.matches("\tapps\t").count();
        let rows = log.matches(&format!("\tapp\t{pid}\t")).count();
        println!(
            "Hidden capture: {system} CPU samples, {sweeps} process snapshots, {rows} child records, {} bytes",
            log.len()
        );
        assert!(system >= 30 && sweeps >= 4 && rows > 0);
        assert_eq!(
            log.matches("# ambiente\tinício do log\tmonitoramento\t")
                .count(),
            1
        );
        assert_eq!(
            log.matches("# ambiente\tinício do log\tETW por aplicativo\t")
                .count(),
            1
        );
        if let Some(reason) = log
            .lines()
            .find(|s| s.contains("\ttop\tapps-disk\t\tsem permissão"))
        {
            eprintln!("ETW {reason}");
            assert!(reason.contains(" · ETW · ") && reason.contains(" · Win32 "));
            assert!(reason.contains(" · tentativa falhou"));
            assert!(log.contains(" · aguardando nova tentativa\tMiB/s"));
        }
        assert_eq!(events.matches(&format!("\tabriu\t{pid}\t")).count(), 1);
        assert_eq!(events.matches(&format!("\tfechou\t{pid}\t")).count(), 1);
        let child: Vec<_> = events
            .lines()
            .find(|s| s.contains(&format!("\tabriu\t{pid}\t")))
            .unwrap()
            .split('\t')
            .collect();
        assert_eq!(child.len(), 11);
        assert_eq!(child[5], std::process::id().to_string());
        assert!(child[6].starts_with("argos-"));
        assert!(child[7].ends_with('Z'));
        assert!(child[9].to_ascii_lowercase().ends_with("powershell.exe"));
        assert!(matches!(
            child[10],
            "?" | "-noprofile -noninteractive -command"
        ));
        assert!(!log.contains("Threading.Thread") && !events.contains("Threading.Thread"));
        assert!(log.contains("# ambiente\tCPU") && log.contains("# ranking\tCPU\t1"));
        if let Some(line) = log
            .lines()
            .find(|s| s.contains("\tdwm.exe\t") && s.contains("\tapp\t"))
        {
            let row: Vec<_> = line.split('\t').collect();
            println!("DWM VRAM: {} MiB, adapter split {}", row[8], row[11]);
        }
        assert!(log.ends_with("lotes perdidos: 0\n"));
        for key in [
            "apps-ram",
            "apps-cpu",
            "apps-gpu",
            "apps-vram",
            "apps-network",
            "apps-disk",
        ] {
            assert!(log.contains(key));
        }
    }
}
