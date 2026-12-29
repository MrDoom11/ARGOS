//! Native controls give the picker keyboard navigation, scrolling and focus.
use super::*;
use dialog::{DIALOG_USER, DialogStyle, Template};
use skin::{Colors, Fonts, label, shape};
use windows_sys::Win32::UI::Controls::{
    EM_SETLIMITTEXT, EM_SETSEL, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED,
    SetWindowTheme,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus};

use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};

const SEARCH: i32 = 20;
const GROUPS: i32 = 21;
const ITEMS: i32 = 22;
const CLEAR: i32 = 23;
const UNITS: i32 = 24;
const ROW: i32 = 30;
const REMOVE: i32 = 40;
const WIDTH: i32 = 888;
const HEIGHT: i32 = 544;
const LEFT: i32 = 182;
const RIGHT: i32 = 594;
const FOOT: i32 = 482;
const ROW_HEIGHT: i32 = 47;

struct Form<'a> {
    picker: RefCell<&'a mut Picker>,
    theme: Theme,
    dpi: u32,
    fonts: Fonts,
    style: Option<DialogStyle>,
}
fn buttons() -> impl Iterator<Item = i32> {
    std::iter::once(CLEAR)
        .chain((0..LIMIT as i32).flat_map(|i| [ROW + i, REMOVE + i]))
        .chain([UNITS, IDOK, IDCANCEL])
}
fn template() -> Template {
    let mut t = Template::new("Comparar mostradores", [440, 260]);
    t.add_control(
        0x81,
        SEARCH as u16,
        WS_TABSTOP | ES_AUTOHSCROLL as u32,
        [2, 2, 20, 12],
        "",
    );
    let list = WS_TABSTOP
        | (LBS_NOTIFY | LBS_HASSTRINGS | LBS_OWNERDRAWFIXED | LBS_NOINTEGRALHEIGHT) as u32;
    t.add_control(0x83, GROUPS as u16, list, [2, 2, 20, 12], "Categorias");
    t.add_control(
        0x83,
        ITEMS as u16,
        list | WS_VSCROLL | LBS_MULTIPLESEL as u32,
        [2, 2, 20, 12],
        "Mostradores",
    );
    for id in buttons() {
        let caption = match id {
            IDOK => "Aplicar",
            IDCANCEL => "Cancelar",
            CLEAR => "Limpar",
            UNITS => "Mostrar taxas em MB/s",
            _ => "",
        };
        t.add_control(
            0x80,
            id as u16,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            [2, 2, 20, 12],
            caption,
        );
    }
    t
}
fn form(owner: HWND, theme: Theme, picker: &mut Picker) -> Form<'_> {
    let dpi = unsafe { GetDpiForWindow(owner) }.max(96);
    let dpi = current_monitor(owner).map_or(dpi, |m| {
        dpi.min(((width(m.rcWork) - 32) * 96 / WIDTH).max(64) as u32)
            .min(((height(m.rcWork) - 68) * 96 / HEIGHT).max(64) as u32)
    });
    Form {
        picker: RefCell::new(picker),
        theme,
        dpi,
        fonts: Fonts::new(dpi as i32),
        style: DialogStyle::new(theme),
    }
}
pub(super) fn choose(owner: HWND, theme: Theme, picker: &mut Picker) -> isize {
    let f = form(owner, theme, picker);
    template().show(owner, Some(proc), (&raw const f) as LPARAM)
}

