//! The `System.FilePath.Posix` and `System.Directory` behaviour the driver
//! relies on, on path strings.

use std::io::ErrorKind;
use std::io::Read;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

/// `System.FilePath.combine` (`</>`).
#[must_use]
pub fn combine(dir: &str, file: &str) -> String {
    if file.starts_with('/') || dir.is_empty() {
        return file.to_string();
    }
    if file.is_empty() {
        return dir.to_string();
    }
    if dir.ends_with('/') {
        format!("{dir}{file}")
    } else {
        format!("{dir}/{file}")
    }
}

/// `dropFileName`: everything up to and including the last separator, or `./`
/// when there is none.
#[must_use]
pub fn drop_file_name(path: &str) -> String {
    path.rfind('/')
        .map_or_else(|| "./".to_string(), |i| path[..=i].to_string())
}

/// `takeFileName`: everything after the last separator.
#[must_use]
pub fn take_file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `takeDirectory`: `dropFileName` without its trailing separators, unless
/// they are all there is.
#[must_use]
pub fn take_directory(path: &str) -> String {
    let dir = drop_file_name(path);
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        dir
    } else {
        trimmed.to_string()
    }
}

/// `doesFileExist`: something other than a directory is at `path`.
#[must_use]
pub fn does_file_exist(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| !m.is_dir())
}

/// The operating-system family whose conventions place the per-user
/// configuration files. `System.Directory` answers differently on each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserConfigurationPlatform {
    /// `$HOME` and `$XDG_CONFIG_HOME`, joined with `/`.
    UnixLike,
    /// `%APPDATA%` and `%XDG_CONFIG_HOME%`, joined with `\`.
    Windows,
}

impl UserConfigurationPlatform {
    /// The family this binary was built for.
    pub const CURRENT: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::UnixLike
    };

    const fn separator(self) -> char {
        match self {
            Self::UnixLike => '/',
            Self::Windows => '\\',
        }
    }

    /// `System.FilePath.isAbsolute` for this family. On Windows a path is
    /// absolute with a drive and a root (`C:\x`, `C:/x`) or as a UNC path.
    fn is_absolute_path(self, path: &str) -> bool {
        match self {
            Self::UnixLike => path.starts_with('/'),
            Self::Windows => {
                let mut chars = path.chars();
                match (chars.next(), chars.next(), chars.next()) {
                    (Some(drive), Some(':'), Some('\\' | '/')) => drive.is_ascii_alphabetic(),
                    (Some('\\'), Some('\\'), _) => true,
                    _ => false,
                }
            }
        }
    }

    fn join_directory_and_file_name(self, directory: &str, file_name: &str) -> String {
        let separator = self.separator();
        if directory.ends_with(separator) || directory.ends_with('/') {
            format!("{directory}{file_name}")
        } else {
            format!("{directory}{separator}{file_name}")
        }
    }
}

