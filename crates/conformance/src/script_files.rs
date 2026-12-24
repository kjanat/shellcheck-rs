//! The scripts below a directory, for the modes that read real ones.

use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use rshellcheck_core::interface::decode_bytes;

/// A file above this size is generated shell more often than a script.
const LARGEST_SCRIPT: u64 = 300_000;

/// What a directory holds for a mode that reads real scripts: the scripts, and what it leaves out.
#[derive(Default)]
pub struct Selection {
    /// The scripts, sorted by path, each with its text.
    pub scripts: Vec<(PathBuf, String)>,
    /// The scripts above [`LARGEST_SCRIPT`], each with its size.
    pub too_large: Vec<(PathBuf, u64)>,
    /// The scripts that hold a NUL byte.
    pub with_nul: Vec<PathBuf>,
    /// The links. None is followed, so what a link names is not read here.
    pub links: usize,
    /// The directories that hold no source: `.git`, `node_modules` and `target`.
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
            lines.push(format!("    {} ({size} bytes)", path.display()));
        }
        lines.push(format!(
            "  left out: {} scripts with a NUL byte",
            self.with_nul.len()
        ));
        for path in &self.with_nul {
            lines.push(format!("    {}", path.display()));
        }
        lines.push(format!("  left out: {} links", self.links));
        lines.push(format!(
            "  left out: {} directories named .git, node_modules or target",
            self.directories
        ));
        lines
    }
}

/// What `directory` holds, where a script is a file that `is_script` accepts by its path and
/// first line. A directory further down that can't be read gets a line in the output.
pub fn below(directory: &Path, is_script: fn(&Path, &str) -> bool) -> Result<Selection, String> {
    let mut found = Selection::default();
    collect(directory, is_script, &mut found)
        .map_err(|error| format!("read {}: {error}", directory.display()))?;
    Ok(found)
}

fn collect(
    directory: &Path,
    is_script: fn(&Path, &str) -> bool,
    found: &mut Selection,
) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            found.links += 1;
        } else if kind.is_dir() {
            let name = entry.file_name();
            if ["node_modules", "target", ".git"]
                .iter()
                .any(|skipped| name == *skipped)
            {
                found.directories += 1;
            } else {
                collect(&path, is_script, found)
                    .unwrap_or_else(|error| println!("skipped {}: {error}", path.display()));
            }
        } else if kind.is_file()
            && let Ok(metadata) = entry.metadata()
        {
            if metadata.len() > LARGEST_SCRIPT {
                if first_line(&path).is_ok_and(|line| is_script(&path, &line)) {
                    found.too_large.push((path, metadata.len()));
                }
            } else if let Ok(bytes) = std::fs::read(&path) {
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
    }
    Ok(())
}

/// The first line of a file that is too large to read as a whole.
fn first_line(path: &Path) -> std::io::Result<String> {
    let mut start = Vec::new();
    std::fs::File::open(path)?
        .take(4096)
        .read_to_end(&mut start)?;
    let start = decode_bytes(&start);
    Ok(start.lines().next().unwrap_or_default().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oracle::testing::Scratch;

    #[test]
    fn a_directory_gives_its_scripts_and_skips_what_is_not_source() {
        let scratch = Scratch::new("script-files");
        for directory in ["below", "node_modules", ".git"] {
            std::fs::create_dir_all(scratch.path().join(directory)).expect("create a directory");
        }
        for (name, text) in [
            ("a.sh", b"echo a\n".as_slice()),
            ("b.sh", b"echo caf\xe9\n"),
            ("c.sh", b"echo \0\n"),
            ("d.txt", b"echo d\n"),
            ("below/e.sh", b"echo e\n"),
            ("node_modules/f.sh", b"echo f\n"),
            (".git/g.sh", b"echo g\n"),
        ] {
            std::fs::write(scratch.path().join(name), text).expect("write a script");
        }
        let large = "a".repeat(usize::try_from(LARGEST_SCRIPT).expect("fits") + 1);
        std::fs::write(scratch.path().join("h.sh"), large).expect("write a script");
        let is_script: fn(&Path, &str) -> bool =
            |path, _| path.extension().is_some_and(|extension| extension == "sh");
        let found = below(scratch.path(), is_script).expect("read the directory");
        let names: Vec<_> = found
            .scripts
            .iter()
            .filter_map(|(path, _)| path.file_name()?.to_str())
            .collect();
        assert_eq!(names, ["a.sh", "b.sh", "e.sh"]);
        assert!(below(&scratch.path().join("absent"), is_script).is_err());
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
            first_line == "#!/bin/sh" || path.extension().is_some_and(|extension| extension == "sh")
        };
        let found = below(root, is_script).expect("read the directory");
        assert_eq!(found.scripts.len(), 1);
        assert_eq!(found.left_out(), 3);
        let lines = found
            .reasons()
            .join("\n")
            .replace(&root.display().to_string(), "");
        assert_eq!(
            lines,
            format!(
                "  left out: 2 scripts larger than {LARGEST_SCRIPT} bytes
    /below/large.sh ({large} bytes)
    /below/shebang ({} bytes)
  left out: 1 scripts with a NUL byte
    /nul.sh
  left out: 3 links
  left out: 2 directories named .git, node_modules or target",
                large + 10
            )
        );
    }
}
