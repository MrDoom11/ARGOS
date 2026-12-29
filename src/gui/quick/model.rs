//! Logical coordinates and commands for the transient, two-column settings menu.
use super::*;

pub(super) const LEFT: i32 = 266;
pub(super) const RIGHT: i32 = 350;
pub(super) const HEIGHT: i32 = 548;
pub(super) const TOP: i32 = 53;
pub(super) const BOTTOM: i32 = HEIGHT - 9;
const X: i32 = LEFT + 15;
const R: i32 = LEFT + RIGHT - 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Root,
    Sensors,
    Grid,
    Presets,
    Look,
    Window,
    Settings,
    Search,
    Cell,
    Move,
    Group,
    Merge,
    Process,
    Adapter,
    Colors,
    About,
    Updates,
    Logs,
    Confirm(usize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    None,
    Back,
    Close,
    Go(Page),
    Filter(usize),
    Cmd(usize),
    Grid(usize, usize),
    Rename(usize),
    Color(usize),
    Fold(usize),
    FoldAll(bool),
    Remove,
    ResetInk(usize),
    Select(usize),
    MovePage(usize),
    ClearColors,
    Slide(Track),
    Commit(Track, u8),
    Confirm(usize),
    Add(usize),
    FocusSearch,
    Edit(usize),
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Text,
    Header,
    Caption,
    Divider,
    Button,
    Row,
    Check,
    Filled,
    GroupHeader,
    Spine,
    Slider(u8),
    Icon,
    Matrix,
}
pub(super) struct Item {
    pub rect: RECT,
    pub text: String,
    pub hint: String,
    pub style: Style,
    pub action: Action,
    pub selected: bool,
    pub icon: Option<Icon>,
    pub danger: bool,
    pub body: bool,
}
impl Item {
    fn checked(&mut self, value: bool) -> &mut Self {
        self.selected = value;
        self
    }
    fn hint(&mut self, value: impl Into<String>) -> &mut Self {
        self.hint = value.into();
        self
    }
    fn icon(&mut self, icon: Icon) -> &mut Self {
        self.icon = Some(icon);
        self
    }
    fn danger(&mut self) -> &mut Self {
        self.danger = true;
        self
    }
    pub fn enabled(&self) -> bool {
        self.action != Action::None
    }
    pub fn bounds(&self, scroll: i32) -> RECT {
        let mut rect = self.rect;
        if self.body {
            rect.top -= scroll;
            rect.bottom -= scroll;
        }
        rect
    }
}
pub(super) struct Layout {
    pub items: Vec<Item>,
    pub y: i32,
    pub top: i32,
    pub checking_updates: bool,
    pub update_ready: bool,
    pub log_status: record::Status,
    pub timeline_revision: u64,
    body: bool,
}
impl Layout {
    fn new(app: &Window) -> Self {
        Self {
            items: Vec::with_capacity(52),
            y: TOP,
            top: TOP,
            checking_updates: matches!(app.updater.status(), Status::Checking),
            update_ready: matches!(app.updater.status(), Status::Ready(..)),
            log_status: app.log.status(),
            timeline_revision: 0,
            body: false,
        }
    }
    pub fn limit(&self) -> i32 {
        (self.y - BOTTOM).max(0)
    }
    fn add(
        &mut self,
        rect: RECT,
        text: impl Into<String>,
        style: Style,
        action: Action,
    ) -> &mut Item {
        self.items.push(Item {
            rect,
            text: text.into(),
            style,
            action,
            icon: None,
            hint: String::new(),
            selected: false,
            danger: false,
            body: self.body,
        });
        self.items.last_mut().unwrap()
    }
    fn row(&mut self, text: impl Into<String>, action: Action) -> &mut Item {
        let y = self.y;
        self.y += 35;
        self.add(area(X, y, R, y + 34), text, Style::Row, action)
            .icon(row_icon(action))
    }
    fn label(&mut self, text: impl Into<String>) -> &mut Item {
        let y = self.y;
        self.y += 27;
        self.add(
            area(X + 3, y, R - 2, y + 27),
            text,
            Style::Caption,
            Action::None,
        )
    }
    fn rule(&mut self) {
        let y = self.y + 7;
        self.y += 15;
        self.add(area(X, y, R, y + 1), "", Style::Divider, Action::None);
    }
    fn segments(&mut self, items: &[(String, Action, bool)]) {
        let y = self.y;
        self.y += 39;
        for (i, (label, action, checked)) in items.iter().enumerate() {
            self.add(
                segment(X, R, y, 34, i, items.len()),
                label,
                Style::Button,
                *action,
            )
            .checked(*checked);
        }
    }
    fn nav(&mut self, text: &str, icon: Icon, page: Page) {
        self.row(text, Action::Go(page)).icon(icon).hint("›");
    }
    fn sensor(&mut self, app: &Window, id: usize, base: &str) {
        let y = self.y;
        self.y += 34;
        let active = app.board.contains(id);
        let name = app.board.alias(id).unwrap_or(base);
        self.add(
            area(X, y, R - 33, y + 33),
            name,
            Style::Check,
            Action::Add(id),
        )
        .checked(active)
        .icon(sensor_icon(app, id));
        self.add(
            area(R - 32, y, R, y + 33),
            "",
            Style::Icon,
            Action::Rename(id),
        )
        .icon(Icon::Rename);
    }
    fn slider(&mut self, app: &Window, track: Track) {
        let value = track.current(app);
        self.label(track.title())
            .icon(track.icon())
            .hint(track.label(value));
        let y = self.y;
        self.y += 34;
        self.add(
            area(X, y, R, y + 31),
            "",
            Style::Slider(value),
            Action::Slide(track),
        );
    }
    fn palette(&mut self, app: &Window, id: usize) {
        let current = app.board.color(id);
        self.row("Escolher cor…", Action::Color(id))
            .icon(Icon::Color);
        if current.is_some() {
            self.row("Usar cor padrão", Action::ResetInk(id))
                .icon(Icon::Undo);
        }
    }
    fn left(&mut self, app: &Window, model: &Model, owner: HWND) {
        use Action::*;
        self.add(area(12, 7, 151, 48), "Menu rápido", Style::Header, None)
            .icon(Icon::Move);
        for (i, (icon, id)) in [(Icon::Undo, UNDO), (Icon::Redo, REDO), (Icon::Close, 0)]
            .into_iter()
            .enumerate()
        {
            let x = 151 + i as i32 * 34;
            let cmd = if id == 0 {
                Close
            } else if app.history.available(id) {
                Cmd(id)
            } else {
                None
            };
            self.add(area(x, 11, x + 32, 43), "", Style::Icon, cmd)
                .icon(icon);
        }
        self.add(
            area(13, 52, LEFT - 13, 90),
            "Buscar no menu",
            Style::Filled,
            FocusSearch,
        )
        .icon(Icon::Find)
        .hint("Ctrl+K");
        for (i, (label, icon, page, key)) in [
            ("Sensores", Icon::Sensors, Page::Sensors, "F2"),
            (
                "Logs",
                Icon::History,
                Page::Logs,
                match self.log_status {
                    record::Status::Recording => "Log ativo",
                    record::Status::Saving => "Finalizando…",
                    record::Status::Failed => "Erro no log",
                    record::Status::Off => "",
                },
            ),
            ("Grade", Icon::Grid, Page::Grid, "F4"),
            ("Aparência", Icon::Appearance, Page::Look, ""),
            ("Janela", Icon::Monitor, Page::Window, ""),
            (
                "Preferências",
                Icon::Settings,
                Page::Settings,
                if self.update_ready {
                    "Nova versão"
                } else {
                    ""
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 93 + 31 * i as i32;
            self.add(area(12, y, LEFT - 12, y + 30), label, Style::Row, Go(page))
                .icon(icon)
                .checked(
                    model.page == page
                        || model.parent == page && model.page.is_detail()
                        || page == Page::Grid && model.parent == Page::Presets,
                )
                .hint(format!("{key}   ›"));
        }
        self.add(
            area(12, 278, LEFT - 12, 311),
            app.edit_grid_label(),
            Style::Row,
            Cmd(EDIT_GRID),
        )
        .icon(if app.editing_grid {
            Icon::Check
        } else {
            Icon::Move
        })
        .checked(app.editing_grid);
        self.add(area(15, 315, LEFT - 15, 316), "", Style::Divider, None);

        self.add(area(12, 318, LEFT - 12, 346), "Coleta", Style::Text, None)
            .icon(Icon::Sampling)
            .hint(format!("{} Hz", 1000 / app.board.refresh_ms));
        for (idx, &ms) in GUI_INTERVALS_MS.iter().enumerate() {
            let text = if ms == 1000 {
                "1 s".into()
            } else {
                format!("{ms} ms")
            };
            self.add(
                segment(13, LEFT - 13, 349, 36, idx, 4),
                text,
                Style::Button,
                Cmd(REFRESH_FIRST + idx),
            )
            .checked(app.board.refresh_ms == ms);
        }
        self.add(
            area(16, 397, LEFT - 16, 426),
            "Histórico",
            Style::Text,
            None,
        )
        .icon(Icon::History)
        .hint("F3");
        for (idx, &(_, label)) in PERIODS.iter().enumerate() {
            self.add(
                segment(13, LEFT - 13, 429, 36, idx, 4),
                label,
                Style::Button,
                Cmd(PERIOD_FIRST + idx),
            )
            .checked(app.board.period == idx);
        }
        self.add(area(15, 487, LEFT - 15, 488), "", Style::Divider, None);
        if app.dropdown.active() {
            self.add(
                area(13, 499, LEFT - 77, 535),
                "Fixar aberto",
                Style::Button,
                Cmd(DROPDOWN_PIN),
            )
            .checked(app.dropdown.pinned())
            .icon(Icon::Pin);
            self.add(
                area(LEFT - 70, 499, LEFT - 13, 535),
                "",
                Style::Button,
                Cmd(CLOSE_WINDOW),
            )
            .icon(Icon::Close)
            .danger();
        } else {
            let zoomed = unsafe { IsZoomed(owner) } != 0;
            for (idx, (icon, id)) in [
                (Icon::Move, MOVE_WINDOW),
                (Icon::Minimize, MINIMIZE_WINDOW),
                (
                    if zoomed {
                        Icon::Restore
                    } else {
                        Icon::Maximize
                    },
                    MAXIMIZE_WINDOW,
                ),
                (Icon::Close, CLOSE_WINDOW),
            ]
            .into_iter()
            .enumerate()
            {
                self.add(
                    segment(13, LEFT - 13, 499, 36, idx, 4),
                    "",
                    Style::Button,
                    if zoomed && id == MOVE_WINDOW {
                        None
                    } else {
                        Cmd(id)
                    },
                )
                .icon(icon)
                .danger = id == CLOSE_WINDOW;
            }
        }
    }
}
fn segment(left: i32, right: i32, y: i32, h: i32, i: usize, total: usize) -> RECT {
    let at = |n: usize| left + (right - left + 4) * n as i32 / total as i32;
    area(at(i), y, at(i + 1) - 4, y + h)
}
const CATEGORY_ICONS: [Icon; 9] = [
    Icon::Layers,
    Icon::Cpu,
    Icon::Gpu,
    Icon::Memory,
    Icon::Fps,
    Icon::Network,
    Icon::Storage,
    Icon::Settings,
    Icon::Application,
];
fn sensor_icon(app: &Window, id: usize) -> Icon {
    if crate::watch::APP_INDICES.contains(&id) {
        use crate::apps::Resource::*;
        return match crate::apps::RESOURCES[id - crate::watch::APP_START] {
            Ram => Icon::Memory,
            Vram | Gpu => Icon::Gpu,
            Cpu => Icon::Cpu,
            Disk => Icon::Storage,
            Network => Icon::Network,
        };
    }
    if crate::watch::BATTERY_INDICES.contains(&id) || crate::watch::CHARGER_INDICES.contains(&id) {
        return Icon::Power;
    }
    if app.board.storage_sensor(id).is_some() {
        return Icon::Storage;
    }
    if id < CPU_USAGE_INDEX || app.board.gpu_sensor(id).is_some() {
        return Icon::Gpu;
    }
    if FRAME_SENSORS.contains(&id) {
        return Icon::Fps;
    }
    if (RAM_USED_INDEX..BUSIEST_INDEX).contains(&id) {
        return Icon::Memory;
    }
    match id {
        CPU_USAGE_INDEX
        | CPU_TEMPERATURE_INDEX
        | CPU_POWER_INDEX
        | BUSIEST_INDEX
        | THERMAL_INDEX => Icon::Cpu,
        NETWORK_DOWNLOAD_INDEX | NETWORK_UPLOAD_INDEX => Icon::Network,
        CUSTOM_PING_INDEX | CUSTOM_LOSS | CUSTOM_JITTER | GAME_LATENCY_INDEX | GAME_JITTER
        | GAME_LOSS => Icon::Ping,
        WHEA_INDEX => Icon::Error,
        _ => Icon::Sensors,
    }
}
fn row_icon(action: Action) -> Icon {
    use self::Page as Destination;
    use super::Icon::*;
    match action {
        Action::Cmd(cmd) => match cmd {
            ABOUT_GUIDE => Guide,
            ABOUT_RELEASES => Download,
            ABOUT_TWITCH => Video,
            UPDATE_CHECK | UPDATE_RESTART => Update,
            UPDATE_CANCEL | FRAME_TARGET_OFF => Stop,
            UPDATE_SCHEDULE => History,
            UPDATE_ERROR | UPDATE_CHECK_DETAILS => Error,
            DROPDOWN_TOGGLE => Dropdown,
            DROPDOWN_PREVIEW => Monitor,
            DROPDOWN_PIN | ALWAYS_ON_TOP => Pin,
            DROPDOWN_HOTKEY => Keyboard,
            DROPDOWN_CLEAR_HOTKEY => Delete,
            LOG_HOTKEY => Keyboard,
            LOG_CLEAR_HOTKEY => Delete,
            LOG_TOGGLE => Sampling,
            LOG_FOLDER => Storage,
            LOG_ANALYZE => History,
            LOG_SETTINGS => Settings,
            LOG_ERROR => Error,
            MOVE_WINDOW => Move,
            MINIMIZE_WINDOW => Minimize,
            MAXIMIZE_WINDOW => Maximize,
            CLOSE_WINDOW => Close,
            FRAME_TARGET_FOREGROUND => Application,
            FPS_CEILING_EDIT => Fps,
            _ if cmd >= FRAME_TARGET_FIRST => Application,
            EDIT_GRID => Move,
            _ if (DROPDOWN_ALIGNMENT_FIRST
                ..DROPDOWN_ALIGNMENT_FIRST + DROPDOWN_ALIGNMENTS.len())
                .contains(&cmd) =>
            {
                Align
            }
            _ if (DROPDOWN_MONITOR_FIRST..DROPDOWN_MONITOR_FIRST + DROPDOWN_MONITOR_LIMIT)
                .contains(&cmd) =>
            {
                Monitor
            }
            _ if (NETWORK_AUTO..NETWORK_FIRST + NETWORK_LIMIT).contains(&cmd) => Adapter,
            _ if (GPU_AUTO..GPU_FIRST + GPU_LIMIT).contains(&cmd) => Gpu,
            _ if (GROUP_FIRST..GROUP_FIRST + MAX_SLOTS).contains(&cmd)
                || (MERGE_FIRST..MERGE_FIRST + MAX_SLOTS).contains(&cmd) =>
            {
                Layers
            }
            _ => Settings,
        },
        Action::Go(page) => match page {
            Destination::Root => History,
            Destination::Logs => History,
            Destination::Grid => Grid,
            Destination::Presets => Layers,
            Destination::Window => Monitor,
            Destination::Look => Appearance,
            Destination::About => Help,
            Destination::Settings => Settings,
            Destination::Sensors => Sensors,
            _ => Settings,
        },
        Action::Filter(0) | Action::Rename(_) => Rename,
        Action::Filter(i) => CATEGORY_ICONS[i],
        Action::Color(_) => Color,
        Action::Select(_) => Check,
        Action::Remove => Delete,
        _ => Settings,
    }
}
const CATEGORIES: [&str; 9] = [
    "Ativos", "CPU", "GPU", "RAM", "FPS", "Rede", "Discos", "Sistema", "Apps",
];
impl Page {
    pub fn is_detail(self) -> bool {
        matches!(
            self,
            Self::Move
                | Self::Presets
                | Self::Group
                | Self::Merge
                | Self::Process
                | Self::Adapter
                | Self::Colors
                | Self::Updates
                | Self::About
                | Self::Confirm(_)
        )
    }
    fn name(self) -> &'static str {
        match self {
            Self::Root => "Menu rápido",
            Self::Sensors => "Sensores",
            Self::Grid => "Grade",
            Self::Presets => "Presets",
            Self::Look => "Aparência",
            Self::Window => "Janela",
            Self::Settings => "Preferências",
            Self::Search => "Resultados",
            Self::Cell => "Editar mostrador",
            Self::Move => "Mover para",
            Self::Group => "Agrupar em lista",
            Self::Merge => "Mesclar curvas",
            Self::Process => "Aplicativo monitorado",
            Self::Adapter => "Interface de rede",
            Self::Colors => "Cores por sensor",
            Self::About => "Ajuda e sobre",
            Self::Updates => "Atualizações",
            Self::Logs => "Logs",
            Self::Confirm(_) => "Confirmar alteração",
        }
    }
}

pub(super) struct Model {
    pub page: Page,
    pub parent: Page,
    pub category: usize,
    pub filter: String,
    pub target: Option<usize>,
    pub sensor: Option<usize>,
    pub picked: usize,
    pub move_page: usize,
    pub folded: std::collections::BTreeSet<usize>,
    pub processes: Vec<Process>,
    pub displays: Vec<dropdown::Display>,
}
impl Model {
    pub fn new(page: Page, category: usize) -> Self {
        Self {
            page,
            parent: Page::Root,
            category,
            filter: String::new(),
            target: None,
            sensor: None,
            picked: 0,
            move_page: 0,
            folded: Default::default(),
            processes: Vec::new(),
            displays: Vec::new(),
        }
    }
    pub fn panel(&self, app: &Window) -> Option<usize> {
        let id = self.sensor?;
        app.board.panels.iter().position(|cell| cell.contains(&id))
    }
    pub fn build(&self, app: &Window, owner: HWND) -> Layout {
        use Page::*;
        let mut ui = Layout::new(app);
        ui.left(app, self, owner);
        if self.page == Root {
            return ui;
        }
        let x = if self.page.is_detail() {
            ui.add(
                area(X - 4, 10, X + 28, 43),
                "‹",
                Style::Button,
                Action::Back,
            );
            X + 37
        } else {
            X + 3
        };
        let hint = match self.page {
            Sensors => format!(
                "{} células · {} sensores",
                app.board.panels.iter().filter(|s| !s.is_empty()).count(),
                app.board.panels.iter().flatten().count()
            ),
            Cell => self
                .panel(app)
                .map_or_else(String::new, |i| format!("Célula {}", i + 1)),
            Grid => format!("{} × {}", app.board.columns, app.board.rows),
            _ => String::new(),
        };
        ui.add(
            area(x, 8, R - 34, 46),
            self.page.name(),
            Style::Header,
            Action::None,
        )
        .hint(hint);
        ui.add(area(R - 30, 10, R + 2, 42), "", Style::Icon, Action::Back)
            .icon(Icon::Close);
        ui.body = true;
        match self.page {
            Sensors => self.sensors(app, &mut ui),
            Grid => self.grid(app, &mut ui, false),
            Move => self.grid(app, &mut ui, true),
            Cell | Group | Merge => self.cell(app, &mut ui),
            Search => self.search(app, &mut ui),
            Process => {
                let target = app.monitor.frame_target();
                for (id, label, choice) in [
                    (
                        FRAME_TARGET_FOREGROUND,
                        "Aplicativo em foco",
                        FrameTarget::Foreground,
                    ),
                    (FRAME_TARGET_OFF, "Desativado", FrameTarget::Off),
                ] {
                    ui.row(label, Action::Cmd(id)).checked(choice == target);
                }
                ui.rule();
                for (n, p) in self.processes.iter().enumerate() {
                    ui.row(&p.name, Action::Cmd(FRAME_TARGET_FIRST + n))
                        .hint(format!("PID {}", p.pid))
                        .checked(target == FrameTarget::Process(p.pid));
                }
            }
            Adapter => ui.commands(app, |m| app.network_menu(m)),
            _ => self.settings(app, &mut ui, owner),
        }
        ui
    }
}

// Reuse the native command builders for hardware inventories and diagnostics.
// Only the visible category is populated and only when opening or editing it.
fn visit(menu: HMENU, emit: &mut impl FnMut(usize, &str, bool, bool)) {
    for n in 0..unsafe { GetMenuItemCount(menu) } {
        let Some(info) = menu::item_info(menu, n as u32, true) else {
            continue;
        };
        if info.fType & MFT_SEPARATOR != 0 {
            continue;
        }
        let Some(raw) = menu::item_label(menu, n as u32, MF_BYPOSITION) else {
            continue;
        };
        let text = String::from_utf16_lossy(&raw[..raw.len() - 1]).replace("&&", "&");
        if info.hSubMenu.is_null() {
            emit(
                info.wID as usize,
                &text,
                info.fState & MFS_CHECKED != 0,
                info.fState & MFS_DISABLED == 0,
            )
        } else {
            emit(0, &text, false, false);
            visit(info.hSubMenu, emit);
        }
    }
}
impl Layout {
    fn commands(&mut self, app: &Window, make: impl FnOnce(&Menu)) {
        let Some(m) = Menu::new() else { return };
        make(&m);
        visit(m.0, &mut |cmd, text, checked, enabled| {
            if cmd == DROPDOWN_ACTIVATION {
                self.slider(app, Track::Width);
                self.slider(app, Track::Dwell);
            } else if !enabled || cmd == 0 {
                let label = self.label(text);
                label.icon = match text {
                    "Monitor" => Some(Icon::Monitor),
                    "Posição da faixa" => Some(Icon::Align),

                    _ => None,
                };
            } else if (SENSOR_FIRST..MERGE_FIRST).contains(&cmd) {
                self.sensor(app, cmd - SENSOR_FIRST, text);
            } else {
                let item = self.row(text, Action::Cmd(cmd)).checked(checked);
                if cmd == MAXIMIZE_WINDOW && text == "Restaurar" {
                    item.icon(Icon::Restore);
                }
                if matches!(cmd, DROPDOWN_PIN | ALWAYS_ON_TOP) && checked {
                    item.icon(Icon::Pinned);
                }
                if cmd == LOG_TOGGLE && app.log.active() {
                    item.icon(Icon::Stop);
                }
            }
        });
    }
}
impl Model {
    fn active(&self, app: &Window, ui: &mut Layout) {
        let Some(snapshot) = &app.snapshot else {
            ui.label("Aguardando a primeira coleta…");
            return;
        };
        let cells = &app.board.panels;
        let groups = cells.iter().filter(|s| s.len() > 1).count();

        if groups > 0 {
            let all_folded = cells
                .iter()
                .filter(|s| s.len() > 1)
                .all(|s| self.folded.contains(&s[0]));
            ui.row(
                if all_folded {
                    "Expandir grupos"
                } else {
                    "Recolher grupos"
                },
                Action::FoldAll(!all_folded),
            )
            .icon(Icon::Layers)
            .hint(if groups == 1 {
                "1 grupo".to_owned()
            } else {
                format!("{groups} grupos")
            });
        }
        if !cells.iter().any(|s| !s.is_empty()) {
            ui.label("Escolha uma categoria para ativar sensores.");
        }
        for (i, cell) in cells.iter().enumerate() {
            let Some(&first) = cell.first() else { continue };
            let group = cell.len() > 1;
            if group {
                let folded = self.folded.contains(&first);
                let (format, icon) = if app.board.display(i) == Display::List {
                    ("Lista", Icon::List)
                } else {
                    ("Curvas", Icon::Sampling)
                };
                let y = ui.y + 4;
                ui.add(
                    area(X, y, R, y + 31),
                    if folded {
                        let first_name = app
                            .series_title(snapshot, first)
                            .unwrap_or_else(|| format.to_owned());
                        format!("{:02}   {first_name}", i + 1)
                    } else {
                        format!("Célula {:02}  ·  {format}", i + 1)
                    },
                    Style::GroupHeader,
                    Action::Fold(first),
                )
                .icon(icon)
                .hint(format!(
                    "{} sensores   {}",
                    cell.len(),
                    if folded { "›" } else { "⌄" }
                ));
                ui.y = y + 34;
                if folded {
                    continue;
                }
                ui.add(
                    area(X + 12, ui.y + 3, X + 13, ui.y + cell.len() as i32 * 32 - 3),
                    "",
                    Style::Spine,
                    Action::None,
                );
            }
            for &id in cell {
                let name = app
                    .series_title(snapshot, id)
                    .unwrap_or_else(|| "Sensor indisponível".into());
                let y = ui.y;
                ui.y += 32;
                let left = X + if group { 19 } else { 26 };
                if !group {
                    ui.add(
                        area(X + 3, y, X + 26, y + 31),
                        format!("{:02}", i + 1),
                        Style::Caption,
                        Action::None,
                    );
                }
                ui.add(
                    area(left, y, left + 34, y + 31),
                    "",
                    Style::Check,
                    Action::Add(id),
                )
                .checked(true);
                ui.add(
                    area(left + 34, y, R - 32, y + 31),
                    name,
                    Style::Row,
                    if self.target.is_some() {
                        Action::Add(id)
                    } else {
                        Action::Edit(id)
                    },
                )
                .icon(sensor_icon(app, id));
                ui.add(
                    area(R - 31, y, R, y + 31),
                    "",
                    Style::Icon,
                    Action::Rename(id),
                )
                .icon(Icon::Rename);
            }
            if group {
                ui.y += 4;
            }
        }
    }
    fn sensors(&self, app: &Window, ui: &mut Layout) {
        use Action::{Cmd, Filter};
        ui.body = false;
        for (i, &category) in CATEGORIES.iter().enumerate() {
            ui.add(
                segment(X, R, TOP + 36 * (i / 3) as i32, 32, i % 3, 3),
                category,
                Style::Button,
                Filter(i),
            )
            .icon(CATEGORY_ICONS[i])
            .checked(i == self.category);
        }
        ui.y += 115;
        ui.top = ui.y;
        ui.body = true;
        if let Some(t) = self.target {
            ui.label(format!(
                "Célula {} · itens ativos movem o mostrador.",
                t + 1
            ));
        }
        match self.category {
            0 => self.active(app, ui),
            1 => ui.commands(app, |m| {
                app.sensor_items(
                    m,
                    [
                        CPU_USAGE_INDEX,
                        BUSIEST_INDEX,
                        CPU_TEMPERATURE_INDEX,
                        CPU_POWER_INDEX,
                        THERMAL_INDEX,
                    ],
                )
            }),
            2 => ui.commands(app, |m| app.gpu_sensors_menu(m)),
            3 => ui.commands(app, |m| app.sensor_items(m, RAM_USED_INDEX..BUSIEST_INDEX)),
            4 => {
                let target = app.monitor.frame_target();
                let label = match target {
                    FrameTarget::Off => "Desativado".to_owned(),
                    FrameTarget::Foreground => "Aplicativo em foco".to_owned(),
                    FrameTarget::Process(pid) => self
                        .processes
                        .iter()
                        .find(|p| p.pid == pid)
                        .map_or_else(|| format!("PID {pid}"), |p| p.name.clone()),
                };
                ui.label("Aplicativo monitorado").icon(Icon::Application);
                ui.nav(&label, Icon::Application, Page::Process);
                if let Some(snapshot) = app
                    .snapshot
                    .as_ref()
                    .filter(|s| s.frame_target == target && target != FrameTarget::Off)
                {
                    if let Some(rate) = app.frame_updates.hz(Instant::now()) {
                        ui.label("Avanço da curva")
                            .icon(Icon::Sampling)
                            .hint(format!("{rate:.1} Hz").replace('.', ","));
                    } else if let Some(status) = snapshot.frame_status {
                        ui.label(status);
                    }
                }
                ui.rule();
                if let Some(snapshot) = &app.snapshot {
                    for id in FRAME_SENSORS {
                        if let Some(metric) = snapshot.metrics.get(id) {
                            ui.sensor(app, id, metric.name);
                        }
                    }
                }
                ui.rule();
                ui.row("Teto do gráfico", Cmd(FPS_CEILING_EDIT))
                    .hint(format!("{} FPS  ›", app.board.fps_ceiling));
                ui.label("1% Low · 10 s, mínimo de 100 intervalos");
            }
            5 => {
                ui.nav("Interface de rede", Icon::Adapter, Page::Adapter);
                ui.commands(app, |m| {
                    app.sensor_items(
                        m,
                        [
                            NETWORK_DOWNLOAD_INDEX,
                            NETWORK_UPLOAD_INDEX,
                            GAME_LATENCY_INDEX,
                            GAME_JITTER,
                            GAME_LOSS,
                        ],
                    )
                });
                ui.label("Ping personalizado").icon(Icon::Ping);
                ui.row("Editar endereços…", Cmd(EDIT_PING_TARGETS))
                    .icon(Icon::Ping);
                ui.commands(app, |m| {
                    app.sensor_items(m, [CUSTOM_PING_INDEX, CUSTOM_JITTER, CUSTOM_LOSS])
                });
                if app.board.ping_targets.is_empty() {
                    ui.label("Adicione endereços para começar.");
                } else if let Some(s) = &app.snapshot {
                    for status in &s.custom_ping_status {
                        ui.label(status.as_str());
                    }
                }
            }
            6 => ui.commands(app, |m| app.storage_menu(m)),
            8 => {
                ui.label("Maior consumo por aplicativo")
                    .icon(Icon::Application);
                ui.commands(app, |m| app.sensor_items(m, crate::watch::APP_INDICES));
                ui.label("Ranking de até 3 apps por recurso.");
                ui.label("Disco e rede somam os dois sentidos em 1 s.");
            }
            _ => {
                ui.commands(app, |m| app.sensor_items(m, [WHEA_INDEX]));
                ui.label("Bateria").icon(Icon::Power);
                ui.label("Carga positiva · descarga negativa · corrente calculada");
                ui.commands(app, |m| app.sensor_items(m, crate::watch::BATTERY_INDICES));
                ui.label("Carregador").icon(Icon::Power);
                ui.label("Tensão, corrente e potência exigem telemetria HID.");
                ui.commands(app, |m| app.sensor_items(m, crate::watch::CHARGER_INDICES));
            }
        }
    }

