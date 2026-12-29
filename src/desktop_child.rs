use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Security::{
    DuplicateTokenEx, SecurityImpersonation, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
    TokenPrimary,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessWithTokenW, GetCurrentProcess,
    OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

use crate::instance;

// The update worker and desktop integrations need the ordinary user token,
// even when the monitoring UI has been opened as administrator.
pub(crate) fn spawn(command: &mut Command) -> io::Result<OwnedHandle> {
    let elevated = instance::process_is_elevated(unsafe { GetCurrentProcess() })
        .ok_or_else(|| io::Error::other("Não foi possível verificar as permissões do ARGOS."))?;
    if !elevated {
        return command.spawn().map(OwnedHandle::from);
    }

    let (program, directory) = paths(command)?;
    let program = wide_string(program.as_os_str())?;
    let directory = wide_string(directory.as_os_str())?;
    let mut arguments =
        command_line(std::iter::once(command.get_program()).chain(command.get_args()))?;
    arguments.push(0);
    let token = desktop_token()?;
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    let started = unsafe {
        CreateProcessWithTokenW(
            token.as_raw_handle(),
            // The interactive user's profile is already loaded by Explorer.
            0,
            program.as_ptr(),
            arguments.as_mut_ptr(),
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            null(),
            directory.as_ptr(),
            &startup,
            &mut process,
        )
    };
    if started == 0 {
        return Err(io::Error::last_os_error());
    }
    let _thread = unsafe { OwnedHandle::from_raw_handle(process.hThread) };
    Ok(unsafe { OwnedHandle::from_raw_handle(process.hProcess) })
}

fn shell_token(access: u32) -> io::Result<OwnedHandle> {
    let window = unsafe { GetShellWindow() };
    let mut pid = 0;
    if window.is_null() || unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0 {
        return Err(io::Error::other(
            "Área de trabalho do Windows indisponível.",
        ));
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut token = null_mut();
    let opened =
        unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY | access, &mut token) };
    if opened == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    if !instance::token_is_ordinary_user(token.as_raw_handle()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "A área de trabalho precisa estar aberta com as permissões normais da mesma conta.",
        ));
    }
    Ok(token)
}

fn desktop_token() -> io::Result<OwnedHandle> {
    let token = shell_token(TOKEN_DUPLICATE)?;
    let mut primary = null_mut();
    let duplicated = unsafe {
        DuplicateTokenEx(
            token.as_raw_handle(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        )
    };
    if duplicated == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(primary) })
}

fn paths(command: &Command) -> io::Result<(&Path, &Path)> {
    let program = Path::new(command.get_program());
    let directory = command.get_current_dir().or_else(|| program.parent());
    let Some(directory) = directory.filter(|directory| directory.is_absolute()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Pasta da operação inválida.",
        ));
    };
    if !program.is_absolute() || command.get_envs().next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Comando da operação inválido.",
        ));
    }
    Ok((program, directory))
}

fn command_line<'a>(args: impl Iterator<Item = &'a OsStr>) -> io::Result<Vec<u16>> {
    let mut result = Vec::new();
    for argument in args {
        if !result.is_empty() {
            result.push(b' ' as u16);
        }
        append_argument(&mut result, argument)?;
    }
    Ok(result)
}

enum DesktopTarget<'a> {
    Link(&'static str),
    Folder(&'a Path),
    Update {
        program: &'a Path,
        parameters: &'a [u16],
        directory: &'a Path,
    },
}

pub(crate) fn open_link(
    url: &'static str,
    direct: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    open_target(DesktopTarget::Link(url), || direct(url))
}

pub(crate) fn open_folder(
    folder: &Path,
    direct: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(io::Error::other("Pasta de logs indisponível."));
    }
    open_target(DesktopTarget::Folder(folder), direct)
}