impl Form<'_> {
    fn px(&self, n: i32) -> i32 {
        scale(n, self.dpi)
    }
    fn rect(&self, l: i32, t: i32, r: i32, b: i32) -> RECT {
        area(self.px(l), self.px(t), self.px(r), self.px(b))
    }
    fn initialize(&self, hwnd: HWND) {
        unsafe {
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &mut rect);
            let inner = client(hwnd);
            let w = self.px(WIDTH) + width(rect) - width(inner);
            let h = self.px(HEIGHT) + height(rect) - height(inner);
            let mut owner = RECT::default();
            GetWindowRect(GetWindow(hwnd, GW_OWNER), &mut owner);
            let mut x = owner.left + (width(owner) - w) / 2;
            let mut y = owner.top + (height(owner) - h) / 2;
            if let Some(m) = current_monitor(hwnd) {
                let r = m.rcWork;
                x = x.clamp(r.left, (r.right - w).max(r.left));
                y = y.clamp(r.top, (r.bottom - h).max(r.top));
            }
            SetWindowLongW(
                hwnd,
                GWL_STYLE,
                GetWindowLongW(hwnd, GWL_STYLE) | WS_CLIPCHILDREN as i32,
            );
            SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            let position = |id, r: RECT| {
                let child = GetDlgItem(hwnd, id);
                SendMessageW(child, WM_SETFONT, self.fonts.normal as usize, 0);
                MoveWindow(child, r.left, r.top, width(r), height(r), 0);
            };
            position(SEARCH, self.rect(48, 23, RIGHT - 25, 45));
            position(GROUPS, self.rect(10, 92, LEFT - 10, FOOT - 10));
            let mut items = self.rect(LEFT + 9, 92, RIGHT - 8, FOOT - 9);
            let row = self.px(ROW_HEIGHT);
            items.bottom = items.top + row * 8;
            position(ITEMS, items);
            position(CLEAR, self.rect(WIDTH - 86, 14, WIDTH - 13, 45));
            position(UNITS, self.rect(RIGHT + 14, 429, WIDTH - 14, 467));
            position(IDCANCEL, self.rect(WIDTH - 234, 496, WIDTH - 129, 530));
            position(IDOK, self.rect(WIDTH - 118, 496, WIDTH - 14, 530));
            for i in 0..LIMIT as i32 {
                let y = 81 + i * 55;
                position(ROW + i, self.rect(RIGHT + 12, y, WIDTH - 50, y + 50));
                position(REMOVE + i, self.rect(WIDTH - 50, y, WIDTH - 10, y + 50));
            }
            for id in buttons() {
                controls::attach(GetDlgItem(hwnd, id), id as usize);
            }
            if let Some(style) = &self.style {
                style.apply(hwnd, IDOK, &buttons().collect::<Vec<_>>());
            }
            dialog::apply_caption(hwnd, self.theme, Colors::new(self.theme).background);
            SendDlgItemMessageW(hwnd, SEARCH, EM_SETLIMITTEXT, 128, 0);
            SetWindowSubclass(
                GetDlgItem(hwnd, SEARCH),
                Some(search_proc),
                1,
                Colors::new(self.theme).muted as usize,
            );
            SendDlgItemMessageW(hwnd, GROUPS, LB_SETITEMHEIGHT, 0, self.px(37) as LPARAM);
            SendDlgItemMessageW(hwnd, ITEMS, LB_SETITEMHEIGHT, 0, row as LPARAM);
            if self.theme == Theme::Dark && !appearance::high_contrast() {
                SetWindowTheme(GetDlgItem(hwnd, ITEMS), w!("DarkMode_Explorer"), null());
            }
            for g in &self.picker.borrow().groups {
                SendDlgItemMessageW(
                    hwnd,
                    GROUPS,
                    LB_ADDSTRING,
                    0,
                    wide(g.label().0).as_ptr() as LPARAM,
                );
            }
            SendDlgItemMessageW(hwnd, GROUPS, LB_SETCURSEL, 0, 0);
            self.sync(hwnd, true);
            SetFocus(GetDlgItem(hwnd, SEARCH));
        }
    }
    fn sync(&self, hwnd: HWND, refill: bool) {
        let model = self.picker.borrow();
        let ids = &model.selected.ids;
        unsafe {
            let list = GetDlgItem(hwnd, ITEMS);
            let (top, caret) = if refill {
                (0, 0)
            } else {
                (
                    SendMessageW(list, LB_GETTOPINDEX, 0, 0).max(0),
                    SendMessageW(list, LB_GETCARETINDEX, 0, 0).max(0),
                )
            };
            SendMessageW(list, WM_SETREDRAW, 0, 0);
            if refill {
                SendMessageW(list, LB_RESETCONTENT, 0, 0);
                for &id in &model.visible {
                    let e = &model.entries[id];
                    let line = wide(&format!("{} · {} · {}", e.name, e.origin, e.unit));
                    SendMessageW(list, LB_ADDSTRING, 0, line.as_ptr() as LPARAM);
                }
            }
            SendMessageW(list, LB_SETSEL, 0, -1);
            for (row, id) in model.visible.iter().enumerate() {
                if ids.contains(id) {
                    SendMessageW(list, LB_SETSEL, 1, row as LPARAM);
                }
            }
            if !model.visible.is_empty() {
                SendMessageW(list, LB_SETCARETINDEX, caret as WPARAM, 0);
                SendMessageW(list, LB_SETTOPINDEX, top as WPARAM, 0);
            }
            SendMessageW(list, WM_SETREDRAW, 1, 0);
            InvalidateRect(list, null(), i32::from(refill));
            let enabled = |id, on: bool| {
                let ctrl = GetDlgItem(hwnd, id);
                if !on && GetFocus() == ctrl {
                    SetFocus(GetDlgItem(hwnd, SEARCH));
                }
                EnableWindow(ctrl, i32::from(on));
            };
            enabled(IDOK, !ids.is_empty());
            enabled(CLEAR, !ids.is_empty());
            let visible = |id, on: bool| {
                let ctrl = GetDlgItem(hwnd, id);
                if !on && GetFocus() == ctrl {
                    SetFocus(GetDlgItem(hwnd, SEARCH));
                }
                ShowWindow(ctrl, if on { SW_SHOWNA } else { SW_HIDE });
            };
            visible(ITEMS, !model.visible.is_empty());
            visible(UNITS, model.rates());
            enabled(UNITS, model.compatible(!model.selected.mb));
            for i in 0..LIMIT as i32 {
                let entry = ids.get(i as usize).map(|&id| &model.entries[id]);
                if let Some(e) = entry {
                    SetDlgItemTextW(
                        hwnd,
                        ROW + i,
                        wide(&format!("{} · {}", e.name, e.origin)).as_ptr(),
                    );
                    SetDlgItemTextW(
                        hwnd,
                        REMOVE + i,
                        wide(&format!("Remover {}", e.name)).as_ptr(),
                    );
                }
                visible(ROW + i, entry.is_some());
                visible(REMOVE + i, entry.is_some());
            }
            invalidate(hwnd);
            for id in buttons().chain([GROUPS]) {
                invalidate(GetDlgItem(hwnd, id));
            }
        }
    }
    fn command(&self, hwnd: HWND, id: i32, code: u32) -> isize {
        unsafe {
            let Ok(mut model) = self.picker.try_borrow_mut() else {
                return 0;
            };
            let mut refill = false;
            match id {
                IDCANCEL => {
                    drop(model);
                    EndDialog(hwnd, IDCANCEL as isize);
                    return 1;
                }
                IDOK => {
                    if !model.selected.ids.is_empty() {
                        drop(model);
                        EndDialog(hwnd, IDOK as isize);
                    }
                    return 1;
                }
                SEARCH if code == EN_CHANGE => {
                    let mut buf = [0u16; 129];
                    let n = GetDlgItemTextW(hwnd, SEARCH, buf.as_mut_ptr(), buf.len() as i32);
                    model.search(&String::from_utf16_lossy(&buf[..n as usize]));
                    InvalidateRect(GetDlgItem(hwnd, SEARCH), null(), 1);
                    refill = true;
                }
                GROUPS if code == LBN_SELCHANGE => {
                    let i = SendDlgItemMessageW(hwnd, GROUPS, LB_GETCURSEL, 0, 0) as usize;
                    let Some(&g) = model.groups.get(i) else {
                        return 0;
                    };
                    model.group = g;
                    model.filter();
                    refill = true;
                }
                ITEMS if code == LBN_SELCHANGE => {
                    // A mouse drag may change several checks in one notification.
                    let changed: Vec<_> = model
                        .visible
                        .iter()
                        .enumerate()
                        .filter_map(|(row, &idx)| {
                            let on = SendDlgItemMessageW(hwnd, ITEMS, LB_GETSEL, row, 0) > 0;
                            (on != model.selected.ids.contains(&idx)).then_some(idx)
                        })
                        .collect();
                    if changed.is_empty() {
                        return 1;
                    }
                    for i in changed {
                        model.toggle(i);
                    }
                }
                CLEAR => model.clear(),
                UNITS if model.compatible(!model.selected.mb) => {
                    model.selected.mb = !model.selected.mb;
                    model.feedback = None;
                }
                i if (ROW..ROW + LIMIT as i32).contains(&i) => model.promote((i - ROW) as usize),
                i if (REMOVE..REMOVE + LIMIT as i32).contains(&i) => {
                    if let Some(&idx) = model.selected.ids.get((i - REMOVE) as usize) {
                        model.toggle(idx);
                    }
                }
                _ => return 0,
            }
            drop(model);
            self.sync(hwnd, refill);
            1
        }
    }
}
// A native cue banner requires visual styles. Draw the hint in the current
// palette even on systems where the edit control has no cue banner support.
unsafe extern "system" fn search_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    muted: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_CHAR if wp == 1 => {
                SendMessageW(hwnd, EM_SETSEL, 0, -1);
                return 0;
            }
            WM_PAINT | WM_PRINTCLIENT if GetWindowTextLengthW(hwnd) == 0 => {
                let result = DefSubclassProc(hwnd, msg, wp, lp);
                let dc = if msg == WM_PAINT {
                    GetDC(hwnd)
                } else {
                    wp as HDC
                };
                if !dc.is_null() {
                    let font = SendMessageW(hwnd, WM_GETFONT, 0, 0) as HFONT;
                    let mut r = client(hwnd);
                    r.left += 5;
                    skin::paint(dc, || {
                        label(
                            dc,
                            r,
                            "Buscar por nome, origem ou unidade",
                            font,
                            muted as COLORREF,
                            DT_LEFT,
                        )
                    });
                    if msg == WM_PAINT {
                        ReleaseDC(hwnd, dc);
                    }
                }
                return result;
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(search_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, DIALOG_USER, lp);
        }
        let Some(f) = (GetWindowLongPtrW(hwnd, DIALOG_USER) as *const Form).as_ref() else {
            return 0;
        };
        match msg {
            WM_INITDIALOG => {
                f.initialize(hwnd);
                0
            }
            WM_COMMAND => f.command(hwnd, (wp & 0xffff) as i32, (wp >> 16) as u32),
            WM_CLOSE => {
                EndDialog(hwnd, IDCANCEL as isize);
                1
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                if let Ok(m) = f.picker.try_borrow() {
                    skin::paint(dc, || f.background(dc, &m));
                }
                EndPaint(hwnd, &ps);
                1
            }
            WM_DRAWITEM if lp != 0 => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                if let Ok(m) = f.picker.try_borrow() {
                    skin::paint(item.hDC, || f.draw(item, &m));
                }
                1
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let c = Colors::new(f.theme);
                let color = if GetDlgCtrlID(lp as HWND) == GROUPS {
                    c.background
                } else {
                    c.field
                };
                SetTextColor(wp as HDC, c.menu.text);
                SetBkColor(wp as HDC, color);
                SetDCBrushColor(wp as HDC, color);
                GetStockObject(DC_BRUSH) as isize
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, DIALOG_USER, 0);
                0
            }
            _ => 0,
        }
    }
}

