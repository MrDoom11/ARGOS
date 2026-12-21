use super::*;
use std::collections::VecDeque;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_Y, VK_Z,
};

const LIMIT: usize = 32;

struct Checkpoint {
    board: Board,
    gpus: Vec<Selection>,
    frame_target: FrameTarget,
    scroll_row: usize,
    custom_colors: [COLORREF; 16],
}

impl Checkpoint {
    fn capture(app: &Window) -> Self {
        Self {
            board: app.board.clone(),
            gpus: app.monitor.gpu_selections(),
            frame_target: app.monitor.frame_target(),
            scroll_row: app.scroll_row,
            custom_colors: app.custom_colors,
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    undo: VecDeque<Checkpoint>,
    redo: Vec<Checkpoint>,
}

impl History {
    pub(super) fn available(&self, choice: usize) -> bool {
        match choice {
            UNDO => !self.undo.is_empty(),
            REDO => !self.redo.is_empty(),
            _ => false,
        }
    }

    pub(super) fn items(&self, menu: &Menu) {
        menu.command(
            UNDO,
            "Desfazer    Ctrl+Z",
            Icon::Undo,
            !self.undo.is_empty(),
        );
        menu.command(REDO, "Refazer    Ctrl+Y", Icon::Redo, !self.redo.is_empty());
    }
}

impl Window {
    pub(super) fn record_edit(&mut self, edit: impl FnOnce(&mut Self) -> bool) -> bool {
        let before = Checkpoint::capture(self);
        if !edit(self)
            || (before.board == self.board
                && before.gpus == self.monitor.gpu_selections()
                && before.frame_target == self.monitor.frame_target())
        {
            return false;
        }
        self.history.redo.clear();
        if self.history.undo.len() == LIMIT {
            self.history.undo.pop_front();
        }
        self.history.undo.push_back(before);
        true
    }

    fn step_history(&mut self, choice: usize) -> bool {
        let saved = match choice {
            UNDO => self.history.undo.pop_back(),
            REDO => self.history.redo.pop(),
            _ => None,
        };
        let Some(saved) = saved else {
            return false;
        };
        let now = Checkpoint::capture(self);
        if choice == UNDO {
            self.history.redo.push(now);
        } else {
            self.history.undo.push_back(now);
        }
        self.board.restore_edit(saved.board);
        self.monitor.set_gpu_selections(saved.gpus);
        self.monitor.set_frame_target(saved.frame_target);
        self.custom_colors = saved.custom_colors;
        self.scroll_row = saved.scroll_row.min(self.scroll_limit());
        true
    }
}

pub(super) fn step(hwnd: HWND, state: &RefCell<Window>, choice: usize) {
    cancel_window_move(state);
    cancel_drag(hwnd, state);
    apply_board_change(hwnd, state, |app| app.step_history(choice));
}

pub(super) fn recover_layout(hwnd: HWND, state: &RefCell<Window>) {
    let Some(stable) = Board::stable_layout() else {
        show_notice(
            hwnd,
            state,
            "Recuperar grade",
            "Não foi possível ler uma grade salva da versão estável. A grade atual foi mantida.",
        );
        return;
    };
    let recovered = state.borrow().board.recovered_layout(&stable);
    let Some(board) = recovered else {
        show_notice(
            hwnd,
            state,
            "Recuperar grade",
            "As duas grades juntas ultrapassam o limite de células. A grade atual foi mantida.",
        );
        return;
    };
    edit_board(hwnd, state, |app| {
        if app.board == board {
            return false;
        }
        app.board = board;
        app.scroll_row = 0;
        true
    });
}

pub(super) fn shortcut(key: u16) -> Option<usize> {
    shortcut_for(key, |key| unsafe { GetKeyState(i32::from(key)) < 0 })
}

fn shortcut_for(key: u16, down: impl Fn(u16) -> bool) -> Option<usize> {
    if !matches!(key, VK_Z | VK_Y)
        || !down(VK_CONTROL)
        || down(VK_MENU)
        || down(VK_LWIN)
        || down(VK_RWIN)
    {
        return None;
    }
    match (key, down(VK_SHIFT)) {
        (VK_Z, false) => Some(UNDO),
        (VK_Y, false) | (VK_Z, true) => Some(REDO),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel() -> Window {
        let board = Board::new([CPU_USAGE_INDEX, RAM_USED_INDEX, FRAME_SENSOR_START]);
        let monitor = Monitor::idle(Vec::new(), 1000, board.cpu_metrics());
        Window::new(monitor, board, 96, Source::PortableExact)
    }

    #[test]
    fn shortcuts_reject_plain_keys_altgr_and_windows_combinations() {
        let keys = |key, modifiers: &[u16]| shortcut_for(key, |k| modifiers.contains(&k));
        assert_eq!(keys(VK_Z, &[VK_CONTROL]), Some(UNDO));
        assert_eq!(keys(VK_Y, &[VK_CONTROL]), Some(REDO));
        assert_eq!(keys(VK_Z, &[VK_CONTROL, VK_SHIFT]), Some(REDO));
        assert_eq!(keys(VK_Z, &[]), None);
        for key in [VK_LWIN, VK_RWIN, VK_MENU] {
            assert_eq!(keys(VK_Z, &[VK_CONTROL, key]), None);
        }
    }

    #[test]
    fn reset_drag_grouping_and_format_restore_one_edit_at_a_time() {
        let mut app = panel();
        let original = app.board.clone();
        assert!(app.record_edit(|app| app.board.set_display(0, Display::Bar)));
        let formatted = app.board.clone();
        assert!(app.record_edit(|app| app.place_panel(0, 2)));
        let moved = app.board.clone();
        assert!(app.record_edit(|app| app.board.group(1, 0)));
        let grouped = app.board.clone();
        assert!(app.record_edit(|app| app.apply_selection(RESET_SENSORS, None)));
        let reset = app.board.clone();
        for board in [&grouped, &moved, &formatted, &original] {
            assert!(app.step_history(UNDO));
            assert_eq!(&app.board, board);
        }
        assert!(!app.step_history(UNDO));
        for board in [&formatted, &moved, &grouped, &reset] {
            assert!(app.step_history(REDO));
            assert_eq!(&app.board, board);
        }
        assert!(!app.step_history(REDO));
    }

    #[test]
    fn sensor_name_and_grid_changes_are_independent_undo_steps() {
        let mut app = panel();
        let initial = (app.board.columns, app.board.rows);
        assert!(app.record_edit(|app| app.board.set_alias(CPU_USAGE_INDEX, "CPU do jogo")));
        assert!(app.record_edit(|app| {
            app.board.columns = 10;
            app.board.rows = 10;
            app.board.move_panel(0, 99)
        }));
        assert!(app.step_history(UNDO));
        assert_eq!((app.board.columns, app.board.rows), initial);
        assert_eq!(app.board.alias(CPU_USAGE_INDEX), Some("CPU do jogo"));
        assert!(app.step_history(UNDO));
        assert_eq!(app.board.alias(CPU_USAGE_INDEX), None);
        assert!(app.step_history(REDO));
        assert!(app.step_history(REDO));
        assert_eq!(app.board.panels[99], [CPU_USAGE_INDEX]);
        assert_eq!(app.board.alias(CPU_USAGE_INDEX), Some("CPU do jogo"));
    }

    #[test]
    fn menu_state_tracks_real_edits_and_new_branches() {
        let mut app = panel();
        let check = |app: &Window, undo, redo| {
            let menu = options_menu(null_mut(), app, MenuSection::All, &[], &[], None).unwrap();
            for (id, enabled) in [(UNDO, undo), (REDO, redo)] {
                let flags = unsafe { GetMenuState(menu.0, id as u32, MF_BYCOMMAND) };
                assert_ne!(flags, u32::MAX);
                assert_eq!(flags & (MF_DISABLED | MF_GRAYED) == 0, enabled);
            }
        };
        check(&app, false, false);
        assert!(app.record_edit(|app| app.apply_selection(RESET_SENSORS, None)));
        check(&app, true, false);
        assert!(app.step_history(UNDO));
        assert!(!app.record_edit(|_| true));
        assert!(!app.record_edit(|_| false));
        check(&app, false, true);
        assert!(app.record_edit(|app| app.apply_selection(ROWS_FIRST + 1, None)));
        check(&app, true, false);
        assert!(!app.step_history(REDO));
    }

    #[test]
    fn history_is_bounded_and_preserves_later_device_discovery() {
        let mut app = panel();
        for i in 0..LIMIT + 4 {
            assert!(app.record_edit(|app| app.board.set_color(CPU_USAGE_INDEX, Some(i as u32))));
        }
        let gpu = app.board.register_gpu_sensor("nvidia:test", true, 0);
        app.board.window_bounds = Some([50, 60, 500, 600]);
        app.board.run_as_admin = true;
        for _ in 0..LIMIT {
            assert!(app.step_history(UNDO));
        }
        assert!(!app.step_history(UNDO));
        assert_eq!(app.board.color(CPU_USAGE_INDEX), Some(3));
        assert_eq!(app.board.gpu_sensor(gpu), Some(("nvidia:test", 0)));
        assert!(app.board.run_as_admin);
        assert_eq!(app.board.window_bounds, Some([50, 60, 500, 600]));
        for _ in 0..LIMIT {
            assert!(app.step_history(REDO));
        }
        assert!(app.board.set_color(gpu, Some(0x445566)));
    }

    #[test]
    fn presets_replace_all_pages_as_one_edit_and_keep_preferences() {
        let mut app = panel();
        app.board.columns = 3;
        app.board.rows = 2;
        app.board.refresh_ms = 200;
        app.board.period = 3;
        app.board.always_on_top = true;
        app.board.appearance.opacity = 45;
        app.board.network_interface = Some(5);
        app.board.set_alias(CPU_USAGE_INDEX, "Carga");
        app.board.set_color(CPU_USAGE_INDEX, Some(0x123456));
        app.monitor.set_frame_target(FrameTarget::Process(123));
        assert!(app.board.group(1, 0));
        assert!(app.place_panel(1, 99));
        let original = app.board.clone();
        let scroll = app.scroll_row;
        assert_ne!(scroll, 0);
        for (i, preset) in PRESETS.iter().enumerate() {
            let cmd = PRESET_FIRST + i;
            assert!(app.record_edit(|app| app.apply_selection(cmd, None)));
            let applied = app.board.clone();
            assert_eq!(app.scroll_row, 0);
            assert_eq!(app.page_count(), 1);
            assert_eq!(applied.panels.len(), app.slots());
            assert_eq!(applied.refresh_ms, 200);
            assert_eq!(applied.period, 3);
            assert!(applied.always_on_top);
            assert_eq!(applied.appearance.opacity, 45);
            assert_eq!(applied.network_interface, Some(5));
            assert_eq!(applied.alias(CPU_USAGE_INDEX), Some("Carga"));
            assert_eq!(applied.color(CPU_USAGE_INDEX), Some(0x123456));
            assert_eq!(app.monitor.frame_target(), FrameTarget::Process(123));
            assert_eq!(applied.panels, preset.layout(&app).panels);
            for (index, cell) in applied.panels.iter().enumerate() {
                if !cell.is_empty() {
                    assert!(applied.supports(index, applied.display(index)));
                    assert!(
                        cell.iter().all(|&id| id >= CPU_USAGE_INDEX),
                        "no GPU in this fixture"
                    );
                }
            }
            assert!(!app.record_edit(|app| app.apply_selection(cmd, None)));
            assert!(app.step_history(UNDO));
            assert_eq!(app.board, original);
            assert_eq!(app.scroll_row, scroll);
            assert!(!app.history.available(UNDO));
            assert!(app.step_history(REDO));
            assert_eq!(app.board, applied);
            assert!(app.step_history(UNDO));
        }
    }

    #[test]
    fn normal_window_pinning_is_independent_of_dropdown_history() {
        let mut app = panel();
        assert!(app.record_edit(|app| app.apply_selection(ALWAYS_ON_TOP, None)));
        assert!(app.board.always_on_top);
        assert!(!app.board.dropdown.enabled);
        assert!(app.step_history(UNDO));
        assert!(!app.board.always_on_top);
        assert!(app.step_history(REDO));
        assert!(app.board.always_on_top);
    }

    #[test]
    fn undo_reapplies_monitor_and_dropdown_choices() {
        let mut app = panel();
        let original = app.board.clone();
        let original_target = app.monitor.frame_target();
        assert!(app.record_edit(|app| {
            app.board.refresh_ms = 200;
            app.board.appearance.opacity = 35;
            app.board.dropdown.enabled = !app.board.dropdown.enabled;
            app.board.gpu_ids = vec!["nvidia:test".to_owned()];
            app.monitor
                .set_gpu_selections(vec![Selection::Device("nvidia:test".to_owned())]);
            app.select_frame_target(FrameTarget::Process(1234));
            true
        }));
        let changed = app.board.clone();
        assert!(app.step_history(UNDO));
        assert_eq!(app.board, original);
        assert!(app.monitor.gpu_selections().is_empty());
        assert_eq!(app.monitor.frame_target(), original_target);
        assert!(app.step_history(REDO));
        assert_eq!(app.board, changed);
        assert_eq!(
            app.monitor.gpu_selections(),
            [Selection::Device("nvidia:test".to_owned())]
        );
        assert_eq!(app.monitor.frame_target(), FrameTarget::Process(1234));
    }
}
