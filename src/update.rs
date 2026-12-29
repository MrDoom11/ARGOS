mod apply;
mod release;

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use semver::Version;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
};
use windows_sys::w;

pub(crate) const RELEASES_URL: &str = "https://github.com/MrDoom11/ARGOS/releases";
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

const INSTALL_KEY: *const u16 = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{618CF44B-59D7-424F-89F7-6B2714DF1BD8}_is1"
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Source {
    #[default]
    Direct,
    Portable,
    PortableExact,
}

enum Mode {
    Installed(PathBuf),
    Portable,
}

struct Staged {
    directory: PathBuf,
    version: Version,
}

type CheckResult = Result<Option<Staged>, String>;

enum Phase {
    Idle,
    Checking {
        result: Receiver<CheckResult>,
        manual: bool,
    },
    Ready(Staged),
}

pub(crate) enum Status<'a> {
    Idle,
    Checking,
    Ready(&'a Version, bool),
}

pub(crate) enum CheckNotice {
    Ready(Version),
    Current,
    Failed(String),
}

pub(crate) struct Updater {
    mode: Option<Mode>,
    phase: Phase,
    next_check: Option<Instant>,
    scheduled: bool,
}

impl Updater {
    pub(crate) fn new(source: Source) -> Self {
        let mode = match source {
            Source::Portable | Source::PortableExact => Some(Mode::Portable),
            Source::Direct => registered_install_directory()
                .filter(|dir| {
                    std::env::current_exe()
                        .is_ok_and(|exe| same_installation(&exe, &dir.join("argos.exe")))
                })
                .map(Mode::Installed),
        };
        Self {
            mode,
            phase: Phase::Idle,
            next_check: None,
            scheduled: false,
        }
    }

    pub(crate) fn status(&self) -> Status<'_> {
        match &self.phase {
            Phase::Idle => Status::Idle,
            Phase::Checking { .. } => Status::Checking,
            Phase::Ready(update) => Status::Ready(&update.version, self.scheduled),
        }
    }

    pub(crate) fn installed_directory(&self) -> Option<&Path> {
        match &self.mode {
            Some(Mode::Installed(directory)) => Some(directory),
            _ => None,
        }
    }

    pub(crate) fn automatic_check_due(&self, now: Instant) -> bool {
        matches!(self.phase, Phase::Idle) && self.next_check.is_some_and(|due| now >= due)
    }

    pub(crate) fn check(&mut self, manual: bool, now: Instant) -> Result<(), String> {
        self.check_with(manual, now, |sender| {
            std::thread::Builder::new()
                .name("argos-update-check".into())
                .spawn(move || {
                    let _ = sender.send(check_and_stage());
                })
                .map_err(|error| format!("Não foi possível iniciar a verificação. {error}"))?;
            Ok(())
        })
    }

    fn check_with(
        &mut self,
        manual: bool,
        now: Instant,
        start: impl FnOnce(mpsc::Sender<CheckResult>) -> Result<(), String>,
    ) -> Result<(), String> {
        if self.mode.is_none() {
            return Err("Abra o ARGOS pelo instalador ou pelo menu Iniciar para atualizar.".into());
        }
        if let Phase::Checking { manual: notify, .. } = &mut self.phase {
            *notify |= manual;
            return Ok(());
        }
        if matches!(self.phase, Phase::Ready(_)) {
            return Ok(());
        }
        // Count manual checks too, and avoid retrying on every UI tick if spawning fails.
        self.next_check = Some(now + CHECK_INTERVAL);
        let (sender, result) = mpsc::channel();
        start(sender)?;
        self.phase = Phase::Checking { result, manual };
        Ok(())
    }

    pub(crate) fn poll(&mut self) -> Option<CheckNotice> {
        let Phase::Checking { result, manual } = &self.phase else {
            return None;
        };
        let update = match result.try_recv() {
            Ok(update) => update,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("A verificação foi interrompida.".into()),
        };
        let manual = *manual;
        self.phase = Phase::Idle;
        match update {
            Ok(Some(update)) => {
                let notice = CheckNotice::Ready(update.version.clone());
                self.phase = Phase::Ready(update);
                Some(notice)
            }
            Ok(None) => manual.then_some(CheckNotice::Current),
            Err(error) => manual.then_some(CheckNotice::Failed(error)),
        }
    }

    #[cfg(test)]
    pub(crate) fn complete_check_for_test(
        &mut self,
        manual: bool,
        outcome: Result<Option<Version>, String>,
    ) {
        self.check_with(manual, Instant::now(), |sender| {
            sender
                .send(outcome.map(|version| {
                    version.map(|version| Staged {
                        directory: PathBuf::new(),
                        version,
                    })
                }))
                .unwrap();
            Ok(())
        })
        .unwrap();
    }

    pub(crate) fn schedule(&mut self, enabled: bool) {
        self.scheduled = enabled && matches!(self.phase, Phase::Ready(_));
    }

    pub(crate) fn apply(&mut self, restart: bool) -> Result<bool, String> {
        if !restart && !self.scheduled {
            return Ok(false);
        }
        let (Phase::Ready(update), Some(mode)) = (&self.phase, &self.mode) else {
            return Ok(false);
        };
        let installed = match mode {
            Mode::Installed(directory) => Some(directory.as_path()),
            Mode::Portable => None,
        };
        apply::spawn(&update.directory, installed, restart)?;
        self.phase = Phase::Idle;
        self.scheduled = false;
        Ok(true)
    }
}

pub(crate) fn launch_cached(source: Source) -> bool {
    if source != Source::Portable {
        return false;
    }
    apply::launch_cached(&current_version()).unwrap_or_else(|error| {
        record_error(&error);
        false
    })
}

