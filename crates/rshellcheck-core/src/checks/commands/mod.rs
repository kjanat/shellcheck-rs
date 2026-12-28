//! Port of `ShellCheck.Checks.Commands`: per-command checks, registered in the
//! order of the Haskell `commandChecks` list.

pub(crate) mod alias;
pub(crate) mod cd;
pub(crate) mod chmod;
pub(crate) mod cp_mv_ln;
pub(crate) mod declare_and_export;
pub(crate) mod echo;
pub(crate) mod eval;
pub(crate) mod exec;
pub(crate) mod exit_and_return;
pub(crate) mod expr;
pub(crate) mod find;
pub(crate) mod getopts;
pub(crate) mod glob_as_an_option;
pub(crate) mod grep;
pub(crate) mod hidden_exit_status;
pub(crate) mod let_command;
pub(crate) mod mkdir;
pub(crate) mod not_a_command;
pub(crate) mod printf;
pub(crate) mod read;
pub(crate) mod rm;
pub(crate) mod runs_the_output;
pub(crate) mod set;
pub(crate) mod source;
pub(crate) mod ssh;
pub(crate) mod su;
pub(crate) mod sudo;
pub(crate) mod tempfile;
pub(crate) mod time;
pub(crate) mod tr;
pub(crate) mod trap;
pub(crate) mod unreachable;
pub(crate) mod unset;
pub(crate) mod which;
pub(crate) mod xargs;

use std::collections::HashMap;

use crate::checks::finding::Out;
use crate::checks::registry::Check;
use crate::checks::registry::Checker;
use crate::facts::context::Parameters;
use crate::interface::PositionedComment;
use crate::script::literals::basename;
use crate::script::literals::get_literal_string;
use crate::script::literals::only_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::known_commands::PRIVILEGE_ELEVATION_COMMANDS;
use crate::shells::known_commands::declaring_commands;

use crate::checks::commands::alias::check_aliases_expand_early;
use crate::checks::commands::alias::check_aliases_uses_args;
use crate::checks::commands::chmod::check_chmod_dashr;
use crate::checks::commands::cp_mv_ln::check_cp_arguments;
use crate::checks::commands::cp_mv_ln::check_ln_arguments;
use crate::checks::commands::cp_mv_ln::check_mv_arguments;
use crate::checks::commands::declare_and_export::check_arg_comparison;
use crate::checks::commands::declare_and_export::check_backreferencing_declaration;
use crate::checks::commands::declare_and_export::check_exported_expansions;
use crate::checks::commands::declare_and_export::check_local_scope;
use crate::checks::commands::declare_and_export::check_masked_returns;
use crate::checks::commands::declare_and_export::check_multiple_declaring;
use crate::checks::commands::echo::check_unquoted_echo_spaces;
use crate::checks::commands::echo::check_unused_echo_escapes;
use crate::checks::commands::echo::check_uuoe_cmd;
use crate::checks::commands::eval::check_eval_array;
use crate::checks::commands::exit_and_return::check_exit;
use crate::checks::commands::exit_and_return::check_return;
use crate::checks::commands::expr::check_expr;
use crate::checks::commands::find::check_find_action_precedence;
use crate::checks::commands::find::check_find_exec_with_single_argument;
use crate::checks::commands::find::check_find_name_glob;
use crate::checks::commands::find::check_find_redirections;
use crate::checks::commands::find::check_find_without_path;
use crate::checks::commands::find::check_injectable_find_sh;
use crate::checks::commands::getopts::check_while_getopts_case;
use crate::checks::commands::grep::check_deprecated_egrep;
use crate::checks::commands::grep::check_deprecated_fgrep;
use crate::checks::commands::grep::check_egrep_sends_pipefail;
use crate::checks::commands::grep::check_fgrep_sends_pipefail;
use crate::checks::commands::grep::check_grep_re;
use crate::checks::commands::grep::check_grep_sends_pipefail;
use crate::checks::commands::let_command::check_let_usage;
use crate::checks::commands::mkdir::check_mkdir_dash_pm;
use crate::checks::commands::printf::check_printf_var;
use crate::checks::commands::read::check_read_expansions;
use crate::checks::commands::rm::check_catastrophic_rm;
use crate::checks::commands::set::check_set_assignment;
use crate::checks::commands::source::check_source_args;
use crate::checks::commands::ssh::check_ssh_command_string;
use crate::checks::commands::su::check_interactive_su;
use crate::checks::commands::sudo::check_sudo_args;
use crate::checks::commands::sudo::check_sudo_redirect;
use crate::checks::commands::tempfile::check_deprecated_tempfile;
use crate::checks::commands::time::check_time_parameters;
use crate::checks::commands::time::check_timed_command;
use crate::checks::commands::tr::check_tr;
use crate::checks::commands::trap::check_nonportable_signals;
use crate::checks::commands::trap::check_trap_quotes;
use crate::checks::commands::trap::withheld_trap_quotes;
use crate::checks::commands::unset::check_unset_globs;
use crate::checks::commands::xargs::check_xargs_dashi;
use CommandName::Basename;
use CommandName::Exactly;

