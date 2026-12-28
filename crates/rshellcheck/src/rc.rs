//! `.shellcheckrc` / `--rcfile` configuration support.
//!
//! Finds and reads the files as the Haskell driver does (`shellcheck.hs`:
//! `getConfig`, `findConfig`, `getConfigPaths`, `defaultPaths`, `readConfig`).
//! The core's [`parse_config`] reads their directives.

use std::cell::Cell;
use std::cell::RefCell;
use std::path::Path;

use rshellcheck_core::editor_config::invalid_root_lines;
use rshellcheck_core::editor_config::is_editor_config_root;
use rshellcheck_core::editor_config::is_rejection;
use rshellcheck_core::editor_config::rejected_root;
use rshellcheck_core::interface::RcDirectives;
use rshellcheck_core::interface::decode_bytes;
use rshellcheck_core::script::parser::parse_config;

use crate::paths::app_user_data_directory;
use crate::paths::does_file_exist;
use crate::paths::normalize_path;
use crate::paths::read_file;
use crate::paths::xdg_config_file;

/// A configuration file's name and contents, as `siGetConfig` returns them.
pub type RawConfig = (String, String);

/// `siGetConfig` of `ioInterface` (`getConfig`): the `.shellcheckrc` that
/// applies to an input, merged with what its EditorConfig files say about it.
pub struct ConfigLookup {
    /// `--rcfile`, which replaces the `.shellcheckrc` search.
    rcfile: Option<String>,
    /// `getRcConfig`'s cache: the directory last searched and what was found,
    /// with `/` standing for the `--rcfile`.
    cache: RefCell<Option<(String, Option<RawConfig>)>>,
    /// `rcReadFailed`: set when an rc file could not be read, which ends the
    /// run with a failure status.
    rc_read_failed: Cell<bool>,
}

impl ConfigLookup {
    /// A lookup that reads `rcfile` in place of searching, when given.
    #[must_use]
    pub const fn new(rcfile: Option<String>) -> Self {
        Self {
            rcfile,
            cache: RefCell::new(None),
            rc_read_failed: Cell::new(false),
        }
    }

    /// Whether an rc file this lookup looked for could not be read: an
    /// unreadable `--rcfile`, or a `.shellcheckrc` that exists and fails to
    /// read.
    #[must_use]
    pub const fn rc_read_failed(&self) -> bool {
        self.rc_read_failed.get()
    }

    /// `getConfig`, parsed: returns the name and contents of .shellcheckrc for
    /// the given file, merged with any shellcheck.* directives found in
    /// applicable EditorConfig files.
    pub fn get(&self, filename: &str) -> Option<RcDirectives> {
        let rc = self.rc_config(filename);
        let ec = editor_config(filename);
        merge_configs(rc, ec).map(|(path, contents)| parse_config(&path, &contents))
    }

    /// `getRcConfig`: an explicit `--rcfile` is read once and applied to every
    /// input; if unreadable, warn once and proceed with no config. Otherwise
    /// discover the rc config for the input by walking up from its directory
    /// to the filesystem root, then the user config dirs, and use the first
    /// candidate that exists (`findConfig`).
    ///
    /// For stdin (`-`) the current working directory is the starting point:
    /// `normalize` makes the name absolute against the CWD, as
    /// `canonicalizePath` does.
    fn rc_config(&self, filename: &str) -> Option<RawConfig> {
        let key = match self.rcfile {
            Some(_) => "/".to_string(),
            None => normalize_path(Path::new(filename))
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_string_lossy()
                .into_owned(),
        };
        if let Some((cached, result)) = &*self.cache.borrow()
            && *cached == key
        {
            return result.clone();
        }
        let on_rc_read_failure = || self.rc_read_failed.set(true);
        let result = self.rcfile.as_deref().map_or_else(
            // `findConfig`/`readConfig` select the FIRST candidate that EXISTS
            // (`rcFileExists`). A nearer existing-but-unreadable file is still
            // selected: the oracle reports the read error and uses an empty
            // config, rather than silently falling through to a parent or user
            // config.
            || {
                config_paths(&key)
                    .iter()
                    .find_map(|p| read_config_with(p, rc_file_exists, &on_rc_read_failure))
            },
            // We have a specified rcfile. Ignore normal rcfile resolution.
            |file| {
                let result = read_config_with(file, does_file_exist, &on_rc_read_failure);
                if result.is_none() {
                    eprintln!("Warning: unable to read --rcfile {file}");
                    on_rc_read_failure();
                }
                result
            },
        );
        *self.cache.borrow_mut() = Some((key, result.clone()));
        result
    }
}

