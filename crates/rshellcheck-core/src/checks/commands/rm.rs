//! `rm -r` that can delete a system directory.
//!
//! SC2114, SC2115

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::words::brace_expand;
use crate::facts::words::is_glob;
use crate::script::commands::arguments;
use crate::script::commands::get_all_flags;
use crate::script::literals::get_literal_string_ext;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

pub fn check_catastrophic_rm() -> CommandCheck {
    CommandCheck::new(Basename("rm"), |_params, t, out| {
        let recursive = get_all_flags(t)
            .iter()
            .any(|(_, f)| f == "r" || f == "R" || f == "recursive");
        let important = important_paths();
        // `mapM_ (mapM_ (checkWord recursive) . braceExpand) $ arguments t`
        for arg in arguments(t) {
            for word in brace_expand(arg) {
                if recursive || is_glob(&word) {
                    check_rm_word(&word, &important, out);
                }
            }
        }
    })
}

fn important_paths() -> Vec<String> {
    let paths = [
        "",
        "/bin",
        "/etc",
        "/home",
        "/mnt",
        "/usr",
        "/usr/share",
        "/usr/local",
        "/var",
        "/lib",
        "/dev",
        "/media",
        "/boot",
        "/lib64",
        "/usr/bin",
        "/opt",
        "/proc",
        "/root",
        "/run",
        "/sbin",
        "/srv",
        "/sys",
        "/usr/include",
        "/usr/lib",
        "/usr/libexec",
        "/usr/lib64",
        "/usr/sbin",
    ];
    let suffixes = ["", "/", "/*", "/*/*"];
    let mut out = vec![];
    for x in suffixes {
        for p in paths {
            let s = format!("{p}{x}");
            if !s.is_empty() {
                out.push(s);
            }
        }
    }
    out
}

/// `skipRepeating c`: collapse consecutive runs of `c` down to a single `c`.
fn skip_repeating(c: char, s: &str) -> String {
    let mut out = String::new();
    let mut prev_was_c = false;
    for ch in s.chars() {
        if ch == c && prev_was_c {
            continue;
        }
        out.push(ch);
        prev_was_c = ch == c;
    }
    out
}

fn fix_path(filename: &str) -> String {
    let normalized = skip_repeating('/', &skip_repeating('*', filename));
    if normalized == "/" {
        normalized
    } else {
        canonicalize(normalized.trim_end_matches('/'))
    }
}

// Lexically resolve "." and ".." components so that e.g. "/./etc",
// "/etc/../etc" and "/*/../etc" are recognized. A ".." pops the nearest
// previous segment, glob or concrete: "/*" expands to top-level entries
// "/name", so "/name/../etc" is exactly "/etc". Only a leading ".." of a
// relative path survives, since there is nothing above it to pop.
fn canonicalize(path: &str) -> String {
    let mut done: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match (seg, done.last().copied()) {
            (".", _) | ("..", Some("")) => {}
            ("..", Some(top)) if top != ".." => {
                done.pop();
            }
            _ => done.push(seg),
        }
    }
    if done == [""] && path.starts_with('/') {
        "/".to_string()
    } else {
        done.join("/")
    }
}

/// `getPotentialPath = getLiteralStringExt f` where globs contribute their glob
/// text and `${var}` contributes "" (unless it has a `:?`/`:-`/`:=` default).
fn get_potential_path(token: &Token) -> Option<String> {
    get_literal_string_ext(token, &|inner: &InnerToken| match inner {
        InnerToken::T_Glob(s) => Some(s.clone()),
        // `checkCatastrophicRm` brace-expands each argument first, so a
        // `T_BraceExpansion` node never reaches `getPotentialPath`; the faithful
        // fallback treats everything unlisted as "".
        InnerToken::T_DollarBraced { op, .. } => {
            let var = get_literal_string_ext(op, &|_| Some(String::new())).unwrap_or_default();
            if var.contains(":?") || var.contains(":-") || var.contains(":=") {
                None
            } else {
                Some(String::new())
            }
        }
        _ => Some(String::new()),
    })
}