/// `CommandName`: how a command check is keyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandName {
    Exactly(&'static str),
    Basename(&'static str),
}

/// The body of a command check: Haskell's `Token -> Analysis`, given the
/// effective command token.
type CommandBody = Box<dyn Fn(&Parameters, &Token, &mut Out)>;

/// `CommandCheck name f`: runs `f` on the effective command token whenever
/// `checkCommand` would dispatch a simple command to `name`.
pub(crate) struct CommandCheck {
    name: CommandName,
    f: CommandBody,
}

impl CommandCheck {
    pub(crate) fn new(
        name: CommandName,
        f: impl Fn(&Parameters, &Token, &mut Out) + 'static,
    ) -> Self {
        Self {
            name,
            f: Box::new(f),
        }
    }
}

impl Check for CommandCheck {
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        let Some(route) = route(t) else { return };
        if self.name.matches(&route) {
            (self.f)(params, route.token(t), out);
        }
    }
}

impl CommandName {
    /// Whether a check keyed by `self` receives the command `route` describes.
    fn matches(self, route: &Route) -> bool {
        match self {
            Exactly(e) => route.exact && route.name == e,
            Basename(b) => route.base && route.name == b,
        }
    }
}

/// Where `checkCommand` sends a simple command: the one name it looks up and
/// which of the two key kinds (`Exactly`, `Basename`) it looks it up under.
struct Route {
    name: String,
    exact: bool,
    base: bool,
    /// For `builtin x ..`: the command with the `builtin` word dropped.
    rewritten: Option<Token>,
}

impl Route {
    /// The token the check bodies receive: `t`, or its `builtin`-less rewrite.
    fn token<'a>(&'a self, t: &'a Token) -> &'a Token {
        self.rewritten.as_ref().unwrap_or(t)
    }
}

/// `checkCommand`: the routing of the simple command `t`, if it has a literal
/// command name. A `/path/cmd` dispatches only to `Basename cmd`;
/// `builtin x ..` dispatches only to `Exactly x`, with the command rewritten to
/// drop the `builtin` word; any other literal name dispatches to both
/// `Exactly name` and `Basename name`.
fn route(t: &Token) -> Option<Route> {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return None;
    };
    let literal = get_literal_string(words.first()?)?;
    if literal.contains('/') {
        return Some(Route {
            name: basename(&literal),
            exact: false,
            base: true,
            rewritten: None,
        });
    }
    if literal == "builtin" && words.len() >= 2 {
        return Some(Route {
            name: only_literal_string(&words[1]),
            exact: true,
            base: false,
            rewritten: Some(Token::new(
                t.id(),
                InnerToken::T_SimpleCommand {
                    assignments: assignments.clone(),
                    words: words[1..].to_vec(),
                },
            )),
        });
    }
    Some(Route {
        name: literal,
        exact: true,
        base: true,
        rewritten: None,
    })
}

/// `buildCommandMap` + `checkCommand`: every command check, in one node check.
/// A name maps to its checks in registration order, whether they are keyed [`Exactly`] or [`Basename`].
#[derive(Default)]
pub(crate) struct CommandTable {
    by_name: HashMap<&'static str, Vec<CommandCheck>>,
}

