//! The scripts below a directory, for the modes that read real ones.

use std::path::Path;
use std::path::PathBuf;

use rshellcheck_core::interface::decode_bytes;

/// A file above this size is generated shell more often than a script.
const LARGEST_SCRIPT: u64 = 300_000;

/// The scripts below `directory`, sorted by path: the files that `is_script` accepts by their
/// path and first line. A directory further down that can't be read gets a line in the output.
pub fn below(
    directory: &Path,
    is_script: fn(&Path, &str) -> bool,
) -> Result<Vec<(PathBuf, String)>, String> {
    let mut found = Vec::new();
    collect(directory, is_script, &mut found)
        .map_err(|error| format!("read {}: {error}", directory.display()))?;
    Ok(found)
}

fn collect(
    directory: &Path,
    is_script: fn(&Path, &str) -> bool,
    found: &mut Vec<(PathBuf, String)>,
) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let name = entry.file_name();
            if !["node_modules", "target", ".git"]
                .iter()
                .any(|skipped| name == *skipped)
            {
                collect(&path, is_script, found)
                    .unwrap_or_else(|error| println!("skipped {}: {error}", path.display()));
            }
        } else if kind.is_file()
            && entry
                .metadata()
                .is_ok_and(|metadata| metadata.len() <= LARGEST_SCRIPT)
            && let Ok(bytes) = std::fs::read(&path)
            && !bytes.contains(&0)
        {
            let text = decode_bytes(&bytes);
            if is_script(&path, text.lines().next().unwrap_or_default()) {
                found.push((path, text));
            }
        }
    }
    Ok(())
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
            .iter()
            .filter_map(|(path, _)| path.file_name()?.to_str())
            .collect();
        assert_eq!(names, ["a.sh", "b.sh", "e.sh"]);
        assert!(below(&scratch.path().join("absent"), is_script).is_err());
    }
}