fn open_target(
    target: DesktopTarget<'_>,
    direct: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    open_link_with(
        instance::process_is_elevated(unsafe { GetCurrentProcess() }),
        direct,
        || {
            verify_desktop_account()?;
            run_on_desktop(target)
        },
    )
}

fn open_link_with(
    elevated: Option<bool>,
    direct: impl FnOnce() -> io::Result<()>,
    explorer: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    match elevated {
        // Never pass admin privileges to a browser or start a second ARGOS for a URL.
        Some(true) => explorer(),
        Some(false) => match direct() {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => explorer(),
            result => result,
        },
        None => Err(io::Error::other(
            "Não foi possível verificar as permissões do ARGOS.",
        )),
    }
}

pub(crate) fn start_update(command: &mut Command) -> io::Result<()> {
    match instance::process_is_elevated(unsafe { GetCurrentProcess() }) {
        Some(false) => return command.spawn().map(drop),
        None => {
            return Err(io::Error::other(
                "Não foi possível verificar as permissões do ARGOS.",
            ));
        }
        Some(true) => {}
    }
    verify_desktop_account()?;
    let (program, directory) = paths(command)?;
    let parameters = command_line(command.get_args())?;
    let target = DesktopTarget::Update {
        program,
        parameters: &parameters,
        directory,
    };
    run_on_desktop(target).or_else(|shell_error| {
        // The alternative launch independently checks the desktop account.
        spawn(command).map(drop).map_err(|error| io::Error::new(error.kind(), format!(
            "O Explorer não abriu o atualizador ({shell_error}). Falha na abertura alternativa. {error}"
        )))
    })
}

fn verify_desktop_account() -> io::Result<()> {
    shell_token(0).map(drop).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("Falha ao verificar a conta da área de trabalho. {e}"),
        )
    })
}

fn run_on_desktop(target: DesktopTarget<'_>) -> io::Result<()> {
    // COM may pump window messages. Keep those calls off the borrowed UI state.
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("argos-desktop-launch".into())
            .spawn_scoped(scope, || execute_from_desktop(target))?
            .join()
            .map_err(|_| io::Error::other("A abertura pelo Explorer foi interrompida."))
    })?;
    result.map_err(|error| io::Error::other(format!("O Explorer recusou a abertura. {error}")))
}

fn execute_from_desktop(target: DesktopTarget<'_>) -> windows::core::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
        SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
    };
    use windows::core::{BSTR, Interface};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let path = |p: &Path| BSTR::from_wide(&p.as_os_str().encode_wide().collect::<Vec<_>>());
    // Use the existing desktop view's Application. Creating a new Shell.Application
    // in this process would keep the panel's administrator privileges.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let _apartment = Apartment;
        let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let empty = VARIANT::default();
        let mut hwnd = 0;
        let desktop = shell.FindWindowSW(
            &VARIANT::from(0i32),
            &empty,
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        )?;
        let services: IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = background.cast()?;
        let app: IShellDispatch2 = folder.Application()?.cast()?;
        let verb = VARIANT::from("open");
        match target {
            // Let Explorer open the HTTPS link or local log folder as a single
            // target, with no command line or working directory.
            DesktopTarget::Link(url) => app.ShellExecute(
                &BSTR::from(url),
                &empty,
                &empty,
                &verb,
                &VARIANT::from(SW_SHOWNORMAL),
            ),
            DesktopTarget::Folder(directory) => app.ShellExecute(
                &path(directory),
                &empty,
                &empty,
                &verb,
                &VARIANT::from(SW_SHOWNORMAL),
            ),
            DesktopTarget::Update {
                program,
                parameters,
                directory,
            } => app.ShellExecute(
                &path(program),
                &BSTR::from_wide(parameters).into(),
                &path(directory).into(),
                &verb,
                &VARIANT::from(SW_HIDE),
            ),
        }
    }
}

fn wide_string(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut units = value.encode_wide().collect::<Vec<_>>();
    if units.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Texto de comando inválido.",
        ));
    }
    units.push(0);
    Ok(units)
}

