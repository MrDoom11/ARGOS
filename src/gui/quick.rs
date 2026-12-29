//! Transient Win32 settings popup. All edits flow through the dashboard's undo history.
use super::activation::Track;
use super::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_CONTROL, VK_DOWN, VK_K, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_TAB, VK_UP,
};
mod draw;
mod model;
mod placement;
use placement::{Placement, position};
#[cfg(test)]
mod tests;
use model::{Action, BOTTOM, HEIGHT, Item, LEFT, Model, Page, RIGHT, Style};

pub(super) fn search_key(key: u16) -> bool {
    key == VK_K && unsafe { GetKeyState(i32::from(VK_CONTROL)) } < 0
}
fn px(value: i32, dpi: i32) -> i32 {
    (value * dpi + 48) / 96
}
struct Popup {
    layout: model::Layout,
    placement: Placement,
    theme: Theme,
    fonts: draw::Fonts,
    buffer: BackBuffer,
    dpi: i32,
    width: i32,
    scroll: i32,
    hover: Option<usize>,
    pressed: Option<usize>,
    pending: Option<Action>,
    closed: bool,
    paused: bool,
}
impl Popup {
    fn next_action(&mut self, page: Page, state: &RefCell<Window>) -> Option<Action> {
        self.pending.take().or_else(|| {
            // The owner's timer can start or finish a check while this popup is open.
            // Rebuild only on a transition, using the normal path that clears stale hit targets.
            let app = state.borrow();
            if self.layout.log_status != app.log.status()
                || page == Page::Logs
                    // Do not move events while the user is reading older entries
                    // or replace a pressed button before the mouse is released.
                    && self.scroll == 0 && self.pressed.is_none()
                    && self.layout.timeline_revision != app.log.timeline.lock().unwrap().revision
            {
                return Some(Action::None);
            }
            if !matches!(page, Page::Updates | Page::Settings | Page::Root) {
                return None;
            }
            let status = app.updater.status();
            let changed = self.layout.update_ready != matches!(status, Status::Ready(..))
                || page == Page::Updates
                    && self.layout.checking_updates != matches!(status, Status::Checking);
            changed.then_some(Action::None)
        })
    }

