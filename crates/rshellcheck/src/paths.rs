//! The `System.FilePath.Posix` and `System.Directory` behaviour the driver
//! relies on, on path strings.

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

/// `show (ex :: IOException)` for what `openBinaryFile` throws, which is the
/// text that reaches the user after "Not following: " and after a failing
/// input's name.
#[must_use]
pub fn io_error_message(file: &str, e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let detail = match e.kind() {
        ErrorKind::NotFound => "does not exist (No such file or directory)".to_string(),
        ErrorKind::PermissionDenied => "permission denied (Permission denied)".to_string(),
        ErrorKind::IsADirectory => "inappropriate type (is a directory)".to_string(),
        // `read_to_string` on a directory reports this on some platforms.
        _ if Path::new(file).is_dir() => "inappropriate type (is a directory)".to_string(),
        ErrorKind::InvalidData => "invalid byte sequence".to_string(),
        _ => e.to_string(),
    };
    format!("{file}: openBinaryFile: {detail}")
}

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
}