    fn search(&self, app: &Window, ui: &mut Layout) {
        let q = fold(&self.filter);
        let matches = |s: &str| {
            let folded = fold(s);
            q.split_whitespace().all(|p| folded.contains(p))
        };
        for (label, action) in [
            ("Grade · linhas e colunas", Action::Go(Page::Grid)),
            ("Grade · presets", Action::Go(Page::Presets)),
            (
                "Aparência · tema, cores e opacidade",
                Action::Go(Page::Look),
            ),
            ("Janela · sempre no topo", Action::Go(Page::Window)),
            ("Janela · modo dropdown e atalho", Action::Go(Page::Window)),
            (
                "Janela · tempo de abertura e largura da faixa",
                Action::Go(Page::Window),
            ),
            (
                if app.editing_grid {
                    "Concluir edição da grade"
                } else {
                    "Editar grade · arrastar células"
                },
                Action::Cmd(EDIT_GRID),
            ),
            ("FPS · aplicativo, escala e teto", Action::Filter(4)),
            ("GPU · placas monitoradas", Action::Filter(2)),
            ("Apps · maior consumo por aplicativo", Action::Filter(8)),
            ("Rede · adaptador e ping", Action::Filter(5)),
            (
                "Preferências · iniciar, atualizar, restaurar",
                Action::Go(Page::Settings),
            ),
            ("Renomear sensores ativos", Action::Filter(0)),
            ("Coleta e histórico", Action::Go(Page::Root)),
            (
                "Logs · analisar telemetria, CSV e IA",
                Action::Go(Page::Logs),
            ),
            (
                "Log · atalho global e configurações",
                Action::Go(Page::Logs),
            ),
            ("Apps · linha do tempo (timeline)", Action::Go(Page::Logs)),
        ] {
            if matches(label) {
                ui.row(label, action).hint("›");
            }
        }
        for (i, preset) in PRESETS.iter().enumerate() {
            if matches(&format!("Preset · {} {}", preset.name, preset.description)) {
                ui.row(
                    format!("Preset · {}", preset.name),
                    Action::Confirm(PRESET_FIRST + i),
                )
                .icon(preset.icon)
                .hint("›");
            }
        }
        let mut count = 0;
        if let Some(m) = Menu::new() {
            app.sensor_menu(&m, &[]);
            visit(m.0, &mut |cmd, base, _, _| {
                if !(SENSOR_FIRST..MERGE_FIRST).contains(&cmd) {
                    return;
                }
                let id = cmd - SENSOR_FIRST;
                let device = app
                    .snapshot
                    .as_ref()
                    .and_then(|s| app.chart_metric(s, id, &s.gpu_selections))
                    .and_then(|(_, label)| label)
                    .unwrap_or("");
                let title = if device.is_empty() {
                    base.to_owned()
                } else {
                    format!("{device} · {base}")
                };
                let terms = if crate::watch::APP_INDICES.contains(&id) {
                    "apps aplicativos processos ranking consumo"
                } else {
                    ""
                };
                if matches(&format!(
                    "{} {} {terms}",
                    title,
                    app.board.alias(id).unwrap_or("")
                )) {
                    if count == 0 {
                        ui.label("Sensores · lápis para renomear");
                    }
                    ui.sensor(app, id, &title);
                    count += 1;
                }
            });
        }
        if ui.y == TOP {
            ui.label("Nenhum resultado. Tente CPU, FPS ou grade.");
        }
    }