    fn hit(&self, point: POINT) -> Option<usize> {
        self.layout.items.iter().position(|it| {
            let r = it.bounds(self.scroll);
            it.enabled()
                && (!it.body || (self.layout.top..BOTTOM).contains(&point.y))
                && (r.left..r.right).contains(&point.x)
                && (r.top..r.bottom).contains(&point.y)
        })
    }
    fn mouse(&mut self, msg: u32, lp: LPARAM) -> bool {
        let mut pt = message_point(lp);
        pt.x = pt.x * 96 / self.dpi;
        pt.y = pt.y * 96 / self.dpi;
        let limit = self.layout.limit();
        let top = self.layout.top;
        if limit > 0
            && pt.x >= self.width - 13
            && pt.y >= top
            && (msg == WM_LBUTTONDOWN
                || msg == WM_MOUSEMOVE
                    && self.pressed.is_none()
                    && !unsafe { GetCapture() }.is_null())
        {
            let h = BOTTOM - top;
            let thumb = (h * h / (h + limit)).max(22);
            self.scroll = ((pt.y - top - thumb / 2) * limit / (h - thumb).max(1)).clamp(0, limit);
            self.hover = None;
            self.pressed = None;
            return true;
        }
        let hit = self.hit(pt);
        let mut dirty = self.hover != hit;
        self.hover = hit;
        if msg == WM_LBUTTONDOWN {
            self.pressed = hit;
        }
        if let Some(pos) = self.pressed {
            let item = &mut self.layout.items[pos];
            if let Action::Slide(track) = item.action {
                let v = track.value_at(item.rect, pt.x);
                if item.style != Style::Slider(v) {
                    item.style = Style::Slider(v);
                    if let Some(label) = self.layout.items[..pos].last_mut() {
                        label.hint = track.label(v);
                    }
                    dirty = true;
                }
                if msg == WM_LBUTTONUP {
                    self.pending = Some(Action::Commit(track, v));
                }
            } else if msg == WM_LBUTTONUP && hit == Some(pos) {
                self.pending = Some(item.action);
            }
        }
        if msg == WM_LBUTTONUP {
            self.pressed = None;
        }
        dirty
    }
    fn cycle(&mut self, backwards: bool) {
        let n = self.layout.items.len();
        let start = self.hover.unwrap_or(if backwards { 0 } else { n - 1 });
        for i in 1..=n {
            let j = if backwards {
                (start + n - i) % n
            } else {
                (start + i) % n
            };
            let item = &self.layout.items[j];
            if !item.enabled() {
                continue;
            }
            self.hover = Some(j);
            if item.body {
                self.scroll = self
                    .scroll
                    .clamp(item.rect.bottom - BOTTOM, item.rect.top - self.layout.top)
                    .clamp(0, self.layout.limit());
            }
            break;
        }
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The stack-owned RefCell outlives the owned HWND, including nested modal loops.
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let Some(cell) = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Popup>).as_ref()
        else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                if let Ok(mut p) = cell.try_borrow_mut() {
                    draw::paint(hwnd, &mut p);
                }
                return 0;
            }
            WM_CLOSE | WM_DESTROY => {
                cell.borrow_mut().closed = true;
                return 0;
            }
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
                let mut p = cell.borrow_mut();
                if !p.paused {
                    p.closed = true;
                }
            }
            WM_CTLCOLOREDIT => {
                let dc = wp as HDC;
                let theme = cell.borrow().theme;
                SetTextColor(dc, theme.menu_colors().text);
                SetBkColor(dc, skin::Colors::new(theme).field);
                SetDCBrushColor(dc, skin::Colors::new(theme).field);
                return GetStockObject(DC_BRUSH) as LRESULT;
            }
            WM_COMMAND
                if (wp >> 16) as u32 == EN_KILLFOCUS && GetWindowTextLengthW(lp as HWND) == 0 =>
            {
                ShowWindow(lp as HWND, SW_HIDE);
                invalidate(hwnd);
                return 0;
            }
            WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
                let mut p = cell.borrow_mut();
                if !p.paused {
                    p.pending = Some(Action::Go(Page::Search));
                }
                return 0;
            }
            WM_SETCURSOR if lp as u16 as u32 == HTCLIENT => {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt) != 0
                    && ScreenToClient(hwnd, &mut pt) != 0
                    && Placement::title(&cell.borrow(), pt)
                {
                    SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                    return 1;
                }
            }
            WM_RBUTTONUP if Placement::title(&cell.borrow(), message_point(lp)) => {
                cell.borrow_mut().placement.manual = None;
                position(hwnd, cell);
                let work = work_area(cell.borrow().placement.automatic);
                placement::rescale(hwnd, cell, work);
                return 0;
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                if msg == WM_LBUTTONDOWN {
                    SetFocus(hwnd);
                    SetCapture(hwnd);
                }
                if !placement::drag(hwnd, cell, msg, lp) && cell.borrow_mut().mouse(msg, lp) {
                    invalidate(hwnd);
                }
                if msg == WM_LBUTTONUP && GetCapture() == hwnd {
                    ReleaseCapture();
                }
                return 0;
            }
            WM_CAPTURECHANGED => {
                let mut p = cell.borrow_mut();
                if let Some(i) = p.pressed.take()
                    && matches!(p.layout.items[i].action, Action::Slide(_))
                {
                    // Rebuild from the saved value if capture was lost mid-drag.
                    p.pending = Some(Action::None);
                }
                p.placement.grab = None;
            }
            WM_MOUSEWHEEL => {
                let mut p = cell.borrow_mut();
                let dy = (wp >> 16) as i16 as i32;
                p.scroll = (p.scroll - dy * 85 / 120).clamp(0, p.layout.limit());
                p.hover = None;
                invalidate(hwnd);
                return 0;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
fn key(hwnd: HWND, edit: HWND, msg: &MSG, cell: &RefCell<Popup>) -> bool {
    let key = msg.wParam as u16;
    let editing = msg.hwnd == edit;
    if search_key(key) {
        unsafe {
            ShowWindow(edit, SW_SHOW);
            SetFocus(edit);
            SendMessageW(edit, windows_sys::Win32::UI::Controls::EM_SETSEL, 0, -1);
        }
        return true;
    }
    let shortcut =
        history::shortcut(key).filter(|_| !editing || unsafe { GetWindowTextLengthW(edit) } == 0);
    if !editing && matches!(key, VK_LEFT | VK_RIGHT | VK_HOME | VK_END) {
        let mut p = cell.borrow_mut();
        if let Some(pos) = p.hover
            && let Action::Slide(track) = p.layout.items[pos].action
            && let Style::Slider(value) = p.layout.items[pos].style
        {
            let (min, max) = track.limits();
            let next = match key {
                VK_LEFT => value.saturating_sub(1).max(min),
                VK_RIGHT => value.saturating_add(1).min(max),
                VK_HOME => min,
                _ => max,
            };
            p.pending = Some(Action::Commit(track, next));
            return true;
        }
    }
    let action = match key {
        VK_ESCAPE => Action::Back,
        VK_F2 => Action::Go(Page::Sensors),
        VK_F4 => Action::Go(Page::Grid),
        VK_F3 => Action::Go(Page::Root),
        VK_DOWN | VK_UP | VK_TAB | VK_LEFT | VK_RIGHT
            if !editing || matches!(key, VK_DOWN | VK_UP | VK_TAB) =>
        {
            if editing {
                unsafe {
                    SetFocus(hwnd);
                }
            }
            let back = matches!(key, VK_UP | VK_LEFT)
                || key == VK_TAB && unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
            let mut p = cell.borrow_mut();
            if editing && !back {
                p.hover = p.layout.items.iter().position(|it| it.body && it.enabled());
            } else {
                p.cycle(back);
            }
            invalidate(hwnd);
            return true;
        }
        VK_RETURN => {
            let p = cell.borrow();
            let item = if editing {
                p.layout.items.iter().find(|it| it.body && it.enabled())
            } else {
                p.hover.map(|i| &p.layout.items[i])
            };
            item.map_or(Action::None, |it| it.action)
        }
        _ => {
            if let Some(id) = shortcut {
                Action::Cmd(id)
            } else {
                return false;
            }
        }
    };
    if msg.lParam & (1 << 30) == 0 {
        cell.borrow_mut().pending = Some(action);
    }
    true
}
impl Model {
    fn navigate(&mut self, page: Page) {
        if self.page == Page::Logs && page == self.page {
            return;
        }
        if page == Page::Presets {
            self.parent = Page::Grid;
        } else if matches!(page, Page::Confirm(id) if Preset::from_command(id).is_some()) {
            self.parent = Page::Presets;
        } else if page.is_detail() {
            self.parent = self.page;
        } else {
            self.parent = Page::Root;
        }
        if page != Page::Search {
            self.filter.clear();
        }
        if page != Page::Sensors && page != Page::Search {
            self.target = None;
        }
        self.page = page;
        self.move_page = 0;
        if matches!(page, Page::Colors | Page::Cell) {
            self.picked = 0;
        }
        if page == Page::Process
            || (page == Page::Sensors && self.category == 4 && self.processes.is_empty())
        {
            self.processes = visible_processes();
        }
        if page == Page::Window {
            self.displays = dropdown::displays();
        }
    }
    fn back(&mut self) {
        let page = if self.page.is_detail() {
            self.parent
        } else {
            Page::Root
        };
        self.navigate(page);
    }
    // Undo/redo may fill an empty cell while its picker is open. Never
    // reinterpret a move as a request to toggle a sensor off.
    fn cancel_filled_target(&mut self, app: &Window) -> bool {
        if self
            .target
            .is_some_and(|t| t >= MAX_SLOTS || app.panel_is_occupied(t))
        {
            self.navigate(Page::Root);
            return true;
        }
        false
    }
    fn command(&mut self, owner: HWND, state: &RefCell<Window>, cmd: usize) {
        let panel = self.panel(&state.borrow());
        apply_option(owner, state, cmd, panel, &self.processes, &self.displays);
        if self.cancel_filled_target(&state.borrow()) {
            return;
        }
        if matches!(self.page, Page::Confirm(_))
            || matches!(
                self.page,
                Page::Move | Page::Merge | Page::Group | Page::Process | Page::Adapter
            ) && !matches!(cmd, UNDO | REDO)
        {
            self.back();
        }
        if matches!(
            self.page,
            Page::Cell | Page::Group | Page::Move | Page::Merge
        ) && self.panel(&state.borrow()).is_none()
        {
            self.navigate(Page::Root);
        }
    }
    fn execute(&mut self, owner: HWND, state: &RefCell<Window>, action: Action) {
        let panel = self.panel(&state.borrow());
        match action {
            Action::None | Action::Slide(_) | Action::Close | Action::FocusSearch => {}
            Action::Commit(track, v) => track.commit(owner, state, v, &self.displays),
            Action::Edit(id) => {
                self.sensor = Some(id);
                self.navigate(Page::Cell);
                let app = state.borrow();
                if let Some(i) = self.panel(&app) {
                    self.picked = app.board.panels[i]
                        .iter()
                        .position(|&s| s == id)
                        .unwrap_or_default();
                }
            }
            Action::Go(page) => self.navigate(page),
            Action::Back => self.back(),
            Action::Filter(category) => {
                self.category = category;
                self.navigate(Page::Sensors);
            }
            Action::Cmd(cmd) => self.command(owner, state, cmd),
            Action::Rename(id) => rename::choose(owner, state, id),
            Action::Select(pos) => self.picked = pos,
            Action::MovePage(page) => self.move_page = page,
            Action::Color(id) => choose_series_color(owner, state, id),
            Action::Fold(first) => {
                if !self.folded.remove(&first) {
                    self.folded.insert(first);
                }
            }
            Action::FoldAll(fold) => {
                self.folded.clear();
                if fold {
                    self.folded.extend(
                        state
                            .borrow()
                            .board
                            .panels
                            .iter()
                            .filter(|s| s.len() > 1)
                            .map(|s| s[0]),
                    );
                }
            }
            Action::ResetInk(id) => edit_board(owner, state, |app| app.board.set_color(id, None)),
            Action::Confirm(id) => self.navigate(Page::Confirm(id)),
            Action::ClearColors => {
                edit_board(owner, state, |app| app.board.clear_colors());
                self.back();
            }
            Action::Grid(cols, rows) => edit_board(owner, state, |app| {
                if (app.board.columns, app.board.rows) == (cols, rows) {
                    return false;
                }
                let first = app.first_slot();
                app.board.columns = cols;
                app.board.rows = rows;
                app.scroll_row = first / cols;
                true
            }),
            Action::Remove => {
                if let Some(i) = panel {
                    edit_board(owner, state, |app| {
                        for id in app.board.panels[i].clone() {
                            app.board.toggle(id, i);
                        }
                        true
                    });
                }
                self.navigate(Page::Root);
            }
            Action::Add(id) => {
                if self.cancel_filled_target(&state.borrow()) {
                    return;
                }
                if let Some(t) = self.target {
                    edit_board(owner, state, |app| {
                        if !app.board.contains(id) {
                            app.board.toggle(id, t);
                        }
                        let Some(pos) = app.board.panels.iter().position(|s| s.contains(&id))
                        else {
                            return false;
                        };
                        if pos != t {
                            app.place_panel(pos, t);
                        }
                        true
                    });
                    self.sensor = Some(id);
                    self.navigate(Page::Cell);
                } else {
                    self.command(owner, state, SENSOR_FIRST + id);
                }
            }
        }
    }
}
fn work_area(point: POINT) -> RECT {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info);
    }
    info.rcWork
}

