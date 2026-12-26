//! The scripts below a directory, for the modes that read real ones.

use std::collections::HashSet;
use std::io::BufRead;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use rshellcheck_core::interface::decode_bytes;

use crate::real_scripts::path_on_one_line;

/// The comparison's own work on a script can grow faster than the script does. The largest script
/// in the fetched repositories is `src/edit.sh` of ble.sh with 426,135 bytes. Its verdict takes
/// about 45 seconds of CPU time, most of it in the port, which reads the whole script.
const LARGEST_SCRIPT: u64 = 500_000;

/// What a directory holds for a mode that reads real scripts: the scripts, and what it leaves out.
#[derive(Default)]
pub struct Selection {
    /// The scripts, sorted by path, each with its text.
    pub scripts: Vec<(PathBuf, String)>,
    /// The scripts above [`LARGEST_SCRIPT`], each with its size. A file of that size is taken for
    /// one as well when its first line starts with `#!` and does not end within that many bytes.
    pub too_large: Vec<(PathBuf, u64)>,
    /// The scripts that hold a NUL byte.
    pub with_nul: Vec<PathBuf>,
    /// The links. None is followed, so what a link names is not read here.
    pub links: usize,
    /// The directories that hold no source: `.git`, `node_modules`, and what Cargo built.
    pub directories: usize,
}

impl Selection {
    /// The scripts that are left out: the modes read every other one.
    pub const fn left_out(&self) -> usize {
        self.too_large.len() + self.with_nul.len()
    }

    /// One line for each reason to leave something out, with its count, and one for each script.
    pub fn reasons(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "  left out: {} scripts larger than {LARGEST_SCRIPT} bytes",
            self.too_large.len()
        )];
        for (path, size) in &self.too_large {
            lines.push(format!("    {} ({size} bytes)", path_on_one_line(path)));
        }
        lines.push(format!(
            "  left out: {} scripts with a NUL byte",
            self.with_nul.len()
        ));
        for path in &self.with_nul {
            lines.push(format!("    {}", path_on_one_line(path)));
        }
        lines.push(format!("  left out: {} links", self.links));
        lines.push(format!(
            "  left out: {} directories named .git or node_modules, or built by Cargo",
            self.directories
        ));
        lines
    }
}

/// The files that the directories before this one gave. A user can name a directory twice, or one
/// inside another, and each script still counts once.
#[derive(Default)]
pub struct Seen(HashSet<PathBuf>);

impl Seen {
    /// Leave in `found` only the files that no directory before `directory` gave, and return a
    /// line that says how many others there were, if any.
    ///
    /// A file is known by its path without links. The links below `directory` are not followed,
    /// so only the path of `directory` itself can hold one.
    pub fn leave_new(
        &mut self,
        directory: &Path,
        found: &mut Selection,
    ) -> Result<Option<String>, String> {
        let root = std::fs::canonicalize(directory)
            .map_err(|error| format!("read {}: {error}", directory.display()))?;
        let count = |found: &Selection| found.scripts.len() + found.left_out();
        let all = count(found);
        let mut is_new = |path: &Path| {
            let below = path.strip_prefix(directory).unwrap_or(path);
            self.0.insert(root.join(below))
        };
        found.scripts.retain(|(path, _)| is_new(path));
        found.too_large.retain(|(path, _)| is_new(path));
        found.with_nul.retain(|path| is_new(path));
        let known = all - count(found);
        Ok((known > 0).then(|| {
            format!("  counted before: {known} scripts, also below another --scripts directory")
        }))
    }
}

/// What `directory` holds, where a script is a file that `is_script` accepts by its path and
/// first line. A file or a directory that can't be read is an error: it may be a script, or hold
/// some, and nothing would say that they were not read.
pub fn below(directory: &Path, is_script: fn(&Path, &str) -> bool) -> Result<Selection, String> {
    let mut found = Selection::default();
    collect(directory, is_script, &mut found)?;
    Ok(found)
}