fn read_process_environment_variable(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// `getXdgDirectory XdgConfig`: `XDG_CONFIG_HOME` when it is absolute, else
/// `.config` in the home directory, or `%APPDATA%` on Windows.
#[must_use]
pub fn xdg_config_home() -> Option<String> {
    xdg_config_home_on_platform(
        UserConfigurationPlatform::CURRENT,
        &read_process_environment_variable,
    )
}

fn xdg_config_home_on_platform(
    platform: UserConfigurationPlatform,
    environment_variable: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    match environment_variable("XDG_CONFIG_HOME") {
        Some(directory) if platform.is_absolute_path(&directory) => Some(directory),
        _ => match platform {
            UserConfigurationPlatform::UnixLike => environment_variable("HOME")
                .map(|home| platform.join_directory_and_file_name(&home, ".config")),
            UserConfigurationPlatform::Windows => environment_variable("APPDATA"),
        },
    }
}

/// `getXdgDirectory XdgConfig file_name`.
#[must_use]
pub fn xdg_config_file(file_name: &str) -> Option<String> {
    xdg_config_file_on_platform(
        UserConfigurationPlatform::CURRENT,
        &read_process_environment_variable,
        file_name,
    )
}

fn xdg_config_file_on_platform(
    platform: UserConfigurationPlatform,
    environment_variable: &dyn Fn(&str) -> Option<String>,
    file_name: &str,
) -> Option<String> {
    xdg_config_home_on_platform(platform, environment_variable)
        .map(|directory| platform.join_directory_and_file_name(&directory, file_name))
}

/// `getAppUserDataDirectory application_name`: `$HOME/.application_name` on
/// Unix-like systems and `%APPDATA%\application_name` on Windows.
#[must_use]
pub fn app_user_data_directory(application_name: &str) -> Option<String> {
    app_user_data_directory_on_platform(
        UserConfigurationPlatform::CURRENT,
        &read_process_environment_variable,
        application_name,
    )
}

fn app_user_data_directory_on_platform(
    platform: UserConfigurationPlatform,
    environment_variable: &dyn Fn(&str) -> Option<String>,
    application_name: &str,
) -> Option<String> {
    match platform {
        UserConfigurationPlatform::UnixLike => environment_variable("HOME").map(|home| {
            platform.join_directory_and_file_name(&home, &format!(".{application_name}"))
        }),
        UserConfigurationPlatform::Windows => environment_variable("APPDATA")
            .map(|app_data| platform.join_directory_and_file_name(&app_data, application_name)),
    }
}

/// `normalize`: `canonicalizePath`, falling back to making the path absolute
/// and removing `.` / `..` lexically when it cannot be resolved.
#[must_use]
pub fn normalize(path: &str) -> String {
    normalize_path(Path::new(path))
        .to_string_lossy()
        .into_owned()
}

/// Normalize a filesystem identity without replacing invalid Unicode bytes.
#[must_use]
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(p) = std::fs::canonicalize(path) {
        return p;
    }
    let mut out = PathBuf::new();
    let joined = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `inputFile`: the bytes at `path`, or the text of the exception that opening
/// or reading `file` throws.
///
/// # Errors
///
/// When the file cannot be opened or read.
pub fn read_file(file: &str, path: impl AsRef<Path>) -> Result<Vec<u8>, String> {
    let mut handle = std::fs::File::open(path).map_err(|e| io_error_message(file, &e))?;
    let mut bytes = Vec::new();
    match handle.read_to_end(&mut bytes) {
        Ok(_) => Ok(bytes),
        // `openBinaryFile` refuses a directory, which `open(2)` accepts.
        Err(e) if e.kind() == ErrorKind::IsADirectory => Err(io_error_message(file, &e)),
        Err(e) => Err(read_error_message(file, &e)),
    }
}

/// `inputFile "-"`: the bytes on standard input, which its exceptions call
/// `<stdin>`.
///
/// # Errors
///
/// When standard input cannot be read. A descriptor that is only open for
/// writing is no error: Rust's library reads it as an empty file.
pub fn read_stdin() -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|e| read_error_message("<stdin>", &e))?;
    Ok(bytes)
}

/// `show (ex :: IOException)` for what `openBinaryFile` throws, which is the
/// text that reaches the user after "Not following: " and after a failing
/// input's name.
#[must_use]
pub fn io_error_message(file: &str, e: &std::io::Error) -> String {
    let detail = match e.kind() {
        ErrorKind::NotFound | ErrorKind::PermissionDenied => os_error_detail(e),
        ErrorKind::IsADirectory => "inappropriate type (is a directory)".to_string(),
        // `read_to_string` on a directory reports this on some platforms.
        _ if Path::new(file).is_dir() => "inappropriate type (is a directory)".to_string(),
        ErrorKind::InvalidData => "invalid byte sequence".to_string(),
        _ => os_error_detail(e),
    };
    format!("{file}: openBinaryFile: {detail}")
}

/// [`io_error_message`] for what `hGetContents` throws once `file` is open.
fn read_error_message(file: &str, e: &std::io::Error) -> String {
    format!("{file}: hGetContents: {}", os_error_detail(e))
}

