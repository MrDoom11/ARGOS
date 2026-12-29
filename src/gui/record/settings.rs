use super::*;
use dialog::{DIALOG_USER, DialogStyle, Template};
const FOLDER: i32 = 101;
const SELECT: i32 = 102;
const INTERVAL: i32 = 103;
const SOURCE: i32 = 104;
const LIMIT: i32 = 105;
const HELP: i32 = 106;

#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub(super) struct Settings {
    pub path: Option<PathBuf>,
    pub sensors_only: bool,
    pub details: bool,
    pub limit_minutes: u16,
}
impl Settings {
    pub fn encode(&self, hotkey: &str) -> String {
        let folder = self
            .path
            .as_ref()
            .and_then(|p| p.to_str())
            .unwrap_or_default();
        format!(
            "{hotkey}\n{}\n{}\n{folder}\n{}\n",
            self.sensors_only, self.limit_minutes, self.details
        )
    }
    pub fn decode<'a>(mut lines: impl Iterator<Item = &'a str>) -> Self {
        Self {
            sensors_only: lines.next() == Some("true"),
            limit_minutes: lines
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or_default(),
            path: lines.next().map(PathBuf::from).filter(|p| p.is_absolute()),
            details: lines.next() == Some("true"),
        }
    }
}
struct Form {
    initial: Settings,
    ms: u32,
    result: RefCell<Option<(Settings, u32)>>,
    style: Option<DialogStyle>,
}

pub(super) fn choose(
    owner: HWND,
    theme: Theme,
    initial: Settings,
    ms: u32,
) -> Option<(Settings, u32)> {
    let style = DialogStyle::new(theme);
    let mut t = Template::new("Configurações de log", [346, 212]);
    let button = |default: bool| {
        WS_TABSTOP
            | if style.is_some() {
                BS_OWNERDRAW
            } else if default {
                BS_DEFPUSHBUTTON
            } else {
                BS_PUSHBUTTON
            } as u32
    };
    let edit = WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32;
    let combo = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
    t.add_control(
        0x82,
        0xffff,
        0,
        [12, 10, 320, 12],
        "Pasta das sessões · deixe em branco para usar a pasta padrão",
    );
    t.add_control(0x81, FOLDER as u16, edit, [12, 25, 267, 15], "");
    t.add_control(
        0x80,
        SELECT as u16,
        button(false),
        [284, 24, 50, 17],
        "Escolher…",
    );
    t.add_control(0x82, 0xffff, 0, [12, 52, 205, 12], "Dados incluídos");
    t.add_control(0x85, SOURCE as u16, combo, [12, 66, 199, 65], "");
    t.add_control(0x82, 0xffff, 0, [220, 52, 114, 12], "Intervalo do painel");
    t.add_control(0x85, INTERVAL as u16, combo, [220, 66, 114, 76], "");
    t.add_control(
        0x82,
        0xffff,
        0,
        [12, 92, 320, 12],
        "Use Sensores (F2) para ajustar as métricas coletadas pelo painel.",
    );
    t.add_control(
        0x82,
        0xffff,
        0,
        [12, 112, 320, 12],
        "Encerrar após quantos minutos?  0 mantém o controle manual.",
    );
    t.add_control(
        0x81,
        LIMIT as u16,
        edit | ES_NUMBER as u32,
        [12, 127, 55, 15],
        "",
    );
    t.add_control(
        0x82,
        0xffff,
        0,
        [75, 129, 259, 13],
        "Os arquivos permanecem até você removê-los.",
    );
    t.add_control(
        0x82,
        HELP as u16,
        0,
        [12, 150, 322, 26],
        "Os detalhes incluem caminhos e nomes de opções reconhecidas, sem os valores dos argumentos. Revise os arquivos antes de compartilhar.",
    );
    t.add_control(
        0x80,
        IDOK as u16,
        button(true),
        [213, 184, 58, 17],
        "Aplicar",
    );
    t.add_control(
        0x80,
        IDCANCEL as u16,
        button(false),
        [276, 184, 58, 17],
        "Cancelar",
    );
    let form = Form {
        initial,
        ms,
        result: RefCell::new(None),
        style,
    };
    t.show(owner, Some(proc), (&raw const form) as LPARAM);
    form.result.into_inner()
}