/// `readConfig`: the contents of `file` if it exists. One that exists but
/// cannot be read is reported and counts as empty. The path is reported
/// verbatim in SC1134, as the oracle does.
#[must_use]
pub fn read_config(file: &str) -> Option<RawConfig> {
    read_config_with(file, does_file_exist, &|| {})
}

/// `readConfig fileExists onReadFailure file`: [`read_config`], with the test
/// for whether `file` exists, and what to do when it exists but cannot be
/// read.
fn read_config_with(
    file: &str,
    file_exists: fn(&str) -> bool,
    on_read_failure: &dyn Fn(),
) -> Option<RawConfig> {
    if !file_exists(file) {
        return None;
    }
    // `readConfig` goes through `inputFile`, so an rc file is decoded exactly
    // like a script: bytes, with an ISO-8859-1 fallback for invalid UTF-8.
    let contents = match read_file(file, file) {
        Ok(bytes) => decode_bytes(&bytes),
        Err(message) => {
            eprintln!("{file}: {message}");
            on_read_failure();
            String::new()
        }
    };
    Some((file.to_string(), contents))
}

/// `rcFileExists`: a dangling symlink is a configured path even though its
/// target is absent.
fn rc_file_exists(file: &str) -> bool {
    does_file_exist(file)
        || (std::fs::symlink_metadata(file).is_ok_and(|m| m.file_type().is_symlink())
            && !Path::new(file).is_dir())
}

/// `mergeConfigs`: the `.shellcheckrc` followed by the EditorConfig
/// directives, under the `.shellcheckrc`'s name, unless the EditorConfig
/// files were rejected.
#[must_use]
pub fn merge_configs(rc: Option<RawConfig>, ec: Option<RawConfig>) -> Option<RawConfig> {
    match (rc, ec) {
        (None, ec) => ec,
        (rc, None) => rc,
        (Some(_), Some(ec)) if is_rejection(&ec.1) => Some(ec),
        (Some((rc_path, rc)), Some((_, ec))) => Some((rc_path, format!("{rc}\n{ec}"))),
    }
}

/// `getEditorConfig`: Look for .editorconfig files in the target file's
/// directory and all its parents (as per the EditorConfig spec), plus the
/// global `${XDG_CONFIG_HOME}/editorconfig.ini` default.
///
/// `shellcheck.*` keys in matching sections are turned into directives. The
/// blobs are concatenated under the first contributing file's name.
#[must_use]
pub fn editor_config(filename: &str) -> Option<RawConfig> {
    let global = xdg_config_file("editorconfig.ini");
    editor_config_with(filename, global.as_deref())
}

/// `getEditorConfig` with the global EditorConfig file at `global`.
fn editor_config_with(filename: &str, global: Option<&str>) -> Option<RawConfig> {
    // Resolve the directory (to find .editorconfig files) but keep the leaf
    // filename as-is so that globs match the symlink name rather than the
    // resolved target.
    let filename = Path::new(filename);
    let dir = crate::paths::normalize_path(filename.parent().unwrap_or_else(|| Path::new(".")));
    let path = dir.join(filename.file_name().unwrap_or_default());
    let mut configs = dir_editor_configs(&dir);
    configs.extend(global.and_then(read_config));
    let contributions: Vec<RawConfig> = configs
        .iter()
        .filter_map(|config| directives_for(&path.to_string_lossy(), config))
        .collect();
    let (first, _) = contributions.first()?;
    Some((
        first.clone(),
        contributions
            .iter()
            .map(|(_, blob)| blob.as_str())
            .collect(),
    ))
}