/// The `IOErrorType` that `errnoToIOError` gives an error of the operating
/// system, and the C library's text for it. The text differs between C
/// libraries, in ShellCheck too.
fn os_error_detail(e: &std::io::Error) -> String {
    use ErrorKind as Kind;
    let text = e.to_string();
    let error_type = match (e.kind(), e.raw_os_error()) {
        (Kind::NotFound, _) => "does not exist",
        (Kind::PermissionDenied | Kind::ReadOnlyFilesystem, _) => "permission denied",
        (Kind::FileTooLarge | Kind::QuotaExceeded, _) => "permission denied",
        (Kind::NotADirectory | Kind::IsADirectory, _) => "inappropriate type",
        (Kind::InvalidFilename | Kind::InvalidInput | Kind::NotConnected, _) => "invalid argument",
        (Kind::OutOfMemory | Kind::StorageFull, _) => "resource exhausted",
        (Kind::ResourceBusy | Kind::ExecutableFileBusy, _) => "resource busy",
        (Kind::StaleNetworkFileHandle | Kind::ConnectionReset, _) => "resource vanished",
        (Kind::TimedOut, _) => "timeout",
        (Kind::Unsupported, _) => "unsupported operation",
        // Rust has no stable kind for the others.
        #[cfg(unix)]
        (_, Some(errno)) => match errno {
            EIO => "hardware fault",
            ENXIO => "does not exist",
            EBADF | ELOOP => "invalid argument",
            ENODEV => "unsupported operation",
            ENFILE | EMFILE => "resource exhausted",
            // `OtherError`. A few rare ones, such as `EPROTO`, have a type of
            // their own in Haskell and get this one here.
            _ => "failed",
        },
        _ => return text,
    };
    let reason = match e.kind() {
        // Windows has other words for these two, and an error that Rust made has its own.
        Kind::NotFound if !has_c_library_text(e) => "No such file or directory",
        Kind::PermissionDenied if !has_c_library_text(e) => "Permission denied",
        _ => text.rsplit_once(" (os error ").map_or(&*text, |(r, _)| r),
    };
    format!("{error_type} ({reason})")
}

fn has_c_library_text(e: &std::io::Error) -> bool {
    cfg!(unix) && e.raw_os_error().is_some()
}