fn browse(hwnd: HWND) -> windows::core::Result<String> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::{
        FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    };
    unsafe {
        let picker: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        picker.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT)?;
        picker.Show(Some(windows::Win32::Foundation::HWND(hwnd)))?;
        let text = picker.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let value = text.to_string();
        CoTaskMemFree(Some(text.as_ptr().cast()));
        Ok(value?)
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
        let set = |id, s: &str| {
            SetDlgItemTextW(hwnd, id, wide(s).as_ptr());
        };
        let get = |id| {
            let mut data = vec![0u16; 8192];
            let n = GetDlgItemTextW(hwnd, id, data.as_mut_ptr(), data.len() as i32);
            String::from_utf16_lossy(&data[..n as usize])
        };
        match (msg, i32::from(wp as u16)) {
            (WM_INITDIALOG, _) => {
                if let Some(style) = &f.style {
                    style.apply(hwnd, IDOK, &[SELECT, IDOK, IDCANCEL]);
                }
                SendDlgItemMessageW(
                    hwnd,
                    FOLDER,
                    windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT,
                    8191,
                    0,
                );
                if let Some(path) = &f.initial.path {
                    set(FOLDER, &path.to_string_lossy());
                }
                set(LIMIT, &f.initial.limit_minutes.to_string());
                for s in [
                    "Sensores e processos",
                    "Apenas sensores",
                    "Sensores e processos + detalhes",
                ] {
                    SendDlgItemMessageW(hwnd, SOURCE, CB_ADDSTRING, 0, wide(s).as_ptr() as LPARAM);
                }
                SendDlgItemMessageW(
                    hwnd,
                    SOURCE,
                    CB_SETCURSEL,
                    if f.initial.sensors_only {
                        1
                    } else if f.initial.details {
                        2
                    } else {
                        0
                    },
                    0,
                );
                for (i, ms) in GUI_INTERVALS_MS.iter().enumerate() {
                    SendDlgItemMessageW(
                        hwnd,
                        INTERVAL,
                        CB_ADDSTRING,
                        0,
                        wide(&format!("{ms} ms")).as_ptr() as LPARAM,
                    );
                    if *ms == f.ms {
                        SendDlgItemMessageW(hwnd, INTERVAL, CB_SETCURSEL, i, 0);
                    }
                }
                1
            }
            (WM_COMMAND, SELECT) => {
                if let Ok(folder) = browse(hwnd) {
                    set(FOLDER, &folder);
                }
                1
            }
            (WM_COMMAND, IDOK) => {
                let path = get(FOLDER);
                let path = path.trim().trim_matches('"');
                let path = (!path.is_empty()).then(|| PathBuf::from(path));
                if path
                    .as_ref()
                    .is_some_and(|p| !p.is_absolute() || p.is_file())
                {
                    set(
                        HELP,
                        "Escolha uma pasta com caminho completo ou deixe o campo vazio.",
                    );
                    return 1;
                }
                let Ok(limit_minutes) = get(LIMIT).parse::<u16>() else {
                    set(HELP, "Informe um limite de 0 a 65535 minutos.");
                    return 1;
                };
                let source = SendDlgItemMessageW(hwnd, SOURCE, CB_GETCURSEL, 0, 0);
                let sensors_only = source == 1;
                let i = SendDlgItemMessageW(hwnd, INTERVAL, CB_GETCURSEL, 0, 0) as usize;
                let ms = GUI_INTERVALS_MS.get(i).copied().unwrap_or(f.ms);
                *f.result.borrow_mut() = Some((
                    Settings {
                        path,
                        sensors_only,
                        details: source == 2,
                        limit_minutes,
                    },
                    ms,
                ));
                EndDialog(hwnd, 1);
                1
            }
            (WM_CLOSE, _) | (WM_COMMAND, IDCANCEL) => {
                EndDialog(hwnd, 0);
                1
            }
            _ => f
                .style
                .as_ref()
                .map_or(0, |s| s.paint(msg, wp, lp, Some(HELP))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_round_trip_independently_of_hotkey() {
        let s = Settings {
            path: Some(r"C:\Dados e sessões\log".into()),
            sensors_only: true,
            details: false,
            limit_minutes: 120,
        };
        for key in ["", "6,121"] {
            let text = s.encode(key);
            assert_eq!(Settings::decode(text.lines().skip(1)), s);
        }
        assert_eq!(
            Settings::decode("false\n-1\nrelative".lines()),
            Settings::default()
        );
    }
}