impl CommandTable {
    pub(crate) fn add(&mut self, check: CommandCheck) {
        let (Exactly(n) | Basename(n)) = check.name;
        self.by_name.entry(n).or_default().push(check);
    }
}

impl Check for CommandTable {
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        let Some(route) = route(t) else { return };
        let Some(checks) = self.by_name.get(route.name.as_str()) else {
            return;
        };
        let te = route.token(t);
        for c in checks {
            if c.name.matches(&route) {
                (c.f)(params, te, out);
            }
        }
    }
}

/// Every command check, in the order of the Haskell `commandChecks` list.
fn all_checks() -> Vec<CommandCheck> {
    let mut checks = vec![
        check_tr(),
        check_find_name_glob(),
        check_expr(),
        check_grep_re(),
        check_trap_quotes(),
        check_return(),
        check_exit(),
        check_find_exec_with_single_argument(),
        check_unused_echo_escapes(),
        check_injectable_find_sh(),
        check_find_action_precedence(),
        check_mkdir_dash_pm(),
        check_nonportable_signals(),
        check_interactive_su(),
        check_ssh_command_string(),
        check_printf_var(),
        check_uuoe_cmd(),
        check_set_assignment(),
        check_exported_expansions(),
        check_aliases_uses_args(),
        check_aliases_expand_early(),
        check_unset_globs(),
        check_find_without_path(),
        check_time_parameters(),
        check_timed_command(),
        check_local_scope(),
        check_deprecated_tempfile(),
        check_deprecated_egrep(),
        check_deprecated_fgrep(),
        check_while_getopts_case(),
        check_catastrophic_rm(),
        check_let_usage(),
        check_mv_arguments(),
        check_cp_arguments(),
        check_ln_arguments(),
        check_find_redirections(),
        check_read_expansions(),
        check_source_args(),
        check_chmod_dashr(),
        check_xargs_dashi(),
        check_unquoted_echo_spaces(),
        check_eval_array(),
        check_grep_sends_pipefail(),
        check_egrep_sends_pipefail(),
        check_fgrep_sends_pipefail(),
    ];
    // ++ map checkArgComparison ("alias" : declaringCommands)
    for cmd in std::iter::once("alias").chain(declaring_commands()) {
        checks.push(check_arg_comparison(cmd));
    }
    // ++ map checkMaskedReturns declaringCommands
    for cmd in declaring_commands() {
        checks.push(check_masked_returns(cmd));
    }
    // ++ map checkMultipleDeclaring declaringCommands
    for cmd in declaring_commands() {
        checks.push(check_multiple_declaring(cmd));
    }
    // ++ map checkBackreferencingDeclaration declaringCommands
    for cmd in declaring_commands() {
        checks.push(check_backreferencing_declaration(cmd));
    }
    // ++ map checkSudoArgs privilegeElevationCommands
    for cmd in PRIVILEGE_ELEVATION_COMMANDS.iter().copied() {
        checks.push(check_sudo_args(cmd));
    }
    // ++ map checkSudoRedirect privilegeElevationCommands
    for cmd in PRIVILEGE_ELEVATION_COMMANDS.iter().copied() {
        checks.push(check_sudo_redirect(cmd));
    }
    checks
}

/// The SC2064 warnings the port withholds for trap actions whose plain
/// variables its analysis judges stable.
#[must_use]
pub fn withheld_trap_warnings(params: &Parameters) -> Vec<PositionedComment> {
    let check = withheld_trap_quotes();
    crate::checker::findings_of(params, |out| {
        params
            .root
            .visit_preorder(&mut |t| check.run(params, t, out));
    })
}