fn modal(action: Action) -> bool {
    matches!(
        action,
        Action::Rename(_)
            | Action::Color(_)
            | Action::Cmd(
                DROPDOWN_HOTKEY
                    | LOG_SETTINGS
                    | LOG_HOTKEY
                    | LOG_ERROR
                    | EDIT_PING_TARGETS
                    | FPS_CEILING_EDIT
                    | RECOVER_LAYOUT
                    | RUN_AS_ADMIN
                    | START_WITH_WINDOWS
                    | UPDATE_ERROR
                    | UPDATE_CHECK_DETAILS
            )
    )
}
fn finish(action: Action) -> bool {
    matches!(
        action,
        Action::Cmd(
            MOVE_WINDOW
                | CLOSE_WINDOW
                | MINIMIZE_WINDOW
                | MAXIMIZE_WINDOW
                | ABOUT_GUIDE
                | ABOUT_TWITCH
                | ABOUT_RELEASES
                | LOG_FOLDER
                | LOG_ANALYZE
                | UPDATE_RESTART
                | EDIT_GRID
                | DROPDOWN_TOGGLE
                | DROPDOWN_PREVIEW
        )
    )
}
fn popup(owner: HWND, cell: &RefCell<Popup>) -> Option<(OwnedWindow, HWND)> {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = w!("ArgosQuickMenu");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Menu rápido do ARGOS"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            1,
            1,
            owner,
            null_mut(),
            instance,
            (cell as *const RefCell<Popup>).cast(),
        );
        if hwnd.is_null() {
            return None;
        }
        let guard = OwnedWindow(hwnd);
        let dpi = cell.borrow().dpi;
        let edit = CreateWindowExW(
            0,
            w!("EDIT"),
            null(),
            WS_CHILD | ES_AUTOHSCROLL as u32,
            px(47, dpi),
            px(62, dpi),
            px(139, dpi),
            px(21, dpi),
            hwnd,
            null_mut(),
            instance,
            null(),
        );
        if edit.is_null() {
            return None;
        }
        let font = cell.borrow().fonts.normal;
        SendMessageW(edit, WM_SETFONT, font as usize, 0);
        SendMessageW(
            edit,
            windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
            90,
            0,
        );

        Some((guard, edit))
    }
}
pub(super) fn show(
    owner: HWND,
    state: &RefCell<Window>,
    screen: POINT,
    section: MenuSection,
    search: bool,
) -> bool {
    let work = work_area(screen);
    let dpi = placement::fitted_dpi(work, unsafe { GetDpiForWindow(owner) } as i32);
    if dpi < 60 {
        return false;
    }
    let mut model = Model::new(Page::Root, state.borrow().quick_category);
    match section {
        MenuSection::Cell => {
            let mut pt = screen;
            if unsafe { ScreenToClient(owner, &mut pt) } == 0 {
                return false;
            }
            let app = state.borrow();
            let Some(i) = app.panel_at(client(owner), pt).filter(|&i| i < MAX_SLOTS) else {
                return false;
            };
            model.sensor = app.board.panels.get(i).and_then(|s| s.first()).copied();
            if model.sensor.is_some() {
                model.navigate(Page::Cell);
            } else {
                model.target = Some(i);
                model.category = 1;
                model.navigate(Page::Sensors);
            }
        }
        MenuSection::Grid => model.navigate(Page::Grid),
        MenuSection::Sensors => model.navigate(Page::Sensors),
        _ => {}
    }
    let layout = model.build(&state.borrow(), owner);
    let hover = if matches!(section, MenuSection::Period) {
        layout
            .items
            .iter()
            .position(|it| it.action == Action::Cmd(PERIOD_FIRST + state.borrow().board.period))
    } else {
        None
    };
    let cell = RefCell::new(Popup {
        placement: Placement::new(owner, work, screen, dpi, state.borrow().quick_position),
        layout,
        theme: state.borrow().board.appearance.theme,
        fonts: draw::Fonts::new(dpi),
        buffer: BackBuffer::default(),
        dpi,
        width: if model.page == Page::Root {
            LEFT
        } else {
            LEFT + RIGHT
        },
        scroll: 0,
        hover,
        pressed: None,
        pending: None,
        closed: false,
        paused: false,
    });
    let Some((guard, edit)) = popup(owner, &cell) else {
        return false;
    };
    let hwnd = guard.0;
    {
        let mut app = state.borrow_mut();
        app.network_menu_interfaces = app
            .snapshot
            .as_ref()
            .map(|s| Arc::clone(&s.network_interfaces));
        app.open_menu = Some(Rc::new(OpenMenu {
            root: null_mut(),
            section,
            processes: Vec::new(),
            displays: Vec::new(),
            panel_sensors: Vec::new(),
        }));
    }
    position(hwnd, &cell);
    if let Some(pt) = state.borrow().quick_position {
        placement::rescale(hwnd, &cell, work_area(pt));
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        if search {
            ShowWindow(edit, SW_SHOW);
        }
        SetFocus(if search { edit } else { hwnd });
    }
    let mut msg = MSG::default();
    let mut last_cmd = None;
    while !cell.borrow().closed {
        let got = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if got <= 0 {
            if got == 0 {
                unsafe {
                    PostQuitMessage(msg.wParam as i32);
                }
            }
            break;
        }
        if msg.hwnd == owner
            && matches!(
                msg.message,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCLBUTTONDOWN | WM_CLOSE | WM_HOTKEY
            )
        {
            unsafe {
                PostMessageW(owner, msg.message, msg.wParam, msg.lParam);
            }
            break;
        }
        if !(msg.message == WM_KEYDOWN
            && (msg.hwnd == hwnd || msg.hwnd == edit)
            && key(hwnd, edit, &msg, &cell))
        {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let pending = cell.borrow_mut().next_action(model.page, state);
        let Some(action) = pending else { continue };
        if cell.borrow().closed
            || action == Action::Close
            || action == Action::Back && model.page == Page::Root
        {
            break;
        }
        if action == Action::FocusSearch {
            unsafe {
                ShowWindow(edit, SW_SHOW);
                SetFocus(edit);
            }
            continue;
        }
        if finish(action) {
            last_cmd = Some(action);
            break;
        }
        let before = model.page;
        cell.borrow_mut().paused = true;
        if modal(action) {
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        if action == Action::Go(Page::Search) {
            let mut buf = [0u16; 96];
            let n = unsafe { GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32) };
            model.filter = String::from_utf16_lossy(&buf[..n as usize]);
            model.navigate(if model.filter.trim().is_empty() {
                Page::Root
            } else {
                Page::Search
            });
        } else {
            model.execute(owner, state, action);
            if model.page != Page::Search && before == Page::Search {
                unsafe {
                    SetWindowTextW(edit, w!(""));
                    ShowWindow(edit, SW_HIDE);
                    SetFocus(hwnd);
                }
            }
        }
        if unsafe { IsWindow(hwnd) } == 0 {
            break;
        }
        let resize = (before == Page::Root) != (model.page == Page::Root);
        {
            let app = state.borrow();
            let mut p = cell.borrow_mut();
            p.layout = model.build(&app, owner);
            p.theme = app.board.appearance.theme;
            p.width = if model.page == Page::Root {
                LEFT
            } else {
                LEFT + RIGHT
            };
            p.scroll = if before != model.page
                || matches!(
                    action,
                    Action::Filter(_) | Action::Go(_) | Action::MovePage(_)
                )
                || model.page == Page::Colors && matches!(action, Action::Select(_))
            {
                0
            } else {
                p.scroll.min(p.layout.limit())
            };
            p.pressed = None;
            p.hover = None;
            if let Action::Commit(track, _) = action {
                p.hover = p
                    .layout
                    .items
                    .iter()
                    .position(|it| it.action == Action::Slide(track));
            } else if matches!(action, Action::Go(Page::Root)) {
                p.hover = p
                    .layout
                    .items
                    .iter()
                    .position(|it| it.action == Action::Cmd(PERIOD_FIRST + app.board.period));
            }
        }
        if resize {
            position(hwnd, &cell);
        }
        if modal(action) {
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                SetFocus(hwnd);
            }
        }
        cell.borrow_mut().paused = false;
        invalidate(hwnd);
        invalidate(edit);
    }
    drop(guard);
    {
        let mut app = state.borrow_mut();
        app.quick_category = model.category;
        app.quick_position = cell.borrow().placement.manual;
        app.open_menu = None;
        app.network_menu_interfaces = None;
    }
    if let Some(action) = last_cmd {
        model.execute(owner, state, action);
    }
    true
}
