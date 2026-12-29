//! What FreeBSD and NetBSD `sh` have and do.
use crate::shells::any_sh;
use crate::shells::any_sh::AnySh;
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::feature::Feature;
use crate::shells::feature::Support;
use crate::shells::shell::LeftOpen;
use crate::shells::shell::Shell;

/// FreeBSD and NetBSD `sh`. They get the answers of any `sh`, as no run has these details of them, but
/// for `echo`.
pub struct BsdSh;

const BUILTINS: Builtins = Builtins {
    // `bin/sh/bltin/echo.c` of both was run.
    echo_flags: EchoFlags::OneOf("ne"),
    ..any_sh::BUILTINS
};

impl Shell for BsdSh {
    fn support(&self, feature: Feature) -> Support {
        AnySh.support(feature)
    }

    fn builtins(&self) -> Option<&'static Builtins> {
        Some(&BUILTINS)
    }

    fn sets_the_array(&self, name: &str) -> bool {
        AnySh.sets_the_array(name)
    }

    fn own_variables(&self) -> &'static [&'static str] {
        AnySh.own_variables()
    }

    fn options_by_their_start(&self) -> Option<&'static [&'static str]> {
        AnySh.options_by_their_start()
    }

    fn lacks(&self, code: i64) -> Option<bool> {
        AnySh.lacks(code)
    }

    fn left_open(&self, in_backticks: bool) -> LeftOpen {
        AnySh.left_open(in_backticks)
    }
}