/// `getChecker commandChecks`: adds every command check to `c` as one node check.
pub fn register(c: &mut Checker) {
    let mut table = CommandTable::default();
    for check in all_checks() {
        table.add(check);
    }
    c.node(table);
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::checks::finding::Out;
    use crate::checks::finding::style;
    use crate::facts::commands::get_generic_opts;
    use crate::facts::commands::get_opts;
    use crate::script::tree::Id;
    use crate::test_support::collect;

    type Opts = Vec<(String, (Token, Token))>;

    fn check_get_opts(
        s: &str,
        flags: &[&str],
        args: &[&str],
        f: impl Fn(&[Token]) -> Option<Opts>,
    ) {
        let tokens: Vec<Token> = s
            .split_whitespace()
            .map(|w| Token::new(Id(0), InnerToken::T_Literal(w.to_string())))
            .collect();
        let opts = f(&tokens).unwrap_or_default();
        let actual_flags: Vec<String> = opts
            .iter()
            .map(|(flag, _)| flag.clone())
            .filter(|flag| !flag.is_empty())
            .collect();
        let actual_args: Vec<String> = opts
            .iter()
            .filter(|(flag, _)| flag.is_empty())
            .map(|(_, (_, x))| only_literal_string(x))
            .collect();
        assert_eq!(actual_flags, flags);
        assert_eq!(actual_args, args);
    }

    fn opts(
        gnu: bool,
        arbitrary: bool,
        spec: &str,
        longopts: &[(&str, bool)],
    ) -> impl Fn(&[Token]) -> Option<Opts> {
        let spec = spec.to_string();
        let longopts: Vec<(String, bool)> = longopts
            .iter()
            .map(|(n, b)| ((*n).to_string(), *b))
            .collect();
        move |args| get_opts(gnu, arbitrary, &spec, &longopts, args)
    }

    fn generic() -> impl Fn(&[Token]) -> Option<Opts> {
        |args| Some(get_generic_opts(args))
    }

    #[test]
    fn prop_checkGetOptsS1() {
        check_get_opts("-f x", &["f"], &[], opts(true, true, "f:", &[]));
    }

    #[test]
    fn prop_checkGetOptsS2() {
        check_get_opts("-fx", &["f"], &[], opts(true, true, "f:", &[]));
    }

    #[test]
    fn prop_checkGetOptsS3() {
        check_get_opts("-f -x", &["f", "x"], &[], opts(true, true, "fx", &[]));
    }

    #[test]
    fn prop_checkGetOptsS4() {
        check_get_opts("-f -x", &["f"], &[], opts(true, true, "f:", &[]));
    }

    #[test]
    fn prop_checkGetOptsS5() {
        check_get_opts("-fx", &[], &[], opts(true, true, "fx:", &[]));
    }

    #[test]
    fn prop_checkGenericOptsS1() {
        check_get_opts("-f x", &["f"], &[], generic());
    }

    #[test]
    fn prop_checkGenericOptsS2() {
        check_get_opts("-abc x", &["a", "b", "c"], &[], generic());
    }

    #[test]
    fn prop_checkGenericOptsS3() {
        check_get_opts("-abc -x", &["a", "b", "c", "x"], &[], generic());
    }

    #[test]
    fn prop_checkGenericOptsS4() {
        check_get_opts("-x", &["x"], &[], generic());
    }

    #[test]
    fn prop_checkGetOptsL1() {
        check_get_opts(
            "--foo=bar baz",
            &["foo"],
            &["baz"],
            opts(true, false, "", &[("foo", true)]),
        );
    }

    #[test]
    fn prop_checkGetOptsL2() {
        check_get_opts(
            "--foo bar baz",
            &["foo"],
            &["baz"],
            opts(true, false, "", &[("foo", true)]),
        );
    }

    #[test]
    fn prop_checkGetOptsL3() {
        check_get_opts("--foo baz", &["foo"], &["baz"], opts(true, true, "", &[]));
    }

    #[test]
    fn prop_checkGetOptsL4() {
        check_get_opts("--foo baz", &[], &[], opts(true, false, "", &[]));
    }

    #[test]
    fn prop_checkGenericOptsL1() {
        check_get_opts("--foo=bar", &["foo"], &[], generic());
    }

    #[test]
    fn prop_checkGenericOptsL2() {
        check_get_opts("--foo bar", &["foo"], &["bar"], generic());
    }

    #[test]
    fn prop_checkGenericOptsL3() {
        check_get_opts("-x --foo", &["x", "foo"], &[], generic());
    }

    #[test]
    fn prop_checkGetOptsT1() {
        check_get_opts("-a x -b", &["a", "b"], &["x"], opts(true, true, "ab", &[]));
    }

    #[test]
    fn prop_checkGetOptsT2() {
        check_get_opts(
            "-a x -b",
            &["a"],
            &["x", "-b"],
            opts(false, true, "ab", &[]),
        );
    }

    #[test]
    fn prop_checkGetOptsT3() {
        check_get_opts("-a -- -b", &["a"], &["-b"], opts(true, true, "ab", &[]));
    }

    #[test]
    fn prop_checkGetOptsT4() {
        check_get_opts("-a -- -b", &["a", "b"], &[], opts(true, true, "a:b", &[]));
    }

    #[test]
    fn prop_checkGenericOptsT1() {
        check_get_opts("-x -- -y", &["x"], &["-y"], generic());
    }

    #[test]
    fn prop_checkGenericOptsT2() {
        check_get_opts("-xy --", &["x", "y"], &[], generic());
    }

    /// One check per entry of `all_checks`, each a node check of its own and
    /// running its own `dispatch`: how the checks were registered before the table.
    struct Separately(Vec<CommandCheck>);

    impl Check for Separately {
        fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
            for c in &self.0 {
                c.run(params, t, out);
            }
        }
    }

    fn emitting(name: CommandName, code: i64) -> CommandCheck {
        CommandCheck::new(name, move |_, t, out| style(out, t.id(), code, "x"))
    }

    fn sequence(table: CommandTable, script: &str) -> Vec<i64> {
        collect(table, script)
            .iter()
            .map(|c| c.comment.code)
            .collect()
    }

    fn table(checks: Vec<CommandCheck>) -> CommandTable {
        let mut t = CommandTable::default();
        for c in checks {
            t.add(c);
        }
        t
    }

    #[test]
    fn checks_on_one_name_run_in_registration_order() {
        // `Exactly` and `Basename` on one name interleave as registered, and a check on another name does not run.
        let checks = || {
            vec![
                emitting(Basename("foo"), 1),
                emitting(Exactly("bar"), 9),
                emitting(Exactly("foo"), 2),
                emitting(Basename("foo"), 3),
            ]
        };
        assert_eq!(sequence(table(checks()), "foo a"), [1, 2, 3]);
        assert_eq!(sequence(table(checks()), "/usr/bin/foo a"), [1, 3]);
        assert_eq!(sequence(table(checks()), "builtin foo a"), [2]);
        assert_eq!(sequence(table(checks()), "builtin /bin/foo a"), []);
        assert_eq!(sequence(table(checks()), "FOO=1 foo"), [1, 2, 3]);
        assert_eq!(sequence(table(checks()), "$foo a"), []);
        assert_eq!(sequence(table(checks()), "foobar"), []);
    }

    #[test]
    fn table_agrees_with_separate_checks() {
        let scripts = [
            "export a=$a b",
            "local x=1; declare y=$x z=$y",
            "builtin export a=$a b",
            "/bin/export a",
            "sudo -u root ls > f",
            "builtin sudo ls",
            "/usr/bin/sudo cmd >> f",
            "find . -name *.c -exec rm {} ;",
            "builtin return 5; return 1; exit 300",
            "tr a-z A-Z; /usr/bin/tr a-z A-Z; builtin tr a b",
            "echo $(tempfile) | egrep x; fgrep y",
            "let x=1; read $x; unset a*; trap 'a' SIG",
            "alias a=b; alias c='echo $1'; mv a; cp a; ln a",
            "builtin; builtin builtin trap 'x' INT; builtin $x return",
            "rm -rf /; chmod -R 777 /; xargs -i echo; time -p ls; ssh h 'x'",
        ];
        let mut emitted = 0;
        for s in scripts {
            let mut t = CommandTable::default();
            for c in all_checks() {
                t.add(c);
            }
            let a = collect(t, s);
            let b = collect(Separately(all_checks()), s);
            let key = |o: &Out| {
                o.iter()
                    .map(|c| (c.id, c.comment.code, c.comment.message.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(key(&a), key(&b), "{s}");
            emitted += a.len();
        }
        assert!(emitted > 10, "the scripts must exercise the checks");
    }
}