/// `directivesFor`: for each EditorConfig file, report any invalid `root`
/// declaration (which takes priority) as a rejected config blob, otherwise
/// yield the matching shellcheck.* directives (invalid directives are reported
/// by `editorConfigDirectives` as a rejected blob so the .shellcheckrc parser
/// emits SC1134).
fn directives_for(path: &str, (file, contents): &RawConfig) -> Option<RawConfig> {
    let blob = match invalid_root_lines(contents).first() {
        Some(&line) => rejected_root(line),
        None => rshellcheck_core::editor_config::directives(
            contents,
            &make_relative_to(
                &Path::new(file)
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_string_lossy(),
                path,
            ),
        )?,
    };
    Some((file.clone(), blob))
}

/// `makeRelativeTo`: `path` below `dir`, or its file name when it is not.
fn make_relative_to(dir: &str, path: &str) -> String {
    let path = Path::new(path);
    let relative = path
        .strip_prefix(dir)
        .unwrap_or_else(|_| path.file_name().map_or_else(|| Path::new(""), Path::new));
    relative
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// `collectDirConfigs`: the `.editorconfig` files from `dir` upwards, nearest
/// first, up to the first that declares itself the root.
fn dir_editor_configs(dir: &Path) -> Vec<RawConfig> {
    let mut configs = Vec::new();
    for dir in dir.ancestors() {
        let current = read_config(&dir.join(".editorconfig").to_string_lossy());
        let is_root = current
            .as_ref()
            .is_some_and(|(_, contents)| is_editor_config_root(contents));
        configs.extend(current);
        if is_root {
            break;
        }
    }
    configs
}

/// `getConfigPaths`: get a list of candidate filenames. This includes
/// .shellcheckrc in all parent directories, plus the user's home dir and xdg
/// dir. The dot is optional for Windows and Snap users. In order:
/// `<dir>/.shellcheckrc` then `<dir>/shellcheckrc` at each level from `dir` up
/// to the root, followed by the user home and XDG config paths
/// (`defaultPaths`).
fn config_paths(dir: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for dir in Path::new(dir).ancestors() {
        paths.push(dir.join(".shellcheckrc").to_string_lossy().into_owned());
        paths.push(dir.join("shellcheckrc").to_string_lossy().into_owned());
    }
    paths.extend(default_paths());
    paths
}

/// `defaultPaths`: `getAppUserDataDirectory "shellcheckrc"` and then
/// `getXdgDirectory XdgConfig "shellcheckrc"`. On Unix-like systems these are
/// `$HOME/.shellcheckrc` and `$XDG_CONFIG_HOME/shellcheckrc`, the latter
/// under `$HOME/.config` by default. On Windows both sit in `%APPDATA%`
/// unless `%XDG_CONFIG_HOME%` is an absolute path.
fn default_paths() -> Vec<String> {
    app_user_data_directory("shellcheckrc")
        .into_iter()
        .chain(xdg_config_file("shellcheckrc"))
        .collect()
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use rshellcheck_core::interface::ExtendedAnalysisMode;
    use rshellcheck_core::script::tree::Annotation;

    /// The code and the place of each parse problem.
    fn failures(rc: &RcDirectives) -> Vec<(i64, i64, i64)> {
        let problems = rc.parse_problems.iter();
        problems
            .map(|note| (note.code, note.start.line, note.start.column))
            .collect()
    }

    #[test]
    fn an_rc_file_that_is_not_valid_utf8_still_applies() {
        // `readConfig` reads the rc file through `inputFile` like any script,
        // so a stray byte in a comment does not discard the directives.
        let path = std::env::temp_dir().join("rshellcheck-rc-decode-test");
        std::fs::write(&path, b"# comment \xff here\ndisable=SC2086\n").unwrap();
        let (name, contents) =
            read_config(&path.display().to_string()).expect("rc file should be readable");
        let config = parse_config(&name, &contents);
        assert_eq!(config.annotations, [Annotation::DisableComment(2086, 2087)]);
        assert_eq!(config.parse_problems, []);
        std::fs::remove_file(&path).ok();
    }

    /// `checkWithEditorConfig`: shellcheck.* directives extracted from an
    /// EditorConfig file are merged into the same "key=value" blob as
    /// .shellcheckrc. We simulate that here by feeding
    /// `editorConfigDirectives`' output through the rc parser.
    fn with_editor_config(ec: &str, name: &str) -> RcDirectives {
        let blob = rshellcheck_core::editor_config::directives(ec, name).unwrap_or_default();
        parse_config(".editorconfig", &blob)
    }

    #[test]
    fn prop_editorConfigAppliesKnownShell() {
        let c = with_editor_config("[foo]\nshellcheck.shell=bash\n", "foo");
        assert_eq!(
            c.annotations,
            [Annotation::ShellOverride("bash".to_string())]
        );
        assert_eq!(c.parse_problems, []);
    }

    #[test]
    fn prop_editorConfigAppliesDisable() {
        let c = with_editor_config("[foo]\nshellcheck.disable=SC2086\n", "foo");
        assert_eq!(c.annotations, [Annotation::DisableComment(2086, 2087)]);
        assert_eq!(c.parse_problems, []);
    }

    // An unknown shell can't be applied silently; it surfaces as a config
    // parse error (SC1134) rather than being dropped.
    #[test]
    fn prop_editorConfigUnknownShellIsReported() {
        let c = with_editor_config("[foo]\nshellcheck.shell=fish\n", "foo");
        assert_eq!(failures(&c), [(1134, 2, 8)]);
    }

    // EditorConfig has no inline comments, so a '#'-prefixed value is
    // reported as a config error (SC1134) instead of being eaten.
    #[test]
    fn prop_editorConfigCommentValueIsReported() {
        let c = with_editor_config("[foo]\nshellcheck.disable=#abc\n", "foo");
        assert_eq!(failures(&c), [(1134, 2, 8)]);
    }

    // A directive in a section whose glob does not match the file is not
    // applied (and produces no config error).
    #[test]
    fn prop_editorConfigNonMatchingSectionIgnored() {
        assert_eq!(
            with_editor_config("[bar]\nshellcheck.disable=SC2086\n", "foo"),
            RcDirectives::default()
        );
    }

    #[test]
    fn merge_configs_appends_the_editor_config_unless_it_was_rejected() {
        let rc = || Some(("/p/.shellcheckrc".to_string(), "disable=SC2086".to_string()));
        let ec = |blob: &str| Some(("/p/.editorconfig".to_string(), blob.to_string()));
        assert_eq!(merge_configs(None, None), None);
        assert_eq!(merge_configs(rc(), None), rc());
        assert_eq!(merge_configs(None, ec("shell=sh\n")), ec("shell=sh\n"));
        assert_eq!(
            merge_configs(rc(), ec("shell=sh\n")),
            Some((
                "/p/.shellcheckrc".to_string(),
                "disable=SC2086\nshell=sh\n".to_string()
            ))
        );
        let rejected = "\n\ninvalid editorconfig value\n";
        assert_eq!(merge_configs(rc(), ec(rejected)), ec(rejected));
    }

    #[test]
    fn make_relative_to_strips_whole_directories() {
        assert_eq!(make_relative_to("/a", "/a/b/c.sh"), "b/c.sh");
        assert_eq!(make_relative_to("/", "/c.sh"), "c.sh");
        assert_eq!(make_relative_to("/a/b", "/a/c.sh"), "c.sh");
        assert_eq!(make_relative_to("/ab", "/abc/d.sh"), "d.sh");
    }

    #[cfg(windows)]
    #[test]
    fn make_relative_to_uses_slashes_for_native_editorconfig_globs() {
        assert_eq!(make_relative_to(r"C:\a", r"C:\a\sub\x.sh"), "sub/x.sh");
        assert_eq!(make_relative_to(r"C:\a", r"D:\a\x.sh"), "x.sh");
        assert_eq!(
            make_relative_to(r"\\?\C:\a", r"\\?\C:\a\sub\x.sh"),
            "sub/x.sh"
        );
        assert_eq!(
            make_relative_to(r"\\server\share", r"\\server\share\sub\x.sh"),
            "sub/x.sh"
        );
    }

    /// A directory tree under the temp dir, removed on drop.
    struct Tree(std::path::PathBuf);

    impl Tree {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root =
                std::env::temp_dir().join(format!("rshellcheck-{name}-{}", std::process::id()));
            for (path, contents) in files {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            }
            Self(std::fs::canonicalize(root).unwrap())
        }

        fn path(&self, path: &str) -> String {
            self.0.join(path).display().to_string()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn editor_config_collects_upwards_then_the_global_file() {
        let tree = Tree::new(
            "ec-collect",
            &[
                (
                    ".editorconfig",
                    "root = true\n[*.sh]\nshellcheck.disable=SC2154\n",
                ),
                ("inner/.editorconfig", "[sub/*.sh]\nshellcheck.shell=bash\n"),
                ("inner/sub/x.sh", ""),
                ("global.ini", "[*]\nshellcheck.extended-analysis=false\n"),
            ],
        );
        let (name, blob) =
            editor_config_with(&tree.path("inner/sub/x.sh"), Some(&tree.path("global.ini")))
                .expect("contributions");
        assert_eq!(name, tree.path("inner/.editorconfig"));
        let c = parse_config(&name, &blob);
        assert_eq!(c.parse_problems, []);
        assert_eq!(
            c.annotations,
            [
                Annotation::ShellOverride("bash".to_string()),
                Annotation::DisableComment(2154, 2155),
                Annotation::ExtendedAnalysis(ExtendedAnalysisMode::None),
            ]
        );
    }

    #[test]
    fn editor_config_stops_at_the_root_and_rejects_an_invalid_root() {
        let tree = Tree::new(
            "ec-root",
            &[
                (
                    ".editorconfig",
                    "root = true\n[*.sh]\nshellcheck.disable=SC2154\n",
                ),
                (
                    "a/.editorconfig",
                    "root = true\n[*.sh]\nshellcheck.shell=sh\n",
                ),
                ("a/x.sh", ""),
                (
                    "b/.editorconfig",
                    "# c\nroot = maybe\n[*.sh]\nshellcheck.shell=sh\n",
                ),
                ("b/x.sh", ""),
            ],
        );
        let (name, blob) = editor_config_with(&tree.path("a/x.sh"), None).expect("root");
        assert_eq!(name, tree.path("a/.editorconfig"));
        let c = parse_config(&name, &blob);
        assert_eq!(c.annotations, [Annotation::ShellOverride("sh".to_string())]);

        let (name, blob) = editor_config_with(&tree.path("b/x.sh"), None).expect("rejected");
        assert_eq!(name, tree.path("b/.editorconfig"));
        assert!(!is_rejection(&blob));
        let c = parse_config(&name, &blob);
        assert_eq!(c.annotations, []);
        assert_eq!(failures(&c), [(1134, 2, 8)]);
    }

    #[test]
    fn editor_config_is_nothing_without_a_matching_section() {
        let tree = Tree::new(
            "ec-none",
            &[
                (
                    ".editorconfig",
                    "root = true\n[*.py]\nshellcheck.shell=sh\n",
                ),
                ("x.sh", ""),
            ],
        );
        assert_eq!(editor_config_with(&tree.path("x.sh"), None), None);
    }
}