fn collect(
    directory: &Path,
    is_script: fn(&Path, &str) -> bool,
    found: &mut Selection,
) -> Result<(), String> {
    let unread = |path: &Path, error: std::io::Error| format!("read {}: {error}", path.display());
    let mut entries = std::fs::read_dir(directory)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|error| unread(directory, error))?;
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| unread(&path, error))?;
        if kind.is_symlink() {
            found.links += 1;
        } else if kind.is_dir() {
            let name = entry.file_name();
            if name == ".git" || name == "node_modules" || built_by_cargo(&path) {
                found.directories += 1;
            } else {
                collect(&path, is_script, found)?;
            }
        } else if kind.is_file() {
            let size = entry
                .metadata()
                .map_err(|error| unread(&path, error))?
                .len();
            if size > LARGEST_SCRIPT {
                let (line, whole) = first_line(&path).map_err(|error| unread(&path, error))?;
                // A line that names a program and is cut may name a shell further on. Nothing
                // that was read says that the file is no script, and it is left out either way.
                if is_script(&path, &line) || !whole && line.starts_with("#!") {
                    found.too_large.push((path, size));
                }
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|error| unread(&path, error))?;
            let text = decode_bytes(&bytes);
            if !is_script(&path, text.lines().next().unwrap_or_default()) {
                continue;
            }
            if bytes.contains(&0) {
                found.with_nul.push(path);
            } else {
                found.scripts.push((path, text));
            }
        }
    }
    Ok(())
}

/// Whether `directory` is a `target` that Cargo built: Cargo tags each one as a cache. Any other
/// directory of that name holds source, as the one in the openwrt repository does. The tag is a
/// file of its own, and only its start is read: a link is not followed here either, and a pipe of
/// that name would wait for a writer.
fn built_by_cargo(directory: &Path) -> bool {
    const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
    let tag = directory.join("CACHEDIR.TAG");
    let mut start = Vec::new();
    directory.file_name().is_some_and(|name| name == "target")
        && std::fs::symlink_metadata(&tag).is_ok_and(|tag| tag.is_file())
        && std::fs::File::open(&tag)
            .and_then(|tag| tag.take(SIGNATURE.len() as u64).read_to_end(&mut start))
            .is_ok()
        && start == SIGNATURE
}