#[cfg(unix)]
const EIO: i32 = 5;
#[cfg(unix)]
const ENXIO: i32 = 6;
#[cfg(unix)]
const EBADF: i32 = 9;
#[cfg(unix)]
const ENODEV: i32 = 19;
#[cfg(unix)]
const ENFILE: i32 = 23;
#[cfg(unix)]
const EMFILE: i32 = 24;
#[cfg(any(target_os = "linux", target_os = "android"))]
const ELOOP: i32 = 40;
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
const ELOOP: i32 = 62;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_follows_haskell() {
        assert_eq!(combine("dir", "file"), "dir/file");
        assert_eq!(combine("dir/", "file"), "dir/file");
        assert_eq!(combine("", "file"), "file");
        assert_eq!(combine("dir", ""), "dir");
        // An absolute second half wins outright.
        assert_eq!(combine("dir", "/file"), "/file");
        assert_eq!(combine("/", "file"), "/file");
    }

    #[test]
    fn drop_file_name_follows_haskell() {
        assert_eq!(drop_file_name("psrc.sh"), "./");
        assert_eq!(drop_file_name("dir/myscript"), "dir/");
        assert_eq!(drop_file_name("/abs/script.sh"), "/abs/");
    }

    #[test]
    fn take_file_name_and_directory_follow_haskell() {
        assert_eq!(take_file_name("dir/foo.sh"), "foo.sh");
        assert_eq!(take_file_name("-"), "-");
        assert_eq!(take_file_name("dir/"), "");
        assert_eq!(take_directory("foo"), ".");
        assert_eq!(take_directory("-"), ".");
        assert_eq!(take_directory("foo/bar/baz"), "foo/bar");
        assert_eq!(take_directory("foo/bar/baz/"), "foo/bar/baz");
        assert_eq!(take_directory("/foo"), "/");
        assert_eq!(take_directory("/"), "/");
        assert_eq!(take_directory("//foo"), "//");
    }

    fn fake_environment(variables: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let variables: Vec<(String, String)> = variables
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        move |name| {
            variables
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn unix_like_user_configuration_files_come_from_home_and_xdg() {
        let platform = UserConfigurationPlatform::UnixLike;
        let home_only = fake_environment(&[("HOME", "/home/u"), ("APPDATA", "C:\\ignored")]);
        assert_eq!(
            app_user_data_directory_on_platform(platform, &home_only, "shellcheckrc").as_deref(),
            Some("/home/u/.shellcheckrc")
        );
        assert_eq!(
            xdg_config_file_on_platform(platform, &home_only, "shellcheckrc").as_deref(),
            Some("/home/u/.config/shellcheckrc")
        );
        let with_xdg = fake_environment(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/cfg")]);
        assert_eq!(
            xdg_config_file_on_platform(platform, &with_xdg, "shellcheckrc").as_deref(),
            Some("/cfg/shellcheckrc")
        );
        // A relative `XDG_CONFIG_HOME` is ignored.
        let relative_xdg = fake_environment(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "cfg")]);
        assert_eq!(
            xdg_config_home_on_platform(platform, &relative_xdg).as_deref(),
            Some("/home/u/.config")
        );
        let nothing = fake_environment(&[]);
        assert_eq!(
            app_user_data_directory_on_platform(platform, &nothing, "shellcheckrc"),
            None
        );
        assert_eq!(xdg_config_home_on_platform(platform, &nothing), None);
    }

    #[test]
    fn windows_user_configuration_files_come_from_appdata_and_xdg() {
        let platform = UserConfigurationPlatform::Windows;
        let app_data = "C:\\Users\\u\\AppData\\Roaming";
        // `HOME` plays no part on Windows.
        let app_data_only = fake_environment(&[("APPDATA", app_data), ("HOME", "/home/u")]);
        assert_eq!(
            app_user_data_directory_on_platform(platform, &app_data_only, "shellcheckrc")
                .as_deref(),
            Some("C:\\Users\\u\\AppData\\Roaming\\shellcheckrc")
        );
        // Without `XDG_CONFIG_HOME` the second candidate equals the first.
        assert_eq!(
            xdg_config_file_on_platform(platform, &app_data_only, "shellcheckrc").as_deref(),
            Some("C:\\Users\\u\\AppData\\Roaming\\shellcheckrc")
        );
        let with_xdg = fake_environment(&[("APPDATA", app_data), ("XDG_CONFIG_HOME", "D:/cfg/")]);
        assert_eq!(
            xdg_config_file_on_platform(platform, &with_xdg, "editorconfig.ini").as_deref(),
            Some("D:/cfg/editorconfig.ini")
        );
        for not_absolute in ["cfg", "\\cfg", "C:cfg", "/cfg"] {
            let relative_xdg =
                fake_environment(&[("APPDATA", app_data), ("XDG_CONFIG_HOME", not_absolute)]);
            assert_eq!(
                xdg_config_home_on_platform(platform, &relative_xdg).as_deref(),
                Some(app_data),
                "{not_absolute}"
            );
        }
        let unc = fake_environment(&[("XDG_CONFIG_HOME", "\\\\server\\share")]);
        assert_eq!(
            xdg_config_home_on_platform(platform, &unc).as_deref(),
            Some("\\\\server\\share")
        );
        let nothing = fake_environment(&[("HOME", "/home/u")]);
        assert_eq!(
            app_user_data_directory_on_platform(platform, &nothing, "shellcheckrc"),
            None
        );
        assert_eq!(xdg_config_home_on_platform(platform, &nothing), None);
    }

    #[test]
    fn this_build_uses_the_platform_it_was_compiled_for() {
        assert_eq!(
            UserConfigurationPlatform::CURRENT == UserConfigurationPlatform::Windows,
            cfg!(windows)
        );
    }

    #[test]
    fn io_error_message_reads_like_the_haskell_exception() {
        let e = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(
            io_error_message("./missing.sh", &e),
            "./missing.sh: openBinaryFile: does not exist (No such file or directory)"
        );
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(
            io_error_message("x", &e),
            "x: openBinaryFile: permission denied (Permission denied)"
        );
    }

    /// The words for the kind are Haskell's, and those in brackets come from the C library.
    #[cfg(unix)]
    #[test]
    fn a_file_that_does_not_open_or_read_gives_the_haskell_exception() {
        let dir = std::env::temp_dir().join(format!("rshellcheck-io-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create the directory");
        let named = |name: &str| dir.join(name).to_string_lossy().into_owned();
        std::fs::write(named("a.sh"), "true\n").expect("write a script");
        std::os::unix::fs::symlink("loop.sh", named("loop.sh")).expect("link");
        let socket = std::os::unix::net::UnixListener::bind(named("socket")).expect("bind");
        let long = "x".repeat(300);
        let mut wrong = Vec::new();
        for (name, expected) in [
            (
                "a.sh/x",
                "openBinaryFile: inappropriate type (Not a directory)",
            ),
            (
                "loop.sh",
                "openBinaryFile: invalid argument (Too many levels of symbolic links|Symbolic link loop)",
            ),
            (
                &long,
                "openBinaryFile: invalid argument (File name too long|Filename too long)",
            ),
            ("", "openBinaryFile: inappropriate type (is a directory)"),
            (
                "absent",
                "openBinaryFile: does not exist (No such file or directory)",
            ),
            #[cfg(target_os = "linux")]
            (
                "socket",
                "openBinaryFile: does not exist (No such device or address)",
            ),
            #[cfg(target_os = "linux")]
            (
                "/proc/self/mem",
                "hGetContents: hardware fault (Input/output error|I/O error)",
            ),
        ] {
            let file = if name.starts_with('/') {
                name.to_string()
            } else {
                named(name)
            };
            let message = read_file(&file, &file).expect_err(name);
            let (kind, reasons) = expected.split_once(" (").expect("a reason");
            let known = reasons
                .trim_end_matches(')')
                .split('|')
                .any(|reason| message == format!("{file}: {kind} ({reason})"));
            if !known {
                wrong.push(message);
            }
        }
        drop(socket);
        assert_eq!(read_file("a.sh", named("a.sh")), Ok(b"true\n".to_vec()));
        std::fs::remove_dir_all(&dir).expect("remove the directory");
        assert_eq!(wrong, Vec::<String>::new());
    }

    /// ShellCheck 0.12.0 prints these words when the system call that opens or reads the script
    /// fails with the number. The numbers are Linux's, and so is the text in brackets.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn an_errno_gives_the_type_of_the_haskell_exception() {
        let mut wrong = Vec::new();
        for (errno, detail) in [
            (1, "permission denied (Operation not permitted)"),
            (2, "does not exist (No such file or directory)"),
            (5, "hardware fault (Input/output error)"),
            (6, "does not exist (No such device or address)"),
            (9, "invalid argument (Bad file descriptor)"),
            (12, "resource exhausted (Cannot allocate memory)"),
            (13, "permission denied (Permission denied)"),
            (14, "failed (Bad address)"),
            (16, "resource busy (Device or resource busy)"),
            (19, "unsupported operation (No such device)"),
            (20, "inappropriate type (Not a directory)"),
            (22, "invalid argument (Invalid argument)"),
            (23, "resource exhausted (Too many open files in system)"),
            (24, "resource exhausted (Too many open files)"),
            (26, "resource busy (Text file busy)"),
            (27, "permission denied (File too large)"),
            (28, "resource exhausted (No space left on device)"),
            (30, "permission denied (Read-only file system)"),
            (36, "invalid argument (File name too long)"),
            (40, "invalid argument (Too many levels of symbolic links)"),
            (75, "failed (Value too large for defined data type)"),
            (95, "unsupported operation (Operation not supported)"),
            (104, "resource vanished (Connection reset by peer)"),
            (
                107,
                "invalid argument (Transport endpoint is not connected)",
            ),
            (110, "timeout (Connection timed out)"),
            (116, "resource vanished (Stale file handle)"),
            (122, "permission denied (Disk quota exceeded)"),
        ] {
            let error = std::io::Error::from_raw_os_error(errno);
            let opened = io_error_message("absent", &error);
            let read = read_error_message("absent", &error);
            if opened != format!("absent: openBinaryFile: {detail}")
                || read != format!("absent: hGetContents: {detail}")
            {
                wrong.push((errno, opened, read));
            }
        }
        assert_eq!(wrong, []);
    }
}
