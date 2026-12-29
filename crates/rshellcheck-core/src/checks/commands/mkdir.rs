//! `mkdir -pm`, which gives only the last directory the mode.
//!
//! SC2174

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Basename;
use crate::checks::finding::warn;
use crate::script::commands::arguments;
use crate::script::commands::get_all_flags;
use crate::script::literals::get_literal_string;
use crate::script::tree::Token;

pub fn check_mkdir_dash_pm() -> CommandCheck {
    CommandCheck::new(Basename("mkdir"), |_params, t, out| {
        let flags = get_all_flags(t);
        let has_dash_p = flags.iter().any(|(_, f)| f == "p" || f == "parents");
        let dash_m = flags.iter().find(|(_, f)| f == "m" || f == "mode");
        if !has_dash_p {
            return;
        }
        let Some(dash_m) = dash_m else {
            return;
        };
        // guard: any couldHaveSubdirs (drop 1 $ arguments t)
        let args = arguments(t);
        let tail = if args.len() > 1 { &args[1..] } else { &[][..] };
        if tail.iter().any(could_have_subdirs) {
            warn(
                out,
                dash_m.0.id(),
                2174,
                "When used with -p, -m only applies to the deepest directory.",
            );
        }
    })
}

/// `re = ^(\.\.?/)+[^/]+$` — one-or-more `../`/`./` segments then a single
/// non-slash path component.
fn matches_dotdot_re(name: &str) -> bool {
    let mut s = name;
    let mut count = 0usize;
    loop {
        if let Some(r) = s.strip_prefix("../") {
            s = r;
            count += 1;
        } else if let Some(r) = s.strip_prefix("./") {
            s = r;
            count += 1;
        } else {
            break;
        }
    }
    count >= 1 && !s.is_empty() && !s.contains('/')
}

fn could_have_subdirs(t: &Token) -> bool {
    get_literal_string(t).is_none_or(|name| name.contains('/') && !matches_dotdot_re(&name))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_mkdir_dash_pm;
    use crate::test_support::emits;

    #[test]
    fn prop_checkMkdirDashPM0() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM1() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir -pm 0755 $dir"));
    }

    #[test]
    fn prop_checkMkdirDashPM2() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir -vpm 0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM3() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir -pm 0755 -v a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM4() {
        assert!(emits(
            check_mkdir_dash_pm(),
            "mkdir --parents --mode=0755 a/b"
        ));
    }

    #[test]
    fn prop_checkMkdirDashPM5() {
        assert!(emits(
            check_mkdir_dash_pm(),
            "mkdir --parents --mode 0755 a/b"
        ));
    }

    #[test]
    fn prop_checkMkdirDashPM6() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir -p --mode=0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM7() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir --parents -m 0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM8() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -p a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM9() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -m 0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM10() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM11() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir --parents a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM12() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir --mode=0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM13() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir_func -pm 0755 a/b"));
    }

    #[test]
    fn prop_checkMkdirDashPM14() {
        assert!(!emits(
            check_mkdir_dash_pm(),
            "mkdir -p -m 0755 singlelevel"
        ));
    }

    #[test]
    fn prop_checkMkdirDashPM15() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 ../bin"));
    }

    #[test]
    fn prop_checkMkdirDashPM16() {
        assert!(emits(
            check_mkdir_dash_pm(),
            "mkdir -p -m 0755 ../bin/laden"
        ));
    }

    #[test]
    fn prop_checkMkdirDashPM17() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 ./bin"));
    }

    #[test]
    fn prop_checkMkdirDashPM18() {
        assert!(emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 ./bin/laden"));
    }

    #[test]
    fn prop_checkMkdirDashPM19() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 ./../bin"));
    }

    #[test]
    fn prop_checkMkdirDashPM20() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 .././bin"));
    }

    #[test]
    fn prop_checkMkdirDashPM21() {
        assert!(!emits(check_mkdir_dash_pm(), "mkdir -p -m 0755 ../../bin"));
    }
}