/// The first line of a file that is too large to read as a whole, and whether that is the whole
/// line. A script read as a whole shows its line up to the line end, however far its shell is
/// from the start, and so does this. The read ends where the largest script does, so that a file
/// without a line end is not read whole after all: a line that goes on from there is cut.
fn first_line(path: &Path) -> std::io::Result<(String, bool)> {
    let mut line = Vec::new();
    std::io::BufReader::new(std::fs::File::open(path)?.take(LARGEST_SCRIPT))
        .read_until(b'\n', &mut line)?;
    let whole = line.ends_with(b"\n");
    let line = decode_bytes(&line);
    Ok((line.lines().next().unwrap_or_default().to_string(), whole))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::testing::Scratch;

    #[test]
    fn a_directory_gives_its_scripts_and_skips_what_is_not_source() {
        let scratch = Scratch::new("script-files");
        for directory in ["below", "node_modules", ".git", "target", "built/target"] {
            std::fs::create_dir_all(scratch.path().join(directory)).expect("create a directory");
        }
        let tag = b"Signature: 8a477f597d28d172789f06886806bc55\n# Cargo wrote this.\n";
        for (name, text) in [
            ("a.sh", b"echo a\n".as_slice()),
            ("b.sh", b"echo caf\xe9\n"),
            ("c.sh", b"echo \0\n"),
            ("d.txt", b"echo d\n"),
            ("below/e.sh", b"echo e\n"),
            ("node_modules/f.sh", b"echo f\n"),
            (".git/g.sh", b"echo g\n"),
            ("target/i.sh", b"echo i\n"),
            ("target/CACHEDIR.TAG", b"Signature: another\n"),
            ("built/target/j.sh", b"echo j\n"),
            ("built/target/CACHEDIR.TAG", tag),
            ("built/CACHEDIR.TAG", tag),
            ("built/k.sh", b"echo k\n"),
        ] {
            std::fs::write(scratch.path().join(name), text).expect("write a script");
        }
        let large = "a".repeat(usize::try_from(LARGEST_SCRIPT).expect("fits") + 1);
        std::fs::write(scratch.path().join("h.sh"), large).expect("write a script");
        // The size of `lib/core-complete.sh` in ble.sh, which a person wrote.
        std::fs::write(scratch.path().join("m.sh"), "a".repeat(378_421)).expect("write a script");
        let is_script: fn(&Path, &str) -> bool =
            |path, _| path.extension().is_some_and(|extension| extension == "sh");
        let found = below(scratch.path(), is_script).expect("read the directory");
        let names: Vec<_> = found
            .scripts
            .iter()
            .filter_map(|(path, _)| path.file_name()?.to_str())
            .collect();
        assert_eq!(names, ["a.sh", "b.sh", "e.sh", "k.sh", "m.sh", "i.sh"]);
        assert_eq!(found.directories, 3);
        assert!(below(&scratch.path().join("absent"), is_script).is_err());
    }

    /// Whether this user reads a file whatever its mode says, as root does. The tests below can't
    /// build a file that is not to be read then.
    #[cfg(unix)]
    fn reads_any_file(scratch: &Path) -> bool {
        let probe = scratch.join("probe");
        std::fs::write(&probe, "").expect("write a file");
        set_mode(&probe, 0o000);
        std::fs::read(&probe).is_ok()
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
            .expect("set the mode");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_or_a_directory_that_cannot_be_read_is_an_error() {
        let is_script: fn(&Path, &str) -> bool = |_, _| true;
        let scratch = Scratch::new("script-files-unread");
        if reads_any_file(scratch.path()) {
            return;
        }
        for (kind, unread) in [("file", "a/b.sh"), ("directory", "a/c")] {
            let root = scratch.path().join(kind);
            std::fs::create_dir_all(root.join("a/c")).expect("create a directory");
            std::fs::write(root.join("a/b.sh"), "echo b\n").expect("write a script");
            std::fs::write(root.join("a/c/d.sh"), "echo d\n").expect("write a script");
            assert_eq!(
                below(&root, is_script).map(|found| found.scripts.len()),
                Ok(2)
            );
            set_mode(&root.join(unread), 0o000);
            let error = below(&root, is_script).map(|found| found.scripts.len());
            set_mode(&root.join(unread), 0o700);
            let error = error.expect_err("something was not read");
            let expected = format!("read {}: ", root.join(unread).display());
            assert!(error.starts_with(&expected), "{error}");
        }
    }

    /// A `target` is Cargo's by a tag that is a file of its own. A link of that name is not read,
    /// as no link is, and neither is a pipe, which would have the selection wait for a writer.
    #[cfg(unix)]
    #[test]
    fn a_target_with_a_tag_that_is_no_file_holds_source() {
        let scratch = Scratch::new("script-files-tag");
        let root = scratch.path();
        for directory in ["built/target", "linked/target", "piped/target"] {
            std::fs::create_dir_all(root.join(directory)).expect("create a directory");
            std::fs::write(root.join(directory).join("a.sh"), "echo a\n").expect("write a script");
        }
        let tag = root.join("built/target/CACHEDIR.TAG");
        std::fs::write(&tag, "Signature: 8a477f597d28d172789f06886806bc55\n").expect("write a tag");
        std::os::unix::fs::symlink(&tag, root.join("linked/target/CACHEDIR.TAG"))
            .expect("create a link");
        let made = std::process::Command::new("mkfifo")
            .arg(root.join("piped/target/CACHEDIR.TAG"))
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo: {made}");

        let is_script: fn(&Path, &str) -> bool = |_, _| true;
        // In a thread, so that a selection which waits for the pipe fails the test.
        let (answer, answered) = std::sync::mpsc::channel();
        let directory = root.to_path_buf();
        std::thread::spawn(move || answer.send(below(&directory, is_script)));
        let found = answered
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the selection ends")
            .expect("read the directory");
        let names: Vec<String> = found
            .scripts
            .iter()
            .filter_map(|(path, _)| Some(path.strip_prefix(root).ok()?.display().to_string()))
            .collect();
        assert_eq!(names, ["linked/target/a.sh", "piped/target/a.sh"]);
        assert_eq!((found.directories, found.links), (1, 1));
    }

    /// GitHub Actions reads a line that starts with `::` as a command, and `##[name]` anywhere in
    /// one.
    #[test]
    fn a_script_that_is_left_out_gives_the_log_no_command() {
        let found = Selection {
            too_large: vec![(PathBuf::from("x\n::error title=a::b.sh"), 1)],
            with_nul: vec![PathBuf::from("a##[error]b.sh")],
            ..Selection::default()
        };
        let lines = found.reasons();
        assert_eq!(lines[1], "    x\\n::error title=a::b.sh (1 bytes)");
        assert_eq!(lines[3], "    a##\\u{5b}error]b.sh");
    }

    #[cfg(unix)]
    #[test]
    fn what_a_directory_leaves_out_has_its_reason_and_its_count() {
        let scratch = Scratch::new("script-files-left-out");
        let root = scratch.path();
        for directory in ["below", "node_modules", ".git"] {
            std::fs::create_dir_all(root.join(directory)).expect("create a directory");
        }
        let large = usize::try_from(LARGEST_SCRIPT).expect("fits") + 1;
        for (name, text) in [
            ("a.sh", b"echo a\n".to_vec()),
            ("below/large.sh", vec![b'a'; large]),
            ("below/large.txt", vec![b'a'; large]),
            (
                "below/shebang",
                [b"#!/bin/sh\n".to_vec(), vec![b'a'; large]].concat(),
            ),
            // A first line as long as any: both tools read past the blanks to the shell.
            (
                "below/far",
                [
                    b"#!".to_vec(),
                    vec![b' '; 5000],
                    b"/bin/sh\n".to_vec(),
                    vec![b'a'; large],
                ]
                .concat(),
            ),
            // A first line that goes on past what is read of it: the shell is not in that part.
            (
                "below/farther",
                [b"#!".to_vec(), vec![b' '; large], b"/bin/sh\n".to_vec()].concat(),
            ),
            ("nul.sh", b"echo \0\n".to_vec()),
            ("nul.txt", b"\0".to_vec()),
            (".git/g.sh", b"echo g\n".to_vec()),
        ] {
            std::fs::write(root.join(name), text).expect("write a file");
        }
        for (link, names) in [("link.sh", "a.sh"), ("linked", "below"), ("dangling", "no")] {
            std::os::unix::fs::symlink(names, root.join(link)).expect("create a link");
        }
        let is_script: fn(&Path, &str) -> bool = |path, first_line| {
            first_line
                .strip_prefix("#!")
                .is_some_and(|shell| shell.trim() == "/bin/sh")
                || path.extension().is_some_and(|extension| extension == "sh")
        };
        let found = below(root, is_script).expect("read the directory");
        assert_eq!(found.scripts.len(), 1);
        assert_eq!(found.left_out(), 5);
        let lines = found
            .reasons()
            .join("\n")
            .replace(&root.display().to_string(), "");
        assert_eq!(
            lines,
            format!(
                "  left out: 4 scripts larger than {LARGEST_SCRIPT} bytes
    /below/far ({} bytes)
    /below/farther ({} bytes)
    /below/large.sh ({large} bytes)
    /below/shebang ({} bytes)
  left out: 1 scripts with a NUL byte
    /nul.sh
  left out: 3 links
  left out: 2 directories named .git or node_modules, or built by Cargo",
                large + 5010,
                large + 10,
                large + 10
            )
        );
    }
}