pub(crate) fn cached_portable_version() -> Option<Version> {
    apply::cached_version(&current_version()).ok().flatten()
}

pub(crate) fn run_worker(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let result = apply::run(args);
    if let Err(error) = &result {
        record_error(error);
    } else if let Ok(root) = root() {
        let _ = fs::remove_file(root.join("last-update-error"));
    }
    result
}

pub(crate) fn last_error() -> Option<String> {
    let mut message = String::new();
    File::open(root().ok()?.join("last-update-error"))
        .ok()?
        .take(4096)
        .read_to_string(&mut message)
        .ok()?;
    (!message.is_empty()).then_some(message)
}

pub(crate) fn record_error(error: &str) {
    if let Ok(root) = root() {
        let _ = fs::write(root.join("last-update-error"), error);
    }
}

fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("versão Cargo válida")
}

fn check_and_stage() -> CheckResult {
    let Some(release) = release::discover(&current_version())? else {
        return Ok(None);
    };
    let root = root()?;
    fs::create_dir_all(&root).map_err(storage_error)?;
    let version_key = ring::digest::digest(
        &ring::digest::SHA256,
        release.version.to_string().as_bytes(),
    );
    let key = u64::from_be_bytes(version_key.as_ref()[..8].try_into().expect("oito bytes"));
    let mut directory = root.join(format!("job-{key}"));
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            if release::staged(&directory).is_ok_and(|staged| staged.same_artifact(&release)) {
                return Ok(Some(Staged {
                    directory,
                    version: release.version,
                }));
            }
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            directory = root.join(format!("job-{}-{nonce}", std::process::id()));
            fs::create_dir(&directory).map_err(storage_error)?;
        }
        Err(error) => return Err(storage_error(error)),
    }
    if let Err(error) = release::download(&release, &directory) {
        for name in [release::MANIFEST_NAME, release::INSTALLER_NAME] {
            let _ = fs::remove_file(directory.join(name));
        }
        let _ = fs::remove_dir(&directory);
        return Err(error);
    }
    Ok(Some(Staged {
        directory,
        version: release.version,
    }))
}

fn root() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("ARGOS").join("updates"))
        .ok_or_else(|| "A pasta LocalAppData do Windows está indisponível.".into())
}

fn registered_install_directory() -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    let mut size = (buffer.len() * size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            INSTALL_KEY,
            w!("InstallLocation"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 || size as usize > buffer.len() * size_of::<u16>() {
        return None;
    }
    let end = buffer.iter().position(|&unit| unit == 0)?;
    let path = PathBuf::from(OsString::from_wide(&buffer[..end]));
    path.is_absolute().then_some(path)
}

fn storage_error(error: std::io::Error) -> String {
    format!("Não foi possível preparar a atualização no perfil do Windows. {error}")
}

fn same_installation(first: &Path, second: &Path) -> bool {
    first
        .canonicalize()
        .ok()
        .zip(second.canonicalize().ok())
        .is_some_and(|(a, b)| a == b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hourly_checks_are_silent_until_an_update_is_ready() {
        let mut updater = Updater::new(Source::Portable);
        let start = Instant::now();
        let hour = Duration::from_secs(3600);
        for (n, outcome) in [Ok(None), Err("offline".into())].into_iter().enumerate() {
            let now = start + hour * n as u32;
            updater
                .check_with(false, now, |sender| {
                    sender.send(outcome).unwrap();
                    Ok(())
                })
                .unwrap();
            assert!(!updater.automatic_check_due(now + hour));
            assert!(updater.poll().is_none());
            assert!(!updater.automatic_check_due(now + hour - Duration::from_millis(1)));
            assert!(updater.automatic_check_due(now + hour));
        }

        let version = Version::new(1, 2, 3);
        updater.complete_check_for_test(false, Ok(Some(version.clone())));
        assert!(matches!(updater.poll(), Some(CheckNotice::Ready(v)) if v == version));
        assert!(updater.poll().is_none());
        assert!(!updater.automatic_check_due(start + hour * 24));
        updater.schedule(true);
        updater
            .check_with(false, start + hour * 24, |_| panic!("duplicate download"))
            .unwrap();
        assert!(matches!(updater.status(), Status::Ready(v, true) if v == &version));
    }

    #[test]
    fn manual_checks_share_the_worker_and_reset_the_deadline() {
        let mut updater = Updater::new(Source::PortableExact);
        let start = Instant::now();
        updater.complete_check_for_test(false, Ok(None));
        updater
            .check_with(true, start, |_| panic!("second worker"))
            .unwrap();
        assert!(matches!(updater.poll(), Some(CheckNotice::Current)));

        let manual = start + Duration::from_secs(300);
        updater.check_with(true, manual, |_| Ok(())).unwrap();
        assert!(matches!(updater.poll(), Some(CheckNotice::Failed(_))));
        assert!(!updater.automatic_check_due(start + CHECK_INTERVAL));
        assert!(updater.automatic_check_due(manual + CHECK_INTERVAL));
    }

    #[test]
    fn failed_worker_launch_waits_for_the_next_interval_and_direct_runs_stay_idle() {
        let mut updater = Updater::new(Source::Portable);
        let start = Instant::now();
        assert!(
            updater
                .check_with(false, start, |_| Err("failed".into()))
                .is_err()
        );
        assert!(!updater.automatic_check_due(start + Duration::from_secs(1)));
        assert!(updater.automatic_check_due(start + CHECK_INTERVAL));

        let mut direct = Updater::new(Source::Direct);
        assert!(
            direct
                .check_with(false, start, |_| panic!("unregistered"))
                .is_err()
        );
        assert!(!direct.automatic_check_due(start + CHECK_INTERVAL));
    }
}
