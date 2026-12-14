use super::dialog::{DIALOG_USER, DialogStyle, Template};
use super::*;
use windows_sys::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;

const NAME: i32 = 101;
const DEFAULT: i32 = 102;

struct Editor {
    style: Option<DialogStyle>,
    original: String,
    name: RefCell<String>,
}

pub(super) fn choose(owner: HWND, state: &RefCell<Window>, id: usize) {
    let editor = {
        let app = state.borrow();
        let Some(snapshot) = &app.snapshot else {
            return;
        };
        let Some((metric, device)) = app.chart_metric(snapshot, id, &snapshot.gpu_selections)
        else {
            return;
        };
        let original = device.map_or_else(
            || metric.name.to_owned(),
            |d| format!("{d} · {}", metric.name),
        );
        Editor {
            style: DialogStyle::new(app.board.appearance.theme),
            name: RefCell::new(app.board.alias(id).unwrap_or_default().to_owned()),
            original,
        }
    };
    let mut tpl = Template::new("Renomear sensor", [270, 105]);
    tpl.add_control(
        0x0082,
        u16::MAX,
        0,
        [10, 8, 250, 20],
        &editor.original.replace('&', "&&"),
    );
    tpl.add_control(
        0x0081,
        NAME as u16,
        WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32,
        [10, 30, 250, 16],
        "",
    );
    tpl.add_control(
        0x0082,
        u16::MAX,
        0,
        [10, 51, 250, 17],
        "Até 48 caracteres. Deixe em branco para usar o nome original.",
    );
    for (id, x, label) in [
        (DEFAULT, 10, "Padrão"),
        (IDOK, 144, "Aplicar"),
        (IDCANCEL, 206, "Cancelar"),
    ] {
        let style = if editor.style.is_some() {
            BS_OWNERDRAW
        } else if id == IDOK {
            BS_DEFPUSHBUTTON
        } else {
            BS_PUSHBUTTON
        };
        tpl.add_control(
            0x0080,
            id as u16,
            WS_TABSTOP | style as u32,
            [x, 77, 54, 16],
            label,
        );
    }
    if tpl.show(owner, Some(proc), (&raw const editor) as LPARAM) == 1 {
        let name = editor.name.into_inner();
        edit_board(owner, state, |app| app.board.set_alias(id, &name));
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, DIALOG_USER, lp);
        }
        let Some(editor) = (GetWindowLongPtrW(hwnd, DIALOG_USER) as *const Editor).as_ref() else {
            return 0;
        };
        match (msg, wp as u16 as i32) {
            (WM_INITDIALOG, _) => {
                if let Some(style) = &editor.style {
                    style.apply(hwnd, IDOK, &[DEFAULT, IDOK, IDCANCEL]);
                }
                let edit = GetDlgItem(hwnd, NAME);
                SendMessageW(edit, EM_SETLIMITTEXT, board::MAX_ALIAS, 0);
                SetWindowTextW(edit, wide(&editor.name.borrow()).as_ptr());
                SetFocus(edit);
                SendMessageW(edit, EM_SETSEL, 0, -1);
                0
            }
            (WM_COMMAND, DEFAULT) => {
                SetDlgItemTextW(hwnd, NAME, w!(""));
                SetFocus(GetDlgItem(hwnd, NAME));
                1
            }
            (WM_COMMAND, IDOK) => {
                let mut text = [0u16; board::MAX_ALIAS + 1];
                let n = GetDlgItemTextW(hwnd, NAME, text.as_mut_ptr(), text.len() as i32);
                *editor.name.borrow_mut() = String::from_utf16_lossy(&text[..n as usize]);
                EndDialog(hwnd, 1);
                1
            }
            (WM_COMMAND, IDCANCEL) | (WM_CLOSE, _) => {
                EndDialog(hwnd, 0);
                1
            }
            _ => editor
                .style
                .as_ref()
                .map_or(0, |style| style.paint(msg, wp, lp, None)),
        }
    }
}
