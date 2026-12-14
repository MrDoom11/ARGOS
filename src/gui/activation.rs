//! Same ranges for the quick menu and Windows high-contrast trackbars.
use super::*;
use board::DropdownSettings;
use windows_sys::Win32::UI::Controls::{
    ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TBM_SETPOS, TBM_SETRANGEMAX,
    TBM_SETRANGEMIN,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Track {
    Opacity,
    Width,
    Dwell,
}

impl Track {
    pub fn limits(self) -> (u8, u8) {
        match self {
            Self::Opacity => (0, 100),
            Self::Width => (DropdownSettings::MIN_WIDTH, 100),
            Self::Dwell => (
                0,
                (DropdownSettings::MAX_DWELL_MS / DropdownSettings::DWELL_STEP_MS) as u8,
            ),
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Opacity => "Opacidade do fundo",
            Self::Width => "Largura da faixa",
            Self::Dwell => "Tempo para abrir",
        }
    }
    pub fn icon(self) -> Icon {
        match self {
            Self::Opacity => Icon::Opacity,
            Self::Width => Icon::Width,
            Self::Dwell => Icon::History,
        }
    }
    pub fn label(self, value: u8) -> String {
        match self {
            Self::Dwell => match u16::from(value) * DropdownSettings::DWELL_STEP_MS {
                0 => "Imediato".into(),
                1000 => "1 s".into(),
                ms => format!("{ms} ms"),
            },
            _ => format!("{value}%"),
        }
    }
    pub fn current(self, app: &Window) -> u8 {
        match self {
            Self::Opacity => app.board.appearance.opacity,
            Self::Width => app.board.dropdown.width,
            Self::Dwell => (app.board.dropdown.dwell_ms / DropdownSettings::DWELL_STEP_MS) as u8,
        }
    }
    pub fn value_at(self, rect: RECT, x: i32) -> u8 {
        let (min, max) = self.limits();
        let length = (width(rect) - 16).max(1);
        let offset = (x - rect.left - 8).clamp(0, length);
        min + ((offset * i32::from(max - min) + length / 2) / length) as u8
    }
    pub fn thumb(self, rect: RECT, value: u8) -> i32 {
        let (min, max) = self.limits();
        let steps = i32::from(max - min);
        rect.left
            + 8
            + ((width(rect) - 16).max(1) * i32::from(value.clamp(min, max) - min) + steps / 2)
                / steps
    }
    pub fn commit(
        self,
        owner: HWND,
        state: &RefCell<Window>,
        value: u8,
        displays: &[dropdown::Display],
    ) {
        let (min, max) = self.limits();
        let value = value.clamp(min, max);
        if self.current(&state.borrow()) == value {
            return;
        }
        if self == Self::Opacity {
            apply_option(
                owner,
                state,
                OPACITY_FIRST + usize::from(value),
                None,
                &[],
                displays,
            );
            return;
        }
        let (mut width, mut dwell) = {
            let app = state.borrow();
            (Self::Width.current(&app), Self::Dwell.current(&app))
        };
        if self == Self::Width {
            width = value;
        } else {
            dwell = value;
        }
        save(owner, state, width, dwell, displays);
    }
}

fn save(
    owner: HWND,
    state: &RefCell<Window>,
    width: u8,
    dwell: u8,
    displays: &[dropdown::Display],
) {
    let moved = state.borrow().board.dropdown.width != width;
    change_dropdown(state, |config| {
        config.width = width;
        config.dwell_ms = u16::from(dwell) * DropdownSettings::DWELL_STEP_MS;
    });
    if moved {
        dropdown_mode::sync(owner, state);
        preview_chosen_display(owner, state, displays);
    }
}

// Only used by the classic menu, including Windows high contrast.
const TBM_GETPOS: u32 = WM_USER; // CommCtrl.h, omitted by windows-sys.
const TRACKS: [Track; 2] = [Track::Width, Track::Dwell];
const SLIDER: i32 = 110;
const LABEL: i32 = 120;
pub(super) fn edit(owner: HWND, state: &RefCell<Window>, displays: &[dropdown::Display]) {
    let init = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_BAR_CLASSES,
    };
    if unsafe { InitCommonControlsEx(&init) } == 0 {
        return;
    }
    let mut tpl = dialog::Template::new("Faixa de ativação", [234, 118]);
    let mut values = TRACKS.map(|track| track.current(&state.borrow()));
    for i in 0..2u16 {
        let y = 8 + 40 * i;
        tpl.add_control(0x0082, LABEL as u16 + i, 0, [10, y, 214, 12], "");
        tpl.trackbar(SLIDER as u16 + i, [9, y + 13, 216, 22]);
    }
    for (id, x, label) in [(IDOK, 109, "Aplicar"), (IDCANCEL, 169, "Cancelar")] {
        let style = if id == IDOK {
            BS_DEFPUSHBUTTON
        } else {
            BS_PUSHBUTTON
        };
        tpl.add_control(
            0x0080,
            id as u16,
            WS_TABSTOP | style as u32,
            [x, 92, 55, 16],
            label,
        );
    }
    if tpl.show(owner, Some(proc), (&raw mut values) as LPARAM) == 1 {
        save(owner, state, values[0], values[1], displays);
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, dialog::DIALOG_USER, lp);
        }
        let data = GetWindowLongPtrW(hwnd, dialog::DIALOG_USER) as *mut [u8; 2];
        if data.is_null() {
            return 0;
        }
        if msg == WM_INITDIALOG
            || msg == WM_HSCROLL
            || msg == WM_COMMAND && wp as u16 == IDOK as u16
        {
            for (i, track) in TRACKS.into_iter().enumerate() {
                let ctl = GetDlgItem(hwnd, SLIDER + i as i32);
                let (lo, hi) = track.limits();
                if msg == WM_INITDIALOG {
                    SendMessageW(ctl, TBM_SETRANGEMIN, 0, lo as isize);
                    SendMessageW(ctl, TBM_SETRANGEMAX, 0, hi as isize);
                    SendMessageW(ctl, TBM_SETPOS, 1, (*data)[i] as isize);
                }
                let value = (SendMessageW(ctl, TBM_GETPOS, 0, 0) as u8).clamp(lo, hi);
                (*data)[i] = value;
                let text = format!("{}   ·   {}", track.title(), track.label(value));
                SetDlgItemTextW(hwnd, LABEL + i as i32, wide(&text).as_ptr());
            }
            if msg == WM_COMMAND {
                EndDialog(hwnd, 1);
            }
            return 1;
        }
        if msg == WM_CLOSE || msg == WM_COMMAND && wp as u16 == IDCANCEL as u16 {
            EndDialog(hwnd, 0);
            return 1;
        }
        0
    }
}