    fn grid(&self, app: &Window, ui: &mut Layout, moving: bool) {
        if !moving {
            ui.nav("Presets", Icon::Layers, Page::Presets);
        }
        let b = &app.board;
        let (cols, rows) = if moving {
            (b.columns, b.rows)
        } else {
            (MAX_COLUMNS, MAX_ROWS)
        };
        let pages = if moving {
            MAX_SLOTS.div_ceil(app.slots())
        } else {
            app.page_count()
        };
        let page = if moving {
            self.move_page.min(pages - 1)
        } else {
            (0..pages)
                .find(|&p| app.page_is_current(p))
                .unwrap_or(app.first_slot() / app.slots())
                .min(pages - 1)
        };
        ui.label(if moving {
            "Casas preenchidas trocam de lugar com a atual."
        } else {
            "Escolha o canto inferior direito da grade."
        });
        let y = ui.y + 5;
        for r in 0..rows {
            for c in 0..cols {
                let slot = page * app.slots() + r * cols + c;
                let (label, action, checked) = if moving {
                    if slot >= MAX_SLOTS {
                        continue;
                    }
                    (
                        (slot + 1).to_string(),
                        Action::Cmd(MOVE_PANEL_FIRST + slot),
                        app.panel_is_occupied(slot),
                    )
                } else {
                    (
                        if c == r {
                            (c + 1).to_string()
                        } else {
                            String::new()
                        },
                        Action::Grid(c + 1, r + 1),
                        c < b.columns && r < b.rows,
                    )
                };
                ui.add(
                    segment(X, R, y + r as i32 * 25, 22, c, cols),
                    label,
                    Style::Matrix,
                    action,
                )
                .checked(checked);
            }
        }
        ui.y = y + 25 * rows as i32;
        if !moving {
            for (label, base, n, current) in [
                ("Colunas", COLUMNS_FIRST, MAX_COLUMNS, b.columns),
                ("Linhas", ROWS_FIRST, MAX_ROWS, b.rows),
            ] {
                ui.label(label).icon(if base == COLUMNS_FIRST {
                    Icon::Width
                } else {
                    Icon::Height
                });
                ui.segments(
                    &(0..n)
                        .map(|i| ((i + 1).to_string(), Action::Cmd(base + i), current == i + 1))
                        .collect::<Vec<_>>(),
                );
            }
        }
        if pages > 1 {
            let to = |p: usize| {
                if moving {
                    Action::MovePage(p)
                } else {
                    Action::Cmd(PAGE_FIRST + p)
                }
            };
            ui.segments(&[
                (
                    "‹".into(),
                    if page > 0 { to(page - 1) } else { Action::None },
                    false,
                ),
                (format!("{} / {}", page + 1, pages), Action::None, false),
                (
                    "›".into(),
                    if page + 1 < pages {
                        to(page + 1)
                    } else {
                        Action::None
                    },
                    false,
                ),
            ]);
        }
    }