fn append_argument(command: &mut Vec<u16>, value: &OsStr) -> io::Result<()> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    command.push(QUOTE);
    let mut backslashes = 0;
    for unit in value.encode_wide() {
        match unit {
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Argumento inválido.",
                ));
            }
            BACKSLASH => backslashes += 1,
            _ => {
                let escaped = if unit == QUOTE {
                    2 * backslashes + 1
                } else {
                    backslashes
                };
                command.extend(std::iter::repeat_n(BACKSLASH, escaped));
                backslashes = 0;
                command.push(unit);
            }
        }
    }
    command.extend(std::iter::repeat_n(BACKSLASH, 2 * backslashes));
    command.push(QUOTE);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{LocalFree, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;

    #[test]
    fn elevated_links_only_use_the_interactive_desktop() {
        let forbidden = || panic!("an elevated panel must not open the browser directly");
        let mut calls = 0;
        open_link_with(Some(true), forbidden, || {
            calls += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
        let denied = || Err(io::Error::from_raw_os_error(5));
        assert_eq!(
            open_link_with(Some(true), forbidden, denied)
                .unwrap_err()
                .raw_os_error(),
            Some(5)
        );
        assert!(open_link_with(None, forbidden, forbidden).is_err());
    }

    #[test]
    fn ordinary_links_retry_access_denied_once_and_do_not_open_two_tabs() {
        let unexpected = || panic!("unexpected second launch");
        open_link_with(Some(false), || Ok(()), unexpected).unwrap();
        let mut calls = 0;
        open_link_with(
            Some(false),
            || Err(io::Error::from_raw_os_error(5)),
            || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
        let missing = || Err(io::Error::from_raw_os_error(1155));
        assert_eq!(
            open_link_with(Some(false), missing, unexpected)
                .unwrap_err()
                .raw_os_error(),
            Some(1155)
        );
    }

    #[test]
    fn child_starts_with_ordinary_permissions() {
        let path = std::env::current_exe().unwrap();
        let worker = spawn(
            Command::new(path)
                .arg("--exact")
                .arg("--ignored")
                .arg("desktop_child::tests::worker_token_is_ordinary"),
        )
        .unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(worker.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0
        );
        let mut exit = u32::MAX;
        assert_ne!(
            unsafe { GetExitCodeProcess(worker.as_raw_handle(), &mut exit) },
            0
        );
        assert_eq!(exit, 0);
    }

    #[test]
    #[ignore = "launched explicitly by child_starts_with_ordinary_permissions"]
    fn worker_token_is_ordinary() {
        assert_eq!(
            instance::process_is_elevated(unsafe { GetCurrentProcess() }),
            Some(false)
        );
    }

    #[test]
    fn child_command_line_preserves_paths_and_arguments() {
        use std::os::windows::ffi::OsStringExt;
        let expected = [
            r"C:\ARGOS do usuário\argos.exe",
            "",
            "um argumento com espaços",
            r#"aspas" e \ no argumento"#,
            r"C:\pasta\",
        ];
        let mut command = command_line(expected.iter().map(OsStr::new)).unwrap();
        command.push(0);
        let mut count = 0;
        let parsed = unsafe { CommandLineToArgvW(command.as_ptr(), &mut count) };
        assert!(!parsed.is_null());
        let arguments = unsafe { std::slice::from_raw_parts(parsed, count as usize) };
        let arguments = arguments
            .iter()
            .map(|&argument| {
                let len = (0..)
                    .take_while(|&index| unsafe { *argument.add(index) } != 0)
                    .count();
                std::ffi::OsString::from_wide(unsafe { std::slice::from_raw_parts(argument, len) })
            })
            .collect::<Vec<_>>();
        unsafe { LocalFree(parsed.cast()) };
        assert_eq!(arguments, expected.map(std::ffi::OsString::from));
    }
}