impl Form<'_> {
    fn glyph(&self, dc: HDC, r: RECT, icon: Icon, color: COLORREF) {
        skin::symbol(dc, r, icon, self.fonts.icon, color, self.dpi);
    }

    fn background(&self, dc: HDC, m: &Picker) {
        let c = Colors::new(self.theme);
        let f = &self.fonts;
        let r = |a, b, x, y| self.rect(a, b, x, y);
        let p = |n| self.px(n);
        let split =
            |x, top, bottom| chart::fill(dc, area(p(x), p(top), p(x) + 1, p(bottom)), c.line);
        chart::fill(dc, r(0, 0, WIDTH, HEIGHT), c.background);
        chart::fill(dc, r(LEFT + 1, 61, RIGHT, FOOT), c.field);
        split(LEFT, 61, FOOT);
        split(RIGHT, 0, FOOT);
        for (y, end) in [(60, RIGHT), (FOOT, WIDTH)] {
            chart::fill(dc, area(0, p(y), p(end), p(y) + 1), c.line);
        }
        shape(dc, r(14, 13, RIGHT - 14, 50), c.field, c.line, p(11));
        self.glyph(dc, r(19, 13, 47, 50), Icon::Find, c.muted);
        label(
            dc,
            r(19, 60, LEFT - 10, 92),
            "Categorias",
            f.normal,
            c.muted,
            DT_LEFT,
        );
        label(
            dc,
            r(LEFT + 19, 60, RIGHT - 80, 92),
            "Mostradores",
            f.normal,
            c.muted,
            DT_LEFT,
        );
        label(
            dc,
            r(RIGHT - 92, 60, RIGHT - 21, 92),
            &m.visible.len().to_string(),
            f.small,
            c.muted,
            DT_RIGHT,
        );
        label(
            dc,
            r(RIGHT + 17, 8, WIDTH - 88, 51),
            &format!("No gráfico   {} / {}", m.selected.ids.len(), LIMIT),
            f.title,
            c.menu.text,
            DT_LEFT,
        );
        label(
            dc,
            r(RIGHT + 17, 45, WIDTH - 10, 71),
            "Clique no mostrador para torná-lo principal.",
            f.small,
            c.muted,
            DT_LEFT,
        );
        if m.visible.is_empty() {
            label(
                dc,
                r(LEFT + 15, 213, RIGHT - 15, 248),
                "Nenhum mostrador encontrado",
                f.normal,
                c.menu.text,
                DT_CENTER,
            );
            label(
                dc,
                r(LEFT + 15, 248, RIGHT - 15, 276),
                "Tente outro termo ou categoria.",
                f.small,
                c.muted,
                DT_CENTER,
            );
        }
        if m.selected.ids.is_empty() {
            label(
                dc,
                r(RIGHT + 16, 200, WIDTH - 16, 242),
                "Marque os itens na lista ao lado.",
                f.normal,
                c.muted,
                DT_CENTER,
            );
        }
        if m.rates() && !m.compatible(!m.selected.mb) {
            label(
                dc,
                r(RIGHT + 16, 406, WIDTH - 12, 429),
                "Conversão necessária para usar dois eixos.",
                f.small,
                c.muted,
                DT_LEFT,
            );
        }
        label(
            dc,
            r(17, FOOT, WIDTH - 250, HEIGHT),
            &m.summary(),
            f.normal,
            if m.feedback.is_some() {
                draw::ink(self.theme, 1)
            } else {
                c.muted
            },
            DT_LEFT,
        );
    }

    fn check(&self, dc: HDC, r: RECT, on: Option<COLORREF>) {
        let c = Colors::new(self.theme);
        let (bg, border) = on.map_or((c.field, c.muted), |col| (col, col));
        shape(dc, r, bg, border, self.px(5));
        if on.is_some() {
            self.glyph(dc, r, Icon::Check, c.field);
        }
    }

    fn draw(&self, item: &DRAWITEMSTRUCT, m: &Picker) {
        let c = Colors::new(self.theme);
        let f = &self.fonts;
        let p = |n| self.px(n);
        let dc = item.hDC;
        let r = item.rcItem;
        let id = item.CtlID as i32;
        let i = item.itemID as usize;
        let focused = item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let hot = !disabled && (focused || controls::is_hot(item.hwndItem));
        let middle = (r.top + r.bottom) / 2;
        let text = if disabled {
            c.menu.disabled
        } else {
            c.menu.text
        };
        let box_at = |x| area(x, middle - p(8), x + p(16), middle + p(8));
        chart::fill(dc, r, if id == ITEMS { c.field } else { c.background });
        match id {
            GROUPS => {
                let Some(&group) = m.groups.get(i) else {
                    return;
                };
                let (title, icon) = group.label();
                if group == m.group {
                    let panel = area(r.left, r.top + p(1), r.right, r.bottom - p(1));
                    shape(dc, panel, c.hover, c.hover, p(10));
                    shape(
                        dc,
                        area(r.left, middle - p(9), r.left + p(3), middle + p(9)),
                        c.menu.accent,
                        c.menu.accent,
                        p(3),
                    );
                }
                self.glyph(
                    dc,
                    area(r.left + p(7), r.top, r.left + p(33), r.bottom),
                    icon,
                    c.menu.text,
                );
                label(
                    dc,
                    area(r.left + p(36), r.top, r.right - p(30), r.bottom),
                    title,
                    f.normal,
                    c.menu.text,
                    DT_LEFT,
                );
                label(
                    dc,
                    area(r.right - p(34), r.top, r.right - p(9), r.bottom),
                    &m.counts[i].to_string(),
                    f.small,
                    c.muted,
                    DT_RIGHT,
                );
            }
            ITEMS => {
                let Some(&idx) = m.visible.get(i) else {
                    return;
                };
                let e = &m.entries[idx];
                let color = m
                    .selected
                    .ids
                    .iter()
                    .position(|&x| x == idx)
                    .map(|n| draw::ink(self.theme, n));
                if color.is_some() {
                    shape(
                        dc,
                        area(r.left, r.top + p(1), r.right, r.bottom - p(1)),
                        c.hover,
                        c.hover,
                        p(9),
                    );
                }
                self.check(dc, box_at(r.left + p(10)), color);
                let x = r.left + p(38);
                label(
                    dc,
                    area(x, r.top + p(3), r.right - p(66), middle + p(2)),
                    &e.name,
                    f.normal,
                    c.menu.text,
                    DT_LEFT,
                );
                label(
                    dc,
                    area(x, middle, r.right - p(12), r.bottom - p(2)),
                    &e.origin,
                    f.small,
                    c.muted,
                    DT_LEFT,
                );
                label(
                    dc,
                    area(
                        r.right - p(66),
                        r.top + p(3),
                        r.right - p(10),
                        middle + p(2),
                    ),
                    &e.unit,
                    f.small,
                    c.muted,
                    DT_RIGHT,
                );
            }
            UNITS => {
                self.check(
                    dc,
                    box_at(r.left + p(4)),
                    m.selected
                        .mb
                        .then_some(if disabled { c.muted } else { c.menu.text }),
                );
                label(
                    dc,
                    area(r.left + p(30), r.top, r.right, r.bottom),
                    "Mostrar taxas em MB/s",
                    f.normal,
                    text,
                    DT_LEFT,
                );
            }
            x if x >= ROW => {
                let remove = x >= REMOVE;
                let slot = (x - if remove { REMOVE } else { ROW }) as usize;
                let Some(&id) = m.selected.ids.get(slot) else {
                    return;
                };
                let e = &m.entries[id];
                if pressed || hot {
                    shape(dc, r, c.hover, c.hover, p(10));
                }
                if remove {
                    self.glyph(dc, r, Icon::Close, c.muted);
                } else {
                    let color = draw::ink(self.theme, slot);
                    shape(
                        dc,
                        area(r.left + p(5), middle - p(13), r.left + p(9), middle + p(13)),
                        color,
                        color,
                        p(4),
                    );
                    let x = r.left + p(18);
                    let unit = display(&e.unit, m.selected.mb).0;
                    let unit_width = if unit.is_empty() {
                        0
                    } else if unit.chars().count() <= 2 {
                        p(26)
                    } else {
                        p(51)
                    };
                    label(
                        dc,
                        area(
                            r.right - unit_width,
                            r.top + p(3),
                            r.right - p(3),
                            middle + p(2),
                        ),
                        unit,
                        f.small,
                        c.muted,
                        DT_RIGHT,
                    );
                    label(
                        dc,
                        area(x, r.top + p(3), r.right - unit_width - p(3), middle + p(2)),
                        &e.name,
                        f.normal,
                        c.menu.text,
                        DT_LEFT,
                    );
                    let subtitle = if slot == 0 {
                        format!("Principal  ·  {}", e.origin)
                    } else {
                        e.origin.clone()
                    };
                    label(
                        dc,
                        area(x, middle, r.right - p(3), r.bottom - p(1)),
                        &subtitle,
                        f.small,
                        if slot == 0 { color } else { c.muted },
                        DT_LEFT,
                    );
                }
            }
            _ => {
                let (bg, edge) = c.control(hot, pressed);
                let (title, fg) = match id {
                    IDOK if !disabled => {
                        let fill = if pressed || hot { c.muted } else { c.menu.text };
                        shape(dc, r, fill, fill, p(10));
                        ("Aplicar", c.background)
                    }
                    IDOK | IDCANCEL => {
                        shape(dc, r, bg, edge, p(10));
                        (if id == IDOK { "Aplicar" } else { "Cancelar" }, text)
                    }
                    _ => {
                        if hot || pressed {
                            shape(dc, r, c.hover, c.hover, p(10));
                        }
                        ("Limpar", text)
                    }
                };
                label(dc, r, title, f.normal, fg, DT_CENTER);
            }
        }
        if focused && matches!(id, GROUPS | ITEMS | UNITS) {
            unsafe {
                DrawFocusRect(dc, &r);
            }
        }
    }
}
