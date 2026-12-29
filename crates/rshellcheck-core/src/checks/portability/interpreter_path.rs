//! A typing error in the path of the interpreter.
//!
//! SC9001

use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// Exactly one insertion, deletion, substitution, or adjacent transposition.
/// Directory separators must stay intact: compare components, not path bytes.
fn one_typo(a: &str, b: &str) -> bool {
    let a: Vec<_> = a.chars().collect();
    let b: Vec<_> = b.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let first = a
        .iter()
        .zip(&b)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| a.len().min(b.len()));
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Less => a[first..] == b[first + 1..],
        std::cmp::Ordering::Greater => a[first + 1..] == b[first..],
        std::cmp::Ordering::Equal => {
            a[first + 1..] == b[first + 1..]
                || (first + 1 < a.len()
                    && a[first] == b[first + 1]
                    && a[first + 1] == b[first]
                    && a[first + 2..] == b[first + 2..])
        }
    }
}

fn interpreter_suggestion(path: &str) -> Option<String> {
    const DIRECTORIES: &[&str] = &[
        "/bin",
        "/sbin",
        "/usr/bin",
        "/usr/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ];
    if !path.starts_with('/') {
        return None;
    }
    let (directory, interpreter) = path.rsplit_once('/')?;
    // A custom interpreter or an exact standard directory gives no evidence
    // of a directory typo. Never probe the checking machine's filesystem.
    let is_known = interpreter == "env" || Dialect::from_name(interpreter).is_some();
    if !is_known || DIRECTORIES.contains(&directory) {
        return None;
    }
    let components: Vec<_> = directory.split('/').collect();
    let mut candidates = DIRECTORIES.iter().filter(|candidate| {
        let expected: Vec<_> = candidate.split('/').collect();
        if components.len() != expected.len() {
            return false;
        }
        let differences: Vec<_> = components
            .iter()
            .zip(expected)
            .filter(|(a, b)| **a != *b)
            .collect();
        differences.len() == 1 && one_typo(differences[0].0, differences[0].1)
    });
    let candidate = candidates.next()?;
    // Do not choose arbitrarily when more than one standard location is near.
    if candidates.next().is_some() {
        return None;
    }
    Some(format!("{candidate}/{interpreter}"))
}

pub fn check_interpreter_path(_params: &Parameters, root: &Token, out: &mut Out) {
    root.visit_preorder(&mut |token| {
        let InnerToken::T_Script { shebang, .. } = &*token.inner else { return };
        let Some(text) = get_literal_string(shebang) else { return };
        let Some(path) = text.split_whitespace().next() else { return };
        if let Some(suggestion) = interpreter_suggestion(path) {
            warn(out, shebang.id(), 9001, &format!(
                "Possible interpreter-path typo: did you mean {suggestion}? Keep this path if it is intentional."
            ));
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::test_support::codes_in_bash;

    #[test]
    fn directory_typos_use_spelling_distance() {
        for (bad, expected) in [
            ("/use/bin/bash", "/usr/bin/bash"),
            ("/usr/bni/env", "/usr/bin/env"),
            ("/usrr/bin/sh", "/usr/bin/sh"),
            ("/ur/bin/dash", "/usr/bin/dash"),
            ("/usr/locla/bin/bash", "/usr/local/bin/bash"),
            ("/usr/local/bim/ksh", "/usr/local/bin/ksh"),
        ] {
            assert_eq!(
                crate::checks::portability::interpreter_path::interpreter_suggestion(bad)
                    .as_deref(),
                Some(expected),
                "{bad}"
            );
        }
        for valid in [
            "/opt/company/bin/bash",
            "/nix/store/abc/bin/bash",
            "/usr/bin/bash",
            "/usr/local/bin/bash",
            "/usr/custom/bash",
            "x/bin/bash",
            "usr/bin/bash",
            "/use/bin/company-shell",
        ] {
            assert_eq!(
                crate::checks::portability::interpreter_path::interpreter_suggestion(valid),
                None,
                "{valid}"
            );
        }
        assert!(crate::checks::portability::interpreter_path::one_typo(
            "bni", "bin"
        ));
        assert!(!crate::checks::portability::interpreter_path::one_typo(
            "bin", "bin"
        ));
        assert!(!crate::checks::portability::interpreter_path::one_typo(
            "company", "bin"
        ));
    }

    #[test]
    fn interpreter_typo_is_default_and_preserves_custom_paths() {
        assert!(!codes_in_bash("\n#!'/bin/sh").contains(&9001));
        let bad = "#!/use/bin/env bash\necho ok";
        assert!(codes_in_bash(bad).contains(&9001));
        assert!(
            !codes_in_bash("#!/use/bin/env bash\n# shellcheck disable=9001\necho ok")
                .contains(&9001)
        );
        for path in [
            "/usr/bin/env bash",
            "/opt/custom/bash",
            "/use/bin/custom-shell",
            "/nix/store/custom/bin/bash",
        ] {
            assert!(!codes_in_bash(&format!("#!{path}\necho ok")).contains(&9001));
        }
    }
}