    fn cell(&self, app: &Window, ui: &mut Layout) {
        let (Some(i), Some(snapshot)) = (self.panel(app), &app.snapshot) else {
            ui.label("Mostrador indisponível.");
            return;
        };
        let b = &app.board;
        let series = &b.panels[i];
        if self.page == Page::Merge || self.page == Page::Group {
            let group = self.page == Page::Group;
            ui.label(if group {
                "Até três leituras por lista."
            } else {
                "Curvas com a mesma unidade."
            });
            for (j, other) in b.panels.iter().enumerate() {
                if if group {
                    b.can_group(j, i)
                } else {
                    b.can_merge(j, i)
                } {
                    ui.row(
                        app.panel_label(snapshot, other),
                        Action::Cmd((if group { GROUP_FIRST } else { MERGE_FIRST }) + j),
                    )
                    .hint(format!("#{}", j + 1));
                }
            }
            return;
        }
        ui.label("Formato").icon(Icon::Grid);
        ui.segments(
            &Display::MODES
                .iter()
                .enumerate()
                .filter_map(|(k, &(mode, name))| {
                    b.supports(i, mode).then_some((
                        name.into(),
                        Action::Cmd(DISPLAY_FIRST + k),
                        b.display(i) == mode,
                    ))
                })
                .collect::<Vec<_>>(),
        );
        let picked = self.picked.min(series.len() - 1);
        let id = series[picked];
        ui.label(if series.len() == 1 {
            "Renomear sensor e escolher cor"
        } else {
            "Selecione um sensor para editar"
        });
        for (pos, &s) in series.iter().enumerate() {
            let title = app.series_title(snapshot, s).unwrap_or_default();
            let y = ui.y;
            ui.y += 35;
            ui.add(
                area(X, y, R - 33, y + 33),
                title,
                Style::Row,
                if series.len() == 1 {
                    Action::Rename(s)
                } else {
                    Action::Select(pos)
                },
            )
            .icon(sensor_icon(app, s))
            .checked(pos == picked);
            ui.add(
                area(R - 32, y, R, y + 33),
                "",
                Style::Icon,
                Action::Rename(s),
            )
            .icon(Icon::Rename);
        }
        if series.len() > 1 {
            ui.row("Renomear sensor…", Action::Rename(id))
                .icon(Icon::Rename);
        }
        ui.palette(app, id);
        ui.rule();
        ui.nav("Mover para", Icon::Move, Page::Move);
        if (0..b.panels.len()).any(|j| b.can_group(j, i)) {
            ui.nav("Agrupar em lista", Icon::List, Page::Group);
        }
        if (0..b.panels.len()).any(|j| b.can_merge(j, i)) {
            ui.nav("Mesclar curvas", Icon::Sampling, Page::Merge);
        }
        if series.len() > 1 {
            ui.row("Separar sensores", Action::Cmd(SPLIT_PANEL))
                .icon(Icon::Split);
            ui.row("Restaurar cores do conjunto", Action::Confirm(RESET_COLORS))
                .icon(Icon::Undo);
        }
        if FRAME_SENSORS.contains(&id) {
            ui.row("Aplicativo e teto de FPS", Action::Filter(4))
                .icon(Icon::Fps);
        }
        ui.rule();
        ui.row("Remover mostrador", Action::Remove)
            .icon(Icon::Delete)
            .danger();
    }
}

impl Model {
    fn settings(&self, app: &Window, ui: &mut Layout, owner: HWND) {
        use Action::{Cmd, Confirm};
        match self.page {
            Page::Presets => {
                ui.label("Escolha um preset para ver os sensores.");
                for (i, preset) in PRESETS.iter().enumerate() {
                    ui.row(preset.name, Confirm(PRESET_FIRST + i))
                        .icon(preset.icon)
                        .hint("›");
                    ui.label(preset.description);
                }
            }
            Page::Look => {
                let a = app.board.appearance;
                ui.label("Tema").icon(Icon::Appearance);
                ui.segments(&[
                    ("Escuro".into(), Cmd(THEME_DARK), a.theme == Theme::Dark),
                    ("Claro".into(), Cmd(THEME_LIGHT), a.theme == Theme::Light),
                ]);
                ui.slider(app, Track::Opacity);
                ui.segments(&[0, 25, 50, 75, 100].map(|v| {
                    (
                        format!("{v}%"),
                        Cmd(OPACITY_FIRST + v as usize),
                        a.opacity == v,
                    )
                }));
                if a.translucent() {
                    ui.label(if app.editing_grid {
                        "A grade recebe os cliques durante a edição."
                    } else if appearance::is_click_through(owner) {
                        "Use a faixa superior para acessar o menu."
                    } else {
                        "Transparência indisponível nesta janela."
                    });
                }
                ui.rule();
                ui.nav("Cores por sensor", Icon::Color, Page::Colors);
                ui.row("Restaurar todas as cores", Confirm(RESET_COLORS))
                    .icon(Icon::Undo);
            }
            Page::Colors => {
                if let Some(snapshot) = &app.snapshot {
                    let ids = app
                        .board
                        .panels
                        .iter()
                        .flatten()
                        .copied()
                        .collect::<Vec<_>>();
                    if let Some(&id) = ids.get(self.picked).or(ids.first()) {
                        ui.label(app.series_title(snapshot, id).unwrap_or_default());
                        ui.palette(app, id);
                        ui.rule();
                        for (n, &s) in ids.iter().enumerate() {
                            ui.row(
                                app.series_title(snapshot, s).unwrap_or_default(),
                                Action::Select(n),
                            )
                            .icon(sensor_icon(app, s))
                            .checked(id == s);
                        }
                    } else {
                        ui.label("Ative um sensor para escolher a cor.");
                    }
                }
            }
            Page::Window => {
                ui.label("Controles da janela").icon(Icon::Monitor);
                ui.commands(app, |m| app.window_menu(owner, m));
                ui.rule();
                ui.label("Modo dropdown").icon(Icon::Dropdown);
                ui.commands(app, |m| dropdown_menu(m, app, &self.displays));
            }
            Page::Settings => {
                ui.label("Inicialização").icon(Icon::Power);
                if let Some(directory) = app.startup_directory() {
                    ui.row("Iniciar com o Windows", Cmd(START_WITH_WINDOWS))
                        .icon(Icon::Power)
                        .checked(autostart::enabled(directory).unwrap_or(false));
                } else {
                    ui.label("Início com o Windows requer instalação.");
                }
                ui.row("Sempre abrir como administrador", Cmd(RUN_AS_ADMIN))
                    .icon(Icon::Admin)
                    .checked(app.board.run_as_admin);
                if app.elevated {
                    ui.label("Sessão atual como administrador");
                }
                if app.save_failed || app.dropdown.save_failed {
                    ui.label("Configuração disponível só nesta sessão");
                }
                ui.rule();
                ui.row("Atualizações", Action::Go(Page::Updates))
                    .icon(Icon::Update)
                    .hint(match app.updater.status() {
                        Status::Ready(version, _) => format!("v{version}   ›"),
                        _ => "›".into(),
                    });
                ui.nav("Ajuda e sobre", Icon::About, Page::About);
                ui.rule();
                ui.label("Recuperação").icon(Icon::Restore);
                if !env!("CARGO_PKG_VERSION_PRE").is_empty() {
                    ui.row("Recuperar grade da versão estável", Confirm(RECOVER_LAYOUT))
                        .icon(Icon::Restore);
                }
                ui.row("Restaurar seleção inicial", Confirm(RESET_SENSORS))
                    .icon(Icon::Undo)
                    .danger();
            }
            Page::Updates => ui.commands(app, |m| app.updates_menu(m)),
            Page::Logs => {
                ui.label(if app.log.sensors_only() {
                    "Apenas sensores · processos desativados"
                } else {
                    "Sensores e processos · log.txt"
                });
                ui.commands(app, |menu| app.log.menu(menu));
                ui.rule();
                ui.label("Linha do tempo · eventos recentes")
                    .icon(Icon::History);
                let timeline = app.log.timeline.lock().unwrap();
                ui.timeline_revision = timeline.revision;
                if timeline.events.is_empty() {
                    ui.label(if app.log.sensors_only() {
                        "Ative os processos em Configurações."
                    } else if app.log.active() {
                        "Aguardando abertura ou saída de apps…"
                    } else if app.log.has_session() {
                        "Nenhuma abertura ou saída na sessão."
                    } else {
                        "Inicie um log para acompanhar os apps."
                    });
                } else {
                    for event in &timeline.events {
                        let kind = if event.opened { "Abriu" } else { "Fechou" };
                        ui.label(format!("{}  ·  {}", event.time, kind))
                            .hint(format!("PID {}", event.pid));
                        let y = ui.y;
                        ui.add(
                            area(X + 3, y, R - 2, y + 24),
                            &event.name,
                            Style::Text,
                            Action::None,
                        )
                        .icon(Icon::Application);
                        ui.y += 28;
                    }
                }
            }
            Page::About => {
                ui.label(concat!(
                    "ARGOS ",
                    env!("CARGO_PKG_VERSION"),
                    "  ·  ",
                    env!("CARGO_PKG_LICENSE")
                ));
                ui.row("Guia do painel", Cmd(ABOUT_GUIDE)).hint("↗");
                ui.row("Versões no GitHub", Cmd(ABOUT_RELEASES)).hint("↗");
                ui.row("Canal na Twitch", Cmd(ABOUT_TWITCH)).hint("↗");
            }
            Page::Confirm(id) => {
                if let Some(preset) = Preset::from_command(id) {
                    let layout = preset.layout(app);
                    ui.label(preset.name)
                        .icon(preset.icon)
                        .hint(format!("{} × {}", layout.columns, layout.rows));
                    if preset.is_developer() {
                        let count: usize = layout.panels.iter().map(Vec::len).sum();
                        let used = layout.panels.iter().filter(|cell| !cell.is_empty()).count();
                        ui.label(format!("{count} sensores em {used} de 24 células"));
                        ui.label("Temperatura, uso de CPU e GPU, VRAM")
                            .icon(Icon::Cpu);
                        ui.label("Atividade dos discos, FPS e ping do jogo");
                        ui.label("Potência, Tensor, RAM e escrita")
                            .icon(Icon::Power);
                        ui.label("Intervalo entre quadros e jitter do jogo");
                        ui.label("Vídeo, FP32, PCIe e leitura").icon(Icon::Gpu);
                        ui.label("Tempo em Present() e ping personalizado");
                        ui.label("WHEA, limites, banda da VRAM").icon(Icon::Sensors);
                        ui.label("Latência de leitura, tráfego e apps");
                        if used < layout.panels.len() {
                            ui.label("Células sem sensor ficam vazias.");
                        }
                    } else if let Some(snapshot) = &app.snapshot {
                        for &slot in layout.panels.iter().flatten() {
                            if let Some(name) = app.series_title(snapshot, slot) {
                                ui.label(name).icon(sensor_icon(app, slot));
                            }
                        }
                    } else {
                        ui.label(preset.description);
                    }
                    ui.rule();
                    ui.label("Substituir todas as páginas da grade?");
                } else {
                    ui.label(match id {
                        RESET_COLORS if self.parent == Page::Cell => {
                            "Restaurar as cores deste mostrador?"
                        }
                        RESET_COLORS => "Restaurar as cores de todos os sensores?",
                        RECOVER_LAYOUT => "Usar a grade salva pela versão estável?",
                        _ => "Substituir a seleção pela configuração inicial?",
                    });
                }
                ui.label("Você pode desfazer com Ctrl+Z.");
                ui.segments(&[
                    ("Cancelar".into(), Action::Back, false),
                    (
                        "Confirmar".into(),
                        if id == RESET_COLORS && self.parent != Page::Cell {
                            Action::ClearColors
                        } else {
                            Cmd(id)
                        },
                        true,
                    ),
                ]);
            }
            _ => {}
        }
    }
}