fn check_rm_word(token: &Token, important: &[String], out: &mut Out) {
    match get_literal_string_ext(token, &|inner| match inner {
        InnerToken::T_Glob(pattern) => Some(pattern.clone()),
        _ => None,
    }) {
        Some(s) => {
            if important.iter().any(|p| p == &fix_path(&s)) {
                warn(
                    out,
                    token.id(),
                    2114,
                    "Warning: deletes a system directory.",
                );
            }
        }
        None => {
            if let Some(filename) = get_potential_path(token) {
                let path = fix_path(&filename);
                if important.iter().any(|p| p == &path) {
                    warn(
                        out,
                        token.id(),
                        2115,
                        &format!("Use \"${{var:?}}\" to ensure this never expands to {path} ."),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_catastrophic_rm;
    use crate::test_support::codes;
    use crate::test_support::emits;

    #[test]
    fn prop_checkCatastrophicRm1() {
        assert!(emits(check_catastrophic_rm(), "rm -r $1/$2"));
    }

    #[test]
    fn prop_checkCatastrophicRm2() {
        assert!(emits(check_catastrophic_rm(), "rm -r /home/$foo"));
    }

    #[test]
    fn prop_checkCatastrophicRm3() {
        assert!(!emits(check_catastrophic_rm(), "rm -r /home/${USER:?}/*"));
    }

    #[test]
    fn prop_checkCatastrophicRm4() {
        assert!(emits(check_catastrophic_rm(), "rm -fr /home/$(whoami)/*"));
    }

    #[test]
    fn prop_checkCatastrophicRm5() {
        assert!(!emits(
            check_catastrophic_rm(),
            "rm -r /home/${USER:-thing}/*"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm6() {
        assert!(emits(
            check_catastrophic_rm(),
            "rm --recursive /etc/*$config*"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm8() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /home"));
    }

    #[test]
    fn prop_checkCatastrophicRm10() {
        assert!(!emits(
            check_catastrophic_rm(),
            "rm -r \"${DIR}\"/{.gitignore,.gitattributes,ci}"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm11() {
        assert!(emits(check_catastrophic_rm(), "rm -r /{bin,sbin}/$exec"));
    }

    #[test]
    fn prop_checkCatastrophicRm12() {
        assert!(emits(
            check_catastrophic_rm(),
            "rm -r /{{usr,},{bin,sbin}}/$exec"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm13() {
        assert!(!emits(
            check_catastrophic_rm(),
            "rm -r /{{a,b},{c,d}}/$exec"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm13A() {
        assert!(emits(
            check_catastrophic_rm(),
            "rm -rf /usr /lib/nvidia-current/xorg/xorg"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm13B() {
        assert!(emits(check_catastrophic_rm(), "rm -rf \"$STEAMROOT/\"*"));
    }

    #[test]
    fn prop_checkCatastrophicRm13C() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /boot/*"));
    }

    #[test]
    fn prop_checkCatastrophicRm14() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /./etc"));
    }

    #[test]
    fn prop_checkCatastrophicRm15() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /etc/../etc"));
    }

    #[test]
    fn prop_checkCatastrophicRm16() {
        assert!(!emits(check_catastrophic_rm(), "rm -rf /usr/local/../etc"));
    }

    #[test]
    fn prop_checkCatastrophicRm17() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /etc/.."));
    }

    #[test]
    fn prop_checkCatastrophicRm18() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /./etc/*"));
    }

    #[test]
    fn prop_checkCatastrophicRm19() {
        assert!(!emits(check_catastrophic_rm(), "rm -rf /etc/*/../foo"));
    }

    #[test]
    fn prop_checkCatastrophicRm20() {
        assert!(emits(check_catastrophic_rm(), "rm -rf \"$x/../etc\""));
    }

    #[test]
    fn prop_checkCatastrophicRm21() {
        assert!(!emits(check_catastrophic_rm(), "rm -rf ../etc"));
    }

    #[test]
    fn prop_checkCatastrophicRm22() {
        assert!(!emits(check_catastrophic_rm(), "rm -rf foo/../etc"));
    }

    #[test]
    fn prop_checkCatastrophicRm23() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /etc/./"));
    }

    #[test]
    fn prop_checkCatastrophicRm24() {
        assert!(emits(check_catastrophic_rm(), "rm -rf /*/../etc/"));
    }

    #[test]
    fn prop_checkCatastrophicRm25() {
        assert!(!emits(check_catastrophic_rm(), "rm -rf /etc/*/../etc"));
    }

    #[test]
    fn prop_checkCatastrophicRm26() {
        assert!(!emits(
            check_catastrophic_rm(),
            "rm -rf /usr/*/../local/etc"
        ));
    }

    #[test]
    fn prop_checkCatastrophicRm27() {
        assert!(emits(check_catastrophic_rm(), "rm /bin/*"));
    }

    #[test]
    fn prop_checkCatastrophicRm28() {
        assert!(!emits(check_catastrophic_rm(), "rm /bin"));
    }

    #[test]
    fn prop_checkCatastrophicRm29() {
        assert!(!emits(check_catastrophic_rm(), "rm '/bin/*'"));
    }

    #[test]
    fn prop_checkCatastrophicRm30() {
        assert!(!emits(check_catastrophic_rm(), "rm /home/$foo"));
    }

    #[test]
    fn prop_checkCatastrophicRm31() {
        assert!(emits(check_catastrophic_rm(), "rm /home/*$foo*"));
    }

    #[test]
    fn catastrophic_rm_fhs_paths_and_globs() {
        for directory in [
            "/boot",
            "/opt",
            "/proc",
            "/root",
            "/run",
            "/sbin",
            "/srv",
            "/sys",
            "/usr/include",
            "/usr/lib",
            "/usr/libexec",
            "/usr/lib64",
            "/usr/sbin",
        ] {
            for suffix in ["", "/*", "/*/*"] {
                assert_eq!(
                    codes(
                        check_catastrophic_rm(),
                        &format!("rm -rf {directory}{suffix}")
                    ),
                    vec![2114]
                );
            }
        }
        assert!(!emits(check_catastrophic_rm(), "rm -rf /opt/my-app"));
        assert!(emits(check_catastrophic_rm(), "rm /boot/*"));
        assert!(!emits(check_catastrophic_rm(), "rm /boot"));
    }
}
