//! Port of `ShellCheck.Checks.ShellSupport`: dialect-specific checks ([`ForShell`]).
use crate::analyzer_lib::Check;
use crate::analyzer_lib::Checker;
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::arguments;
use crate::analyzer_lib::err;
use crate::analyzer_lib::get_closest_command;
use crate::analyzer_lib::get_leading_flags;
use crate::analyzer_lib::style;
use crate::analyzer_lib::warn;
use crate::ast::AssignmentMode;
use crate::ast::ConditionType;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::InnerToken::T_Arithmetic;
use crate::ast::InnerToken::T_Array;
use crate::ast::InnerToken::T_Assignment;
use crate::ast::InnerToken::T_Backticked;
use crate::ast::InnerToken::T_BraceExpansion;
use crate::ast::InnerToken::T_CoProc;
use crate::ast::InnerToken::T_Condition;
use crate::ast::InnerToken::T_DollarBraced;
use crate::ast::InnerToken::T_DollarBracket;
use crate::ast::InnerToken::T_DollarDoubleQuoted;
use crate::ast::InnerToken::T_DollarExpansion;
use crate::ast::InnerToken::T_Extglob;
use crate::ast::InnerToken::T_FdRedirect;
use crate::ast::InnerToken::T_ForArithmetic;
use crate::ast::InnerToken::T_Function;
use crate::ast::InnerToken::T_Glob;
use crate::ast::InnerToken::T_HereString;
use crate::ast::InnerToken::T_IoFile;
use crate::ast::InnerToken::T_Literal;
use crate::ast::InnerToken::T_Pipe;
use crate::ast::InnerToken::T_ProcSub;
use crate::ast::InnerToken::T_SelectIn;
use crate::ast::InnerToken::T_SimpleCommand;
use crate::ast::InnerToken::T_SourceCommand;
use crate::ast::InnerToken::TA_Binary;
use crate::ast::InnerToken::TA_Expansion;
use crate::ast::InnerToken::TA_Unary;
use crate::ast::InnerToken::TA_Variable;
use crate::ast::InnerToken::TC_Binary;
use crate::ast::InnerToken::TC_Unary;
use crate::ast::Token;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::is_flag;
use crate::ast_lib::is_glob;
use crate::ast_lib::is_only_redirection;
use crate::ast_lib::only_literal_string;
use crate::ast_lib::oversimplify_concat;
use crate::cfg::get_braced_modifier;
use crate::cfg::get_braced_reference;
use crate::cfg::is_variable_char;
use crate::cfg::is_variable_name;
use crate::dialect::Dialect;
use crate::interface::PositionedComment;
use crate::interface::Shell;

/// `ForShell shells f`: runs `f` only when the script's dialect is one of
/// `shells`.
pub(crate) struct ForShell {
    shells: &'static [Shell],
    f: fn(&Parameters, &Token, &mut Out),
}

impl ForShell {
    pub(crate) fn new(shells: &'static [Shell], f: fn(&Parameters, &Token, &mut Out)) -> Self {
        Self { shells, f }
    }
}

impl Check for ForShell {
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        if self.shells.contains(&params.shell) {
            (self.f)(params, t, out);
        }
    }
}

/// `checker`: adds the `ForShell` checks to `c` in the order of the Haskell `checks` list.
pub fn register(c: &mut Checker) {
    c.node(check_for_decimals());
    c.node(check_bashisms());
    c.node(check_echo_sed());
    c.node(check_brace_expansion_vars());
    c.node(check_multi_dimensional_arrays());
    c.node(check_multiple_bangs());
    c.node(check_bang_after_pipe());
    c.node(check_negated_unary_ops());
    // checkPS1Assignments: the Analytics.hs copy (registered there) covers it.
}

pub(super) fn check_for_decimals() -> ForShell {
    ForShell::new(
        &[Shell::Sh, Shell::Dash, Shell::BusyboxSh, Shell::Bash],
        for_decimals,
    )
}

pub(super) fn check_bashisms() -> ForShell {
    ForShell::new(&[Shell::Sh, Shell::Dash, Shell::BusyboxSh], bashism)
}

pub(super) fn check_echo_sed() -> ForShell {
    ForShell::new(&[Shell::Bash, Shell::Ksh], echo_sed)
}

pub(super) fn check_brace_expansion_vars() -> ForShell {
    ForShell::new(&[Shell::Bash], brace_expansion_vars)
}

pub(super) fn check_multi_dimensional_arrays() -> ForShell {
    ForShell::new(&[Shell::Bash], multi_dimensional_arrays)
}

pub(super) fn check_multiple_bangs() -> ForShell {
    ForShell::new(&[Shell::Dash, Shell::BusyboxSh, Shell::Sh], multiple_bangs)
}

pub(super) fn check_bang_after_pipe() -> ForShell {
    ForShell::new(
        &[Shell::Dash, Shell::BusyboxSh, Shell::Sh, Shell::Bash],
        bang_after_pipe,
    )
}

pub(super) fn check_negated_unary_ops() -> ForShell {
    ForShell::new(&[Shell::Bash], negated_unary_ops)
}

fn echo_sed(_params: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Redirecting { redirs, cmd } => {
            if redirs.iter().any(redirect_here_string) {
                let rcmd = crate::ast_lib::oversimplify(cmd);
                check_sed(t.id(), &rcmd, out);
            }
        }
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 2 => {
            let acmd = crate::ast_lib::oversimplify(&commands[0]);
            if acmd == ["echo", "${VAR}"] {
                let bcmd = crate::ast_lib::oversimplify(&commands[1]);
                check_sed(t.id(), &bcmd, out);
            }
        }
        _ => {}
    }
}

fn redirect_here_string(t: &Token) -> bool {
    matches!(&*t.inner, InnerToken::T_FdRedirect { target, .. } if matches!(&*target.inner, InnerToken::T_HereString(_)))
}

fn check_sed(id: Id, cmd: &[String], out: &mut Out) {
    let v = match cmd {
        [a, v] if a == "sed" => Some(v),
        [a, b, v] if a == "sed" && b == "-e" => Some(v),
        _ => None,
    };
    if let Some(v) = v
        && is_simple_sed(v)
    {
        style(
            out,
            id,
            2001,
            "See if you can use ${variable//search/replace} instead.",
        );
    }
}

/// Port of `isSimpleSed`: matches `^s(.)([^\n]*)g?$` and requires exactly two
/// occurrences of the delimiter in the tail.
fn is_simple_sed(s: &str) -> bool {
    if s.contains('\n') {
        return false;
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 || chars[0] != 's' {
        return false;
    }
    let delim = chars[1];
    chars[2..].iter().filter(|&&c| c == delim).count() == 2
}

fn is_busybox(p: &Parameters) -> bool {
    p.shell == Shell::BusyboxSh
}

fn is_dash(p: &Parameters) -> bool {
    p.shell == Shell::Dash || is_busybox(p)
}

/// `warnMsg`: dash/busybox -> err "In dash, X not supported.", sh -> warn
/// "In POSIX sh, X undefined."
fn warn_msg(out: &mut Out, p: &Parameters, id: Id, code: i64, s: &str) {
    if is_dash(p) {
        err(out, id, code, &format!("In dash, {s} not supported."));
    } else {
        warn(out, id, code, &format!("In POSIX sh, {s} undefined."));
    }
}

fn for_decimals(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TA_Expansion(_) = &*t.inner
        && let Some(s) = crate::ast_lib::get_literal_string(t)
    {
        let mut chars = s.chars();
        if let Some(first) = chars.next() {
            let rest: String = chars.collect();
            if first.is_ascii_digit() && rest.contains('.') {
                err(
                    out,
                    t.id(),
                    2079,
                    "(( )) doesn't support decimals. Use bc or awk.",
                );
            }
        }
    }
}

fn brace_expansion_vars(p: &Parameters, t: &Token, out: &mut Out) {
    brace_expansion_vars_where(p, t, out, |list, element| {
        list.len() == 1 || has_range_with_an_expansion(element)
    });
}

/// The SC2051 and SC2175 of ShellCheck that the port withholds, for a `$` that is only text in one of
/// several elements, as in `{a,'$..2'}`. The shell takes no range for one of those.
#[must_use]
pub fn withheld_brace_expansion_warnings(p: &Parameters) -> Vec<PositionedComment> {
    let mut out = Out::new();
    p.root.visit_preorder(&mut |t| {
        brace_expansion_vars_where(p, t, &mut out, |list, element| {
            list.len() > 1 && !has_range_with_an_expansion(element)
        });
    });
    out.iter()
        .map(|tc| crate::checker::token_to_position(tc, &p.token_positions))
        .collect()
}

fn has_range_with_an_expansion(element: &Token) -> bool {
    let s = brace_element_to_string(element, EXPANSION);
    s.contains("\0..") || s.contains("..\0")
}

fn brace_expansion_vars_where(
    p: &Parameters,
    t: &Token,
    out: &mut Out,
    is_reported: impl Fn(&[Token], &Token) -> bool,
) {
    if let InnerToken::T_BraceExpansion(list) = &*t.inner {
        let id = t.id();
        for element in list {
            let s = brace_element_to_string(element, "$");
            if (s.contains("$..") || s.contains("..$")) && is_reported(list, element) {
                if is_evaled(p, element) {
                    style(
                        out,
                        id,
                        2175,
                        "Quote this invalid brace expansion since it should be passed literally to eval.",
                    );
                } else {
                    warn(
                        out,
                        id,
                        2051,
                        "Bash doesn't support variables in brace range expansions.",
                    );
                }
            }
        }
    }
}

/// What stands for an expansion where a `$` in the text must not look like one.
const EXPANSION: &str = "\0";

/// `toString`: `getLiteralStringExt literalExt` where `literalExt` yields `expansion`, "$" in
/// ShellCheck, for `$`-expansions and "-" for anything else non-literal.
fn brace_element_to_string(t: &Token, expansion: &str) -> String {
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarExpansion;
    crate::ast_lib::get_literal_string_ext(t, &|part| {
        Some(match part {
            T_DollarBraced { .. } | T_DollarExpansion(_) | T_DollarArithmetic(_) => {
                expansion.to_string()
            }
            _ => "-".to_string(),
        })
    })
    .unwrap_or_default()
}

/// `isEvaled`: the closest enclosing command is an unqualified `eval`.
fn is_evaled(p: &Parameters, t: &Token) -> bool {
    get_closest_command(p, t)
        .is_some_and(|cmd| crate::analyzer_lib::get_command_name(cmd).as_deref() == Some("eval"))
}

fn multi_dimensional_arrays(p: &Parameters, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_Assignment { indices, .. } | InnerToken::T_IndexedElement { indices, .. }
            if indices.len() >= 2 =>
        {
            about(out, &indices[1]);
        }
        InnerToken::T_DollarBraced { op, .. } if is_multi_dim(p.dialect, op) => {
            about(out, t);
        }
        _ => {}
    }
}

fn about(out: &mut Out, t: &Token) {
    warn(
        out,
        t.id(),
        2180,
        "Bash does not support multidimensional arrays. Use 1D or associative arrays.",
    );
}

/// `getBracedModifier (concat $ oversimplify l) matches ^\[.*\]\[.*\]`.
fn is_multi_dim(dialect: Dialect, l: &Token) -> bool {
    let modifier = get_braced_modifier(dialect, &oversimplify_concat(l));
    matches_bracket_bracket(&modifier)
}

/// `^\[.*\]\[.*\]`: `[`, then `]`, then `[`, then `]` in order.
fn matches_bracket_bracket(s: &str) -> bool {
    let cs: Vec<char> = s.chars().collect();
    if cs.first() != Some(&'[') {
        return false;
    }
    // `\]\[` is one adjacent pair, anywhere past the opening bracket (the
    // first `.*` may be empty), with a `]` still to come after it: `[]s[]`
    // has both brackets pairs but no `][`, and is not two-dimensional.
    (1..cs.len().saturating_sub(1))
        .any(|i| cs[i] == ']' && cs[i + 1] == '[' && cs[i + 2..].contains(&']'))
}

fn multiple_bangs(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Banged(inner) = &*t.inner
        && let InnerToken::T_Banged(_) = &*inner.inner
    {
        err(
            out,
            t.id(),
            2325,
            "Multiple ! in front of pipelines are a bash/ksh extension. Use only 0 or 1.",
        );
    }
}

fn bang_after_pipe(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Pipeline { commands, .. } = &*t.inner {
        for cmd in commands {
            if let InnerToken::T_Banged(_) = &*cmd.inner {
                err(
                    out,
                    cmd.id(),
                    2326,
                    "! is not allowed in the middle of pipelines. Use command group as in cmd | { ! cmd; } if necessary.",
                );
            }
        }
    }
}

fn negated_unary_ops(_p: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::TC_Unary {
        typ: ConditionType::SingleBracket,
        op,
        token,
    } = &*t.inner
        && op == "!"
        && let InnerToken::TC_Unary { op: inner_op, .. } = &*token.inner
    {
        if inner_op == "-o" {
            err(
                out,
                t.id(),
                2332,
                "[ ! -o opt ] is always true because -o becomes logical OR. Use [[ ]] or ! [ -o opt ].",
            );
        } else if inner_op == "-a" {
            err(
                out,
                t.id(),
                2332,
                "[ ! -a file ] is always true because -a becomes logical AND. Use -e instead.",
            );
        }
    }
}

fn bashism_binary_test(op: &str) -> Option<(i64, &'static [Shell], String)> {
    Some(match op {
        "<" | ">" | "\\<" | "\\>" | "<=" | ">=" | "\\<=" | "\\>=" => (
            3012,
            &[Shell::Dash, Shell::BusyboxSh][..],
            format!("lexicographical {op} is"),
        ),
        "==" => (
            3014,
            &[Shell::BusyboxSh][..],
            format!("{op} in place of = is"),
        ),
        "=~" => (3015, &[][..], format!("{op} regex matching is")),
        _ => return None,
    })
}

fn bashism_unary_test(op: &str) -> Option<(i64, &'static [Shell], String)> {
    Some(match op {
        "-v" => (
            3016,
            &[][..],
            format!("test {op} (in place of [ -n \"${{var+x}}\" ]) is"),
        ),
        "-a" => (3017, &[][..], format!("unary {op} in place of -e is")),
        "-o" => (3062, &[][..], format!("test {op} to check options is")),
        "-R" => (
            3063,
            &[][..],
            format!("test {op} and namerefs in general are"),
        ),
        "-N" => (3064, &[][..], format!("test {op} is")),
        "-k" => (
            3065,
            &[Shell::Dash, Shell::BusyboxSh][..],
            format!("test {op} is"),
        ),
        "-G" => (
            3066,
            &[Shell::Dash, Shell::BusyboxSh][..],
            format!("test {op} is"),
        ),
        "-O" => (
            3067,
            &[Shell::Dash, Shell::BusyboxSh][..],
            format!("test {op} is"),
        ),
        _ => return None,
    })
}

/// A bashism lookup: operator -> (code, shells where it is fine, message).
type BashismTable = fn(&str) -> Option<(i64, &'static [Shell], String)>;

fn check_test_op(out: &mut Out, p: &Parameters, id: Id, op: &str, table: BashismTable) {
    if let Some((code, exempt, msg)) = table(op)
        && !exempt.contains(&p.shell)
    {
        warn_msg(out, p, id, code, &msg);
    }
}

const BASH_VARS: &[&str] = &[
    "OSTYPE",
    "MACHTYPE",
    "HOSTTYPE",
    "HOSTNAME",
    "DIRSTACK",
    "EUID",
    "UID",
    "SHLVL",
    "PIPESTATUS",
    "SHELLOPTS",
    "_",
    "BASH",
    "BASHOPTS",
    "BASHPID",
    "BASH_ALIASES",
    "BASH_ARGC",
    "BASH_ARGV",
    "BASH_ARGV0",
    "BASH_CMDS",
    "BASH_COMMAND",
    "BASH_EXECUTION_STRING",
    "BASH_LINENO",
    "BASH_LOADABLES_PATH",
    "BASH_REMATCH",
    "BASH_SOURCE",
    "BASH_SUBSHELL",
    "BASH_VERSINFO",
    "COMP_CWORD",
    "COMP_KEY",
    "COMP_LINE",
    "COMP_POINT",
    "COMP_TYPE",
    "COMP_WORDBREAKS",
    "COMP_WORDS",
    "COPROC",
    "FUNCNAME",
    "GROUPS",
    "HISTCMD",
    "MAPFILE",
];

const BASH_DYNAMIC_VARS: &[&str] = &[
    "BASH_MONOSECONDS",
    "EPOCHREALTIME",
    "EPOCHSECONDS",
    "RANDOM",
    "SECONDS",
    "SRANDOM",
];

const DASH_VARS: &[&str] = &["_"];

/// `isAssigned var = any f (variableFlow params)`: every assignment the flow
/// knows about, so `read _` and `coproc` count as much as `_=`.
fn is_assigned(p: &Parameters, name: &str) -> bool {
    p.variable_flow
        .iter()
        .any(|x| matches!(x, StackData::Assignment(_, _, var, _) if var == name))
}

fn is_bash_variable(p: &Parameters, var: &str) -> bool {
    let dyn_or_static =
        BASH_DYNAMIC_VARS.contains(&var) || (BASH_VARS.contains(&var) && !is_assigned(p, var));
    dyn_or_static && !(is_dash(p) && DASH_VARS.contains(&var))
}

const fn is_v(c: char) -> bool {
    c == '_' || c.is_ascii_alphanumeric()
}

const fn is_v_star_at(c: char) -> bool {
    is_v(c) || c == '*' || c == '@'
}

fn re_3053(s: &[char]) -> bool {
    s.first() == Some(&'!') && s.len() >= 2 && is_v(s[1])
}

fn re_3054(s: &[char]) -> bool {
    let i = s.iter().take_while(|&&c| is_v(c)).count();
    i >= 1 && i < s.len() && s[i] == '[' && s.last() == Some(&']') && s.len() - 1 > i
}

fn re_3055(s: &[char]) -> bool {
    if s.first() != Some(&'!') {
        return false;
    }
    let cnt = s[1..].iter().take_while(|&&c| is_v(c)).count();
    if cnt < 1 {
        return false;
    }
    let i = 1 + cnt;
    i + 3 == s.len() && s[i] == '[' && (s[i + 1] == '*' || s[i + 1] == '@') && s[i + 2] == ']'
}

fn re_3056(s: &[char]) -> bool {
    if s.first() != Some(&'!') {
        return false;
    }
    let cnt = s[1..].iter().take_while(|&&c| is_v(c)).count();
    if cnt < 1 {
        return false;
    }
    let i = 1 + cnt;
    i + 1 == s.len() && (s[i] == '*' || s[i] == '@')
}

fn re_3059(s: &[char]) -> bool {
    let i = s.iter().take_while(|&&c| is_v_star_at(c)).count();
    if i == 0 {
        return false;
    }
    if i < s.len() && (s[i] == ',' || s[i] == '^') {
        return true;
    }
    if i < s.len() && s[i] == '[' {
        for p in (i + 1)..s.len() {
            if s[p] == ']' && p + 1 < s.len() && (s[p + 1] == ',' || s[p + 1] == '^') {
                return true;
            }
        }
    }
    false
}

fn re_3057(s: &[char]) -> bool {
    let i = s.iter().take_while(|&&c| is_v_star_at(c)).count();
    i >= 1 && i < s.len() && s[i] == ':' && i + 1 < s.len() && !"-=?+".contains(s[i + 1])
}

const fn re_3058(s: &[char]) -> bool {
    if s.len() < 2 {
        return false;
    }
    ((s[0] == '*' || s[0] == '@') && (s[1] == '%' || s[1] == '#'))
        || (s[0] == '#' && (s[1] == '@' || s[1] == '*'))
}

fn re_3060(s: &[char]) -> bool {
    let i = s.iter().take_while(|&&c| is_v_star_at(c)).count();
    if i == 0 {
        return false;
    }
    if i < s.len() && s[i] == '/' {
        return true;
    }
    if i < s.len() && s[i] == '[' {
        for p in (i + 1)..s.len() {
            if s[p] == ']' && p + 1 < s.len() && s[p + 1] == '/' {
                return true;
            }
        }
    }
    false
}

fn echo_flag(s: &str) -> bool {
    s.len() >= 2 && s.starts_with('-') && s[1..].chars().all(|c| "eEsn".contains(c))
}

fn busybox_echo_flag(s: &str) -> bool {
    s.len() >= 2 && s.starts_with('-') && s[1..].chars().all(|c| "en".contains(c))
}

fn matches_radix(s: &str) -> bool {
    let mut it = s.chars();
    let mut saw_digit = false;
    for c in it.by_ref() {
        if c.is_ascii_digit() {
            saw_digit = true;
        } else if c == '#' {
            return saw_digit;
        } else {
            return false;
        }
    }
    false
}

fn bashism(p: &Parameters, t: &Token, out: &mut Out) {
    let id = t.id();
    match &*t.inner {
        T_ProcSub { .. } => {
            if !is_busybox(p) {
                warn_msg(out, p, id, 3001, "process substitution is");
            }
        }
        T_Extglob { .. } => warn_msg(out, p, id, 3002, "extglob is"),
        T_DollarDoubleQuoted(_) => warn_msg(out, p, id, 3004, "$\"..\" is"),
        T_ForArithmetic { .. } => warn_msg(out, p, id, 3005, "arithmetic for loops are"),
        T_Arithmetic(_) => warn_msg(out, p, id, 3006, "standalone ((..)) is"),
        T_DollarBracket(_) => warn_msg(out, p, id, 3007, "$[..] in place of $((..)) is"),
        T_SelectIn { .. } => warn_msg(out, p, id, 3008, "select loops are"),
        T_BraceExpansion(_) => warn_msg(out, p, id, 3009, "brace expansion is"),
        T_Condition {
            typ: ConditionType::DoubleBracket,
            ..
        } => {
            if !is_busybox(p) {
                warn_msg(out, p, id, 3010, "[[ ]] is");
            }
        }
        T_HereString(_) => warn_msg(out, p, id, 3011, "here-strings are"),

        TC_Binary { op, .. } => check_test_op(out, p, id, op, bashism_binary_test),
        TC_Unary { op, .. } => check_test_op(out, p, id, op, bashism_unary_test),

        TA_Unary { op, .. } if matches!(op.as_str(), "|++" | "|--" | "++|" | "--|") => {
            let filtered: String = op.chars().filter(|&c| c != '|').collect();
            warn_msg(out, p, id, 3018, &format!("{filtered} is"));
        }
        TA_Binary { op, .. } if op == "**" => {
            warn_msg(out, p, id, 3019, "exponentials are");
        }

        T_FdRedirect { fd, target } => bashism_fd_redirect(p, id, fd, target, out),

        T_Assignment {
            mode: AssignmentMode::Append,
            ..
        } => {
            warn_msg(out, p, id, 3024, "+= is");
        }

        T_IoFile { file, .. } => bashism_io_file(p, id, file, out),

        T_Glob(s) if s.contains("[^") => {
            warn_msg(
                out,
                p,
                id,
                3026,
                "^ in place of ! in glob bracket expressions is",
            );
        }

        TA_Variable { name, .. } if is_bash_variable(p, name) => {
            warn_msg(out, p, id, 3028, &format!("{name} is"));
        }

        T_Pipe(op) if op == "|&" => warn_msg(out, p, id, 3029, "|& in place of 2>&1 | is"),
        T_Array(_) => warn_msg(out, p, id, 3030, "arrays are"),
        T_CoProc { .. } => warn_msg(out, p, id, 3032, "coproc is"),

        T_Function { name, .. } if !is_variable_name(Dialect::Sh, name) => {
            warn_msg(
                out,
                p,
                id,
                3033,
                "naming functions outside [a-zA-Z_][a-zA-Z0-9_]* is",
            );
        }

        T_DollarExpansion(list) if list.len() == 1 && is_only_redirection(&list[0]) => {
            warn_msg(out, p, id, 3034, "$(<file) to read files is");
        }
        T_Backticked(list) if list.len() == 1 && is_only_redirection(&list[0]) => {
            warn_msg(out, p, id, 3035, "`<file` to read files is");
        }

        T_DollarBraced { op, .. } => bashism_dollar_braced(p, id, op, out),

        T_SourceCommand { includer, .. } => {
            if crate::analyzer_lib::get_command_name(includer).as_deref() == Some("source")
                && !is_busybox(p)
            {
                warn_msg(out, p, id, 3051, "'source' in place of '.' is");
            }
        }

        TA_Expansion(pieces) => {
            if let Some(first) = pieces.first()
                && let T_Literal(s) = &*first.inner
                && matches_radix(s)
            {
                warn_msg(out, p, first.id(), 3052, "arithmetic base conversion is");
            }
        }

        T_SimpleCommand { words, .. } => check_simple_command(p, t, words, out),

        _ => {}
    }
}

fn bashism_fd_redirect(p: &Parameters, id: Id, fd: &str, target: &Token, out: &mut Out) {
    // &>  (T_FdRedirect "&" (T_IoFile (T_Greater) _))
    if fd == "&"
        && let InnerToken::T_IoFile { op, .. } = &*target.inner
        && matches!(&*op.inner, InnerToken::T_Greater)
    {
        if !is_busybox(p) {
            warn_msg(out, p, id, 3020, "&> is");
        }
        return;
    }
    // >& filename  (T_FdRedirect "" (T_IoFile (T_GREATAND) file))
    if fd.is_empty()
        && let InnerToken::T_IoFile { op, file } = &*target.inner
        && matches!(&*op.inner, InnerToken::T_GREATAND)
    {
        if !only_literal_string(file)
            .chars()
            .all(|c| c.is_ascii_digit())
        {
            warn_msg(out, p, id, 3021, ">& filename (as opposed to >& fd) is");
        }
        return;
    }
    // named file descriptors  (T_FdRedirect ('{':_) _)
    if fd.starts_with('{') {
        warn_msg(out, p, id, 3022, "named file descriptors are");
        return;
    }
    // FDs outside 0-9  (all digits, length > 1)
    if fd.len() > 1 && fd.chars().all(|c| c.is_ascii_digit()) {
        warn_msg(out, p, id, 3023, "FDs outside 0-9 are");
    }
}

fn bashism_io_file(p: &Parameters, id: Id, file: &Token, out: &mut Out) {
    let f = only_literal_string(file);
    if f.starts_with("/dev/tcp") || f.starts_with("/dev/udp") {
        warn_msg(out, p, id, 3025, "/dev/{tcp,udp} is");
    } else if is_glob(file) {
        warn_msg(out, p, id, 3031, "redirecting to/from globs is");
    }
}

/// `matches` under regex-tdfa's default `multiline`, where `^`, `$`, `.` and
/// a negated class all stop at a line feed: some line of `s` matches.
fn on_some_line(s: &[char], re: fn(&[char]) -> bool) -> bool {
    s.split(|&c| c == '\n').any(re)
}

fn bashism_dollar_braced(p: &Parameters, id: Id, op: &Token, out: &mut Out) {
    let s = oversimplify_concat(op);
    // The expressions below know the ASCII letters of a name.
    let is_another_letter = |c: char| !c.is_ascii() && is_variable_char(p.dialect, c);
    let cs: Vec<char> = s
        .chars()
        .map(|c| if is_another_letter(c) { 'a' } else { c })
        .collect();
    if !is_busybox(p) {
        if on_some_line(&cs, re_3057) {
            warn_msg(out, p, id, 3057, "string indexing is");
        }
        if on_some_line(&cs, re_3058) {
            warn_msg(out, p, id, 3058, "string operations on $@/$* are");
        }
        if on_some_line(&cs, re_3060) {
            warn_msg(out, p, id, 3060, "string replacement is");
        }
    }
    if on_some_line(&cs, re_3053) {
        warn_msg(out, p, id, 3053, "indirect expansion is");
    }
    if on_some_line(&cs, re_3054) {
        warn_msg(out, p, id, 3054, "array references are");
    }
    if on_some_line(&cs, re_3055) {
        warn_msg(out, p, id, 3055, "array key expansion is");
    }
    if on_some_line(&cs, re_3056) {
        warn_msg(out, p, id, 3056, "name matching prefixes are");
    }
    if on_some_line(&cs, re_3059) {
        warn_msg(out, p, id, 3059, "case modification is");
    }
    let var = get_braced_reference(p.dialect, &s);
    if is_bash_variable(p, &var) {
        warn_msg(out, p, id, 3028, &format!("{var} is"));
    }
}

fn check_simple_command(p: &Parameters, t: &Token, words: &[Token], out: &mut Out) {
    if words.is_empty() {
        return;
    }
    let id = t.id();

    // test-command forms: `test x == y`, `test -v var`.
    if words.len() == 4
        && get_literal_string(&words[0]).as_deref() == Some("test")
        && let Some(op) = get_literal_string(&words[2])
    {
        check_test_op(out, p, id, &op, bashism_binary_test);
    }
    if words.len() == 3
        && get_literal_string(&words[0]).as_deref() == Some("test")
        && let Some(op) = get_literal_string(&words[1])
    {
        check_test_op(out, p, id, &op, bashism_unary_test);
    }

    let cmd = &words[0];

    if words.len() >= 2 && crate::analyzer_lib::is_command(t, "echo") {
        let arg = &words[1];
        let arg_string = oversimplify_concat(arg);
        if echo_flag(&arg_string) {
            if is_busybox(p) {
                if !busybox_echo_flag(&arg_string) {
                    warn_msg(out, p, arg.id(), 3036, "echo flags besides -n and -e");
                }
            } else if is_dash(p) {
                if arg_string != "-n" {
                    warn_msg(out, p, arg.id(), 3036, "echo flags besides -n");
                }
            } else {
                warn_msg(out, p, arg.id(), 3037, "echo flags are");
            }
            return;
        }
    }
    if words.len() >= 2 && get_literal_string(cmd).as_deref() == Some("exec") {
        let arg = &words[1];
        if oversimplify_concat(arg).starts_with('-') {
            warn_msg(out, p, arg.id(), 3038, "exec flags are");
            return;
        }
    }
    if crate::analyzer_lib::is_command(t, "let") {
        warn_msg(out, p, id, 3039, "'let' is");
        return;
    }
    if crate::analyzer_lib::is_command(t, "set") {
        if !is_dash(p) {
            check_set_options(p, t, out);
        }
        return;
    }

    check_general_command(p, t, words, out);
}

const UNSUPPORTED_COMMANDS: &[&str] = &[
    "let",
    "caller",
    "builtin",
    "complete",
    "compgen",
    "declare",
    "dirs",
    "disown",
    "enable",
    "mapfile",
    "readarray",
    "pushd",
    "popd",
    "shopt",
    "suspend",
    "typeset",
];

fn allowed_flags(name: &str, p: &Parameters) -> Option<Vec<&'static str>> {
    let dash = is_dash(p);
    let busybox = is_busybox(p);
    Some(match name {
        "cd" => vec!["L", "P"],
        "exec" | "printf" | "trap" | "wait" => vec![],
        "export" | "readonly" => vec!["p"],
        "hash" => {
            if dash {
                vec!["r", "v"]
            } else {
                vec!["r"]
            }
        }
        "jobs" => vec!["l", "p"],
        "read" => {
            if dash || busybox {
                vec!["r", "p"]
            } else {
                vec!["r"]
            }
        }
        "type" => {
            if busybox {
                vec!["p"]
            } else {
                vec![]
            }
        }
        "ulimit" => {
            if dash {
                vec![
                    "H", "S", "a", "c", "d", "f", "l", "m", "n", "p", "r", "s", "t", "v", "w",
                ]
            } else {
                vec!["H", "S", "a", "c", "d", "f", "n", "s", "t", "v"]
            }
        }
        "umask" => vec!["S"],
        "unset" => vec!["f", "v"],
        _ => return None,
    })
}

fn check_general_command(p: &Parameters, t: &Token, words: &[Token], out: &mut Out) {
    let id = t.id();
    let cmd = &words[0];
    let name = crate::analyzer_lib::get_command_name(t).unwrap_or_default();
    let rest = &words[1..];

    // Upstream guards neither of these on the arguments: `local i=` and
    // `declare "f"=x` are both the command, whatever follows it.
    if name == "local" && !is_dash(p) {
        warn_msg(out, p, id, 3043, "'local' is");
    }
    if UNSUPPORTED_COMMANDS.contains(&name.as_str()) {
        warn_msg(out, p, id, 3044, &format!("'{name}' is"));
    }

    if let Some(allowed) = allowed_flags(&name, p) {
        let flags = get_leading_flags(t);
        if let Some((word, flag)) = flags
            .iter()
            .find(|(_, f)| !f.is_empty() && !allowed.contains(&f.as_str()))
        {
            warn_msg(out, p, word.id(), 3045, &format!("{name} -{flag} is"));
        }
    }

    if name == "source" && !is_busybox(p) {
        warn_msg(out, p, id, 3046, "'source' in place of '.' is");
    }

    if name == "trap" {
        for token in rest.iter().skip(1) {
            if let Some(s) = get_literal_string(token) {
                let upper = s.to_uppercase();
                if matches!(upper.as_str(), "ERR" | "DEBUG" | "RETURN") {
                    warn_msg(out, p, token.id(), 3047, &format!("trapping {s} is"));
                }
                if !is_busybox(p) && upper.starts_with("SIG") {
                    warn_msg(
                        out,
                        p,
                        token.id(),
                        3048,
                        "prefixing signal names with 'SIG' is",
                    );
                }
                if !is_dash(p) && upper != s {
                    warn_msg(
                        out,
                        p,
                        token.id(),
                        3049,
                        "using lower/mixed case for signal names is",
                    );
                }
            }
        }
    }

    if name == "printf"
        && let Some(format) = rest.first()
        && only_literal_string(format).contains("%q")
    {
        warn_msg(out, p, format.id(), 3050, "printf %q is");
    }

    if name == "read" && rest.iter().all(is_flag) {
        warn_msg(out, p, cmd.id(), 3061, "read without a variable is");
    }
}

const SET_OPTIONS: &str = "abCefhmnuvxo";

const SET_LONG_OPTIONS: &[&str] = &[
    "allexport",
    "errexit",
    "ignoreeof",
    "monitor",
    "noclobber",
    "noexec",
    "noglob",
    "nolog",
    "notify",
    "nounset",
    "pipefail",
    "verbose",
    "vi",
    "xtrace",
];

fn set_starts_option(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('+') || (b.first() == Some(&b'-') && b.len() >= 2 && b[1] != b'-')
}

fn set_begins_double_dash(s: &str) -> bool {
    s.starts_with("--") && s.len() > 2
}

fn set_o_flag(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && (b[0] == b'-' || b[0] == b'+')
        && s.ends_with('o')
        && s[1..].chars().all(|c| SET_OPTIONS.contains(c))
}

fn set_valid_flags(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && (b[0] == b'-' || b[0] == b'+')
        && s[1..].chars().all(|c| SET_OPTIONS.contains(c))
}

fn check_set_options(p: &Parameters, t: &Token, out: &mut Out) {
    let mut args: Vec<(Id, String)> = vec![];
    for a in arguments(t) {
        match get_literal_string(a) {
            Some(s) => args.push((a.id(), s)),
            None => break,
        }
    }
    check_set_options_rec(p, &args, out);
}

/// `checkOptions` and `checkFlags`, which call each other once per argument.
/// `checkOptions` drops the option name after an `-o` flag and passes the
/// flag on. `checkFlags` reads one flag and passes the rest back.
fn check_set_options_rec(p: &Parameters, args: &[(Id, String)], out: &mut Out) {
    enum Next {
        Options,
        Flags,
    }
    // The remaining arguments, last one first. The head pops off the end.
    let mut args: Vec<(Id, String)> = args.iter().rev().cloned().collect();
    let mut next = Next::Options;
    loop {
        match next {
            Next::Options => {
                if let [.., (oid, opt), (_fid, flag)] = &args[..] {
                    if set_o_flag(flag) {
                        if !SET_LONG_OPTIONS.contains(&opt.as_str()) {
                            warn_msg(out, p, *oid, 3040, &format!("set option {opt} is"));
                        }
                        let flag = args.pop();
                        args.pop();
                        args.extend(flag);
                    }
                } else if args.is_empty() {
                    return;
                }
                next = Next::Flags;
            }
            Next::Flags => {
                let Some((fid, flag)) = args.pop() else {
                    return;
                };
                if set_starts_option(&flag) {
                    if !set_valid_flags(&flag) {
                        for letter in flag.chars().skip(1) {
                            if !SET_OPTIONS.contains(letter) {
                                warn_msg(out, p, fid, 3041, &format!("set flag -{letter} is"));
                            }
                        }
                    }
                } else if set_begins_double_dash(&flag) {
                    warn_msg(out, p, fid, 3042, &format!("set flag {flag} is"));
                } else {
                    return;
                }
                next = Next::Options;
            }
        }
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn prop_checkEchoSed1() {
        assert!(emits_code(
            echo_sed,
            "FOO=$(echo \"$cow\" | sed 's/foo/bar/g')",
            2001
        ));
    }

    #[test]
    fn prop_checkEchoSed1b() {
        assert!(emits_code(
            echo_sed,
            "FOO=$(sed 's/foo/bar/g' <<< \"$cow\")",
            2001
        ));
    }

    #[test]
    fn prop_checkEchoSed2() {
        assert!(emits_code(
            echo_sed,
            "rm $(echo $cow | sed -e 's,foo,bar,')",
            2001
        ));
    }

    #[test]
    fn prop_checkEchoSed2b() {
        assert!(emits_code(
            echo_sed,
            "rm $(sed -e 's,foo,bar,' <<< $cow)",
            2001
        ));
    }

    // SC2093 checkSpuriousExec

    #[test]
    fn prop_checkForDecimals1() {
        assert!(emits(for_decimals, "((3.14*c))"));
    }

    #[test]
    fn prop_checkForDecimals2() {
        assert!(emits(for_decimals, "foo[1.2]=bar"));
    }

    #[test]
    fn prop_checkForDecimals3() {
        assert!(!emits(for_decimals, "declare -A foo; foo[1.2]=bar"));
    }

    // checkBashisms (full SC30xx family)

    #[test]
    fn prop_checkBashisms() {
        assert!(emits(bashism, "while read a; do :; done < <(a)"));
    }

    #[test]
    fn prop_checkBashisms2() {
        assert!(!emits(bashism, "[ foo -nt bar ]"));
    }

    #[test]
    fn prop_checkBashisms3() {
        assert!(emits(bashism, "echo $((i++))"));
    }

    #[test]
    fn prop_checkBashisms4() {
        assert!(emits(bashism, "rm !(*.hs)"));
    }

    #[test]
    fn prop_checkBashisms5() {
        assert!(emits(bashism, "source file"));
    }

    #[test]
    fn prop_checkBashisms6() {
        assert!(emits(bashism, "[ \"$a\" == 42 ]"));
    }

    #[test]
    fn prop_checkBashisms6b() {
        assert!(emits(bashism, "test \"$a\" == 42"));
    }

    #[test]
    fn prop_checkBashisms6c() {
        assert!(emits(bashism, "[ foo =~ bar ]"));
    }

    #[test]
    fn prop_checkBashisms6d() {
        assert!(emits(bashism, "test foo =~ bar"));
    }

    #[test]
    fn prop_checkBashisms7() {
        assert!(emits(bashism, "echo ${var[1]}"));
    }

    #[test]
    fn prop_checkBashisms8() {
        assert!(emits(bashism, "echo ${!var[@]}"));
    }

    #[test]
    fn prop_checkBashisms9() {
        assert!(emits(bashism, "echo ${!var*}"));
    }

    #[test]
    fn prop_checkBashisms10() {
        assert!(emits(bashism, "echo ${var:4:12}"));
    }

    #[test]
    fn prop_checkBashisms11() {
        assert!(!emits(bashism, concat!("echo ${var", ":-4}")));
    }

    #[test]
    fn prop_checkBashisms12() {
        assert!(emits(bashism, "echo ${var//foo/bar}"));
    }

    #[test]
    fn prop_checkBashisms13() {
        assert!(emits(bashism, "exec -c env"));
    }

    #[test]
    fn prop_checkBashisms14() {
        assert!(emits(bashism, "echo -n \"Foo: \""));
    }

    #[test]
    fn prop_checkBashisms15() {
        assert!(emits(bashism, "let n++"));
    }

    #[test]
    fn prop_checkBashisms16() {
        assert!(emits(bashism, "echo $RANDOM"));
    }

    #[test]
    fn prop_checkBashisms17() {
        assert!(emits(bashism, "echo $((RANDOM%6+1))"));
    }

    #[test]
    fn prop_checkBashisms18() {
        assert!(emits(bashism, "foo &> /dev/null"));
    }

    #[test]
    fn prop_checkBashisms19() {
        assert!(emits(bashism, "foo > file*.txt"));
    }

    #[test]
    fn prop_checkBashisms20() {
        assert!(emits(bashism, "read -ra foo"));
    }

    #[test]
    fn prop_checkBashisms21() {
        assert!(emits(bashism, "[ -a foo ]"));
    }

    #[test]
    fn prop_checkBashisms21b() {
        assert!(emits(bashism, "test -a foo"));
    }

    #[test]
    fn prop_checkBashisms22() {
        assert!(!emits(bashism, "[ foo -a bar ]"));
    }

    #[test]
    fn prop_checkBashisms23() {
        assert!(emits(bashism, "trap mything ERR INT"));
    }

    #[test]
    fn prop_checkBashisms24() {
        assert!(!emits(bashism, "trap mything INT TERM"));
    }

    #[test]
    fn prop_checkBashisms25() {
        assert!(emits(bashism, "cat < /dev/tcp/host/123"));
    }

    #[test]
    fn prop_checkBashisms26() {
        assert!(emits(bashism, "trap mything ERR SIGTERM"));
    }

    #[test]
    fn prop_checkBashisms27() {
        assert!(emits(bashism, "echo *[^0-9]*"));
    }

    #[test]
    fn prop_checkBashisms28() {
        assert!(emits(bashism, "exec {n}>&2"));
    }

    #[test]
    fn prop_checkBashisms29() {
        assert!(emits(bashism, "echo ${!var}"));
    }

    #[test]
    fn prop_checkBashisms30() {
        assert!(emits(bashism, "printf -v '%s' \"$1\""));
    }

    #[test]
    fn prop_checkBashisms31() {
        assert!(emits(bashism, "printf '%q' \"$1\""));
    }

    #[test]
    fn prop_checkBashisms32() {
        assert!(!emits(bashism, "#!/bin/dash\n[ foo -nt bar ]"));
    }

    #[test]
    fn prop_checkBashisms33() {
        assert!(emits(bashism, "#!/bin/sh\necho -n foo"));
    }

    #[test]
    fn prop_checkBashisms34() {
        assert!(!emits(bashism, "#!/bin/dash\necho -n foo"));
    }

    #[test]
    fn prop_checkBashisms35() {
        assert!(!emits(bashism, "#!/bin/dash\nlocal foo"));
    }

    #[test]
    fn prop_checkBashisms36() {
        assert!(!emits(bashism, "#!/bin/dash\nread -p foo -r bar"));
    }

    #[test]
    fn prop_checkBashisms37() {
        assert!(!emits(bashism, "HOSTNAME=foo; echo $HOSTNAME"));
    }

    #[test]
    fn prop_checkBashisms38() {
        assert!(emits(bashism, "RANDOM=9; echo $RANDOM"));
    }

    #[test]
    fn prop_checkBashisms39() {
        assert!(emits(bashism, "foo-bar() { true; }"));
    }

    #[test]
    fn prop_checkBashisms40() {
        assert!(emits(bashism, "echo $(<file)"));
    }

    #[test]
    fn prop_checkBashisms41() {
        assert!(emits(bashism, "echo `<file`"));
    }

    #[test]
    fn prop_checkBashisms42() {
        assert!(emits(bashism, "trap foo int"));
    }

    #[test]
    fn prop_checkBashisms43() {
        assert!(emits(bashism, "trap foo sigint"));
    }

    #[test]
    fn prop_checkBashisms44() {
        assert!(!emits(bashism, "#!/bin/dash\ntrap foo int"));
    }

    #[test]
    fn prop_checkBashisms45() {
        assert!(!emits(bashism, "#!/bin/dash\ntrap foo INT"));
    }

    #[test]
    fn prop_checkBashisms46() {
        assert!(emits(bashism, "#!/bin/dash\ntrap foo SIGINT"));
    }

    #[test]
    fn prop_checkBashisms47() {
        assert!(emits(bashism, "#!/bin/dash\necho foo 42>/dev/null"));
    }

    #[test]
    fn prop_checkBashisms48() {
        assert!(!emits(bashism, "#!/bin/sh\necho $LINENO"));
    }

    #[test]
    fn prop_checkBashisms49() {
        assert!(emits(bashism, "#!/bin/dash\necho $MACHTYPE"));
    }

    #[test]
    fn prop_checkBashisms50() {
        assert!(emits(bashism, "#!/bin/sh\ncmd >& file"));
    }

    #[test]
    fn prop_checkBashisms51() {
        assert!(!emits(bashism, "#!/bin/sh\ncmd 2>&1"));
    }

    #[test]
    fn prop_checkBashisms52() {
        assert!(!emits(bashism, "#!/bin/sh\ncmd >&2"));
    }

    #[test]
    fn prop_checkBashisms52b() {
        assert!(!emits(bashism, "#!/bin/sh\ncmd >& $var"));
    }

    #[test]
    fn prop_checkBashisms52c() {
        assert!(emits(bashism, "#!/bin/sh\ncmd >& $dir/$var"));
    }

    #[test]
    fn prop_checkBashisms53() {
        assert!(!emits(bashism, "#!/bin/sh\nprintf -- -f\n"));
    }

    #[test]
    fn prop_checkBashisms54() {
        assert!(emits(bashism, "#!/bin/sh\nfoo+=bar"));
    }

    #[test]
    fn prop_checkBashisms55() {
        assert!(emits(bashism, "#!/bin/sh\necho ${@%foo}"));
    }

    #[test]
    fn prop_checkBashisms56() {
        assert!(!emits(bashism, "#!/bin/sh\necho ${##}"));
    }

    #[test]
    fn prop_checkBashisms57() {
        assert!(!emits(bashism, "#!/bin/dash\nulimit -m unlimited"));
    }

    #[test]
    fn prop_checkBashisms58() {
        assert!(emits(bashism, "#!/bin/sh\nulimit -x unlimited"));
    }

    #[test]
    fn prop_checkBashisms59() {
        assert!(emits(bashism, "#!/bin/sh\njobs -s"));
    }

    #[test]
    fn prop_checkBashisms60() {
        assert!(!emits(bashism, "#!/bin/sh\njobs -p"));
    }

    #[test]
    fn prop_checkBashisms61() {
        assert!(!emits(bashism, "#!/bin/sh\njobs -lp"));
    }

    #[test]
    fn prop_checkBashisms62() {
        assert!(emits(bashism, "#!/bin/sh\nexport -f foo"));
    }

    #[test]
    fn prop_checkBashisms63() {
        assert!(!emits(bashism, "#!/bin/sh\nexport -p"));
    }

    #[test]
    fn prop_checkBashisms64() {
        assert!(emits(bashism, "#!/bin/sh\nreadonly -a"));
    }

    #[test]
    fn prop_checkBashisms65() {
        assert!(!emits(bashism, "#!/bin/sh\nreadonly -p"));
    }

    #[test]
    fn prop_checkBashisms66() {
        assert!(!emits(bashism, "#!/bin/sh\ncd -P ."));
    }

    #[test]
    fn prop_checkBashisms67() {
        assert!(emits(bashism, "#!/bin/sh\ncd -P -e ."));
    }

    #[test]
    fn prop_checkBashisms68() {
        assert!(emits(bashism, "#!/bin/sh\numask -p"));
    }

    #[test]
    fn prop_checkBashisms69() {
        assert!(!emits(bashism, "#!/bin/sh\numask -S"));
    }

    #[test]
    fn prop_checkBashisms70() {
        assert!(emits(bashism, "#!/bin/sh\ntrap -l"));
    }

    #[test]
    fn prop_checkBashisms71() {
        assert!(emits(bashism, "#!/bin/sh\ntype -a ls"));
    }

    #[test]
    fn prop_checkBashisms72() {
        assert!(!emits(bashism, "#!/bin/sh\ntype ls"));
    }

    #[test]
    fn prop_checkBashisms73() {
        assert!(emits(bashism, "#!/bin/sh\nunset -n namevar"));
    }

    #[test]
    fn prop_checkBashisms74() {
        assert!(!emits(bashism, "#!/bin/sh\nunset -f namevar"));
    }

    #[test]
    fn prop_checkBashisms75() {
        assert!(!emits(bashism, "#!/bin/sh\necho \"-n foo\""));
    }

    #[test]
    fn prop_checkBashisms76() {
        assert!(!emits(bashism, "#!/bin/sh\necho \"-ne foo\""));
    }

    #[test]
    fn prop_checkBashisms77() {
        assert!(!emits(bashism, "#!/bin/sh\necho -Q foo"));
    }

    #[test]
    fn prop_checkBashisms78() {
        assert!(emits(bashism, "#!/bin/sh\necho -ne foo"));
    }

    #[test]
    fn prop_checkBashisms79() {
        assert!(emits(bashism, "#!/bin/sh\nhash -l"));
    }

    #[test]
    fn prop_checkBashisms80() {
        assert!(!emits(bashism, "#!/bin/sh\nhash -r"));
    }

    #[test]
    fn prop_checkBashisms81() {
        assert!(!emits(bashism, "#!/bin/dash\nhash -v"));
    }

    #[test]
    fn prop_checkBashisms82() {
        assert!(!emits(
            bashism,
            "#!/bin/sh\nset -v +o allexport -o errexit -C"
        ));
    }

    #[test]
    fn prop_checkBashisms83() {
        assert!(!emits(bashism, "#!/bin/sh\nset --"));
    }

    #[test]
    fn prop_checkBashisms84() {
        assert!(!emits(bashism, "#!/bin/sh\nset -o pipefail"));
    }

    #[test]
    fn prop_checkBashisms85() {
        assert!(emits(bashism, "#!/bin/sh\nset -B"));
    }

    #[test]
    fn prop_checkBashisms86() {
        assert!(!emits(bashism, "#!/bin/dash\nset -o emacs"));
    }

    #[test]
    fn prop_checkBashisms87() {
        assert!(emits(bashism, "#!/bin/sh\nset -o emacs"));
    }

    #[test]
    fn prop_checkBashisms88() {
        assert!(!emits(
            bashism,
            "#!/bin/sh\nset -- wget -o foo 'https://some.url'"
        ));
    }

    #[test]
    fn prop_checkBashisms89() {
        assert!(!emits(bashism, "#!/bin/sh\nopts=$-\nset -\"$opts\""));
    }

    #[test]
    fn prop_checkBashisms90() {
        assert!(!emits(bashism, "#!/bin/sh\nset -o \"$opt\""));
    }

    #[test]
    fn prop_checkBashisms91() {
        assert!(emits(bashism, "#!/bin/sh\nwait -n"));
    }

    #[test]
    fn prop_checkBashisms92() {
        assert!(emits(bashism, "#!/bin/sh\necho $((16#FF))"));
    }

    #[test]
    fn prop_checkBashisms93() {
        assert!(emits(bashism, "#!/bin/sh\necho $(( 10#$(date +%m) ))"));
    }

    #[test]
    fn prop_checkBashisms94() {
        assert!(emits(bashism, "#!/bin/sh\n[ -v var ]"));
    }

    #[test]
    fn prop_checkBashisms95() {
        assert!(emits(bashism, "#!/bin/sh\necho $_"));
    }

    #[test]
    fn prop_checkBashisms96() {
        assert!(!emits(bashism, "#!/bin/dash\necho $_"));
    }

    #[test]
    fn prop_checkBashisms97() {
        assert!(emits(bashism, "#!/bin/sh\necho ${var,}"));
    }

    #[test]
    fn prop_checkBashisms98() {
        assert!(emits(bashism, "#!/bin/sh\necho ${var^^}"));
    }

    #[test]
    fn prop_checkBashisms99() {
        assert!(emits(bashism, "#!/bin/dash\necho [^f]oo"));
    }

    #[test]
    fn prop_checkBashisms100() {
        assert!(emits(bashism, "read -r"));
    }

    #[test]
    fn prop_checkBashisms101() {
        assert!(emits(bashism, "read"));
    }

    #[test]
    fn prop_checkBashisms102() {
        assert!(!emits(bashism, "read -r foo"));
    }

    #[test]
    fn prop_checkBashisms103() {
        assert!(!emits(bashism, "read foo"));
    }

    #[test]
    fn prop_checkBashisms104() {
        assert!(!emits(bashism, "read ''"));
    }

    #[test]
    fn prop_checkBashisms105() {
        assert!(!emits(bashism, "#!/bin/busybox sh\nset -o pipefail"));
    }

    #[test]
    fn prop_checkBashisms106() {
        assert!(!emits(
            bashism,
            "#!/bin/busybox sh\nx=x\n[[ \"$x\" = \"$x\" ]]"
        ));
    }

    #[test]
    fn prop_checkBashisms107() {
        assert!(!emits(
            bashism,
            "#!/bin/busybox sh\nx=x\n[ \"$x\" == \"$x\" ]"
        ));
    }

    #[test]
    fn prop_checkBashisms108() {
        assert!(!emits(
            bashism,
            "#!/bin/busybox sh\necho magic &> /dev/null"
        ));
    }

    #[test]
    fn prop_checkBashisms109() {
        assert!(!emits(bashism, "#!/bin/busybox sh\ntrap stop EXIT SIGTERM"));
    }

    #[test]
    fn prop_checkBashisms110() {
        assert!(!emits(bashism, "#!/bin/busybox sh\nsource /dev/null"));
    }

    #[test]
    fn prop_checkBashisms111() {
        assert!(emits(bashism, "#!/bin/dash\nx='test'\n${x:0:3}"));
    }

    #[test]
    fn prop_checkBashisms112() {
        assert!(!emits(bashism, "#!/bin/busybox sh\nx='test'\n${x:0:3}"));
    }

    #[test]
    fn prop_checkBashisms113() {
        assert!(emits(bashism, "#!/bin/dash\nx='test'\n${x/st/xt}"));
    }

    #[test]
    fn prop_checkBashisms114() {
        assert!(!emits(bashism, "#!/bin/busybox sh\nx='test'\n${x/st/xt}"));
    }

    #[test]
    fn prop_checkBashisms115() {
        assert!(emits(bashism, "#!/bin/busybox sh\nx='test'\n${!x}"));
    }

    #[test]
    fn prop_checkBashisms116() {
        assert!(emits(bashism, "#!/bin/busybox sh\nx='test'\n${x[1]}"));
    }

    #[test]
    fn prop_checkBashisms117() {
        assert!(emits(bashism, "#!/bin/busybox sh\nx='test'\n${!x[@]}"));
    }

    #[test]
    fn prop_checkBashisms118() {
        assert!(emits(bashism, "#!/bin/busybox sh\nxyz=1\n${!x*}"));
    }

    #[test]
    fn prop_checkBashisms119() {
        assert!(emits(bashism, "#!/bin/busybox sh\nx='test'\n${x^^[t]}"));
    }

    #[test]
    fn prop_checkBashisms120() {
        assert!(emits(bashism, "#!/bin/sh\n[ x == y ]"));
    }

    #[test]
    fn prop_checkBashisms121() {
        assert!(!emits(
            bashism,
            "#!/bin/sh\n# shellcheck shell=busybox\n[ x == y ]"
        ));
    }

    #[test]
    fn prop_checkBashisms122() {
        assert!(!emits(bashism, "#!/bin/dash\n$'a'"));
    }

    #[test]
    fn prop_checkBashisms123() {
        assert!(!emits(bashism, "#!/bin/busybox sh\n$'a'"));
    }

    #[test]
    fn prop_checkBashisms124() {
        assert!(emits(bashism, "#!/bin/dash\ntype -p test"));
    }

    #[test]
    fn prop_checkBashisms125() {
        assert!(!emits(bashism, "#!/bin/busybox sh\ntype -p test"));
    }

    #[test]
    fn prop_checkBashisms126() {
        assert!(!emits(bashism, "#!/bin/busybox sh\nread -p foo -r bar"));
    }

    #[test]
    fn prop_checkBashisms127() {
        assert!(!emits(bashism, "#!/bin/busybox sh\necho -ne foo"));
    }

    #[test]
    fn prop_checkBashisms128() {
        assert!(emits(bashism, "#!/bin/dash\ntype -p test"));
    }

    #[test]
    fn prop_checkBashisms129() {
        assert!(emits(bashism, "#!/bin/sh\n[ -k /tmp ]"));
    }

    #[test]
    fn prop_checkBashisms130() {
        assert!(!emits(bashism, "#!/bin/dash\ntest -k /tmp"));
    }

    #[test]
    fn prop_checkBashisms131() {
        assert!(emits(bashism, "#!/bin/sh\n[ -o errexit ]"));
    }

    #[test]
    fn prop_checkBashisms132() {
        assert!(emits(bashism, "echo $\"hello\""));
    }

    #[test]
    fn prop_checkBashisms133() {
        assert!(emits(bashism, "for ((;;)); do break; done"));
    }

    #[test]
    fn prop_checkBashisms134() {
        assert!(emits(bashism, "((var))"));
    }

    #[test]
    fn prop_checkBashisms135() {
        assert!(emits(bashism, "var=$[1 + 2]"));
    }

    #[test]
    fn prop_checkBashisms136() {
        assert!(emits(bashism, "select x; do :; done"));
    }

    #[test]
    fn prop_checkBashisms137a() {
        assert!(emits(bashism, "echo {a,b}"));
    }

    #[test]
    fn prop_checkBashisms137b() {
        assert!(emits(bashism, "echo {1..3}"));
    }

    #[test]
    fn prop_checkBashisms138() {
        assert!(emits(bashism, "[[ -z $var ]]"));
    }

    #[test]
    fn prop_checkBashisms139() {
        assert!(emits(bashism, "cat <<< foo"));
    }

    #[test]
    fn prop_checkBashisms140a() {
        assert!(emits(bashism, "[ a '<' b ]"));
    }

    #[test]
    fn prop_checkBashisms140b() {
        assert!(emits(bashism, "test a \\> b"));
    }

    #[test]
    fn prop_checkBashisms141() {
        assert!(emits(bashism, "echo $((2 ** 3))"));
    }

    #[test]
    fn prop_checkBashisms142() {
        assert!(emits(bashism, "make |& less"));
    }

    #[test]
    fn prop_checkBashisms143() {
        assert!(emits(bashism, "a=(foo bar)"));
    }

    #[test]
    fn prop_checkBashisms144() {
        assert!(emits(bashism, "coproc foo { :; }"));
    }

    #[test]
    fn prop_checkBashisms145a() {
        assert!(emits(bashism, "#!/bin/sh\nf() { local i=; }"));
    }

    #[test]
    fn prop_checkBashisms145b() {
        assert!(!emits(bashism, "#!/bin/dash\nf() { local i=; }"));
    }

    #[test]
    fn prop_checkBashisms146() {
        assert!(emits(bashism, "readarray < file"));
    }

    #[test]
    fn prop_checkBashisms147() {
        assert!(emits(bashism, "[ -R ref ]"));
    }

    #[test]
    fn prop_checkBashisms148() {
        assert!(emits(bashism, "[ -N file ]"));
    }

    #[test]
    fn prop_checkBashisms149() {
        assert!(emits(bashism, "[ -G file ]"));
    }

    #[test]
    fn prop_checkBashisms150() {
        assert!(emits(bashism, "[ -O file ]"));
    }

    #[test]
    fn prop_checkBashisms151() {
        assert!(!emits(
            bashism,
            "#!/bin/busybox sh\npwd | tee >(gzip > log.gz)"
        ));
    }

    // checkBraceExpansionVars (SC2051 / SC2175)

    #[test]
    fn prop_checkBraceExpansionVars1() {
        assert!(emits(brace_expansion_vars, "echo {1..$n}"));
    }

    #[test]
    fn prop_checkBraceExpansionVars2() {
        assert!(!emits(brace_expansion_vars, "echo {1,3,$n}"));
    }

    #[test]
    fn prop_checkBraceExpansionVars3() {
        assert!(emits(brace_expansion_vars, "eval echo DSC{0001..$n}.jpg"));
    }

    /// Bash prints the `$` in each of the first list, and makes no range of the text around it.
    #[test]
    fn a_dollar_that_is_text_in_a_brace_list_is_no_variable_in_a_range() {
        for script in [
            "echo {a,'$..2'}",
            "echo {a,1..'$'}",
            "echo {a,\\$..2}",
            "echo {a,$..2}",
            "echo {a,\"\\$..2\"}",
            "echo {a,$'$..2'}",
            "eval echo {a,'$..2'}",
        ] {
            assert!(!emits(brace_expansion_vars, script), "{script}");
        }
        for script in [
            "echo {a,1..$n}",
            "echo {a,\"$n\"..2}",
            "echo {'$..2',1..$n}",
        ] {
            assert!(emits(brace_expansion_vars, script), "{script}");
        }
    }

    #[test]
    fn prop_checkBraceExpansionVars4() {
        assert!(emits(brace_expansion_vars, "echo {$i..100}"));
    }

    // checkMultiDimensionalArrays (SC2180)

    #[test]
    fn prop_checkMultiDimensionalArrays1() {
        assert!(emits(multi_dimensional_arrays, "foo[a][b]=3"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays2() {
        assert!(!emits(multi_dimensional_arrays, "foo[a]=3"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays3() {
        assert!(emits(multi_dimensional_arrays, "foo=( [a][b]=c )"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays4() {
        assert!(!emits(multi_dimensional_arrays, "foo=( [a]=c )"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays5() {
        assert!(emits(multi_dimensional_arrays, "echo ${foo[bar][baz]}"));
    }

    #[test]
    fn prop_checkMultiDimensionalArrays6() {
        assert!(!emits(multi_dimensional_arrays, "echo ${foo[bar]}"));
    }

    #[test]
    fn two_bracket_pairs_are_one_dimension_unless_adjacent() {
        // `^\[.*\]\[.*\]` needs a `][`; `[]s[]` has none.
        assert!(!emits(multi_dimensional_arrays, "echo \"${a[]s[]}\""));
        assert!(emits(multi_dimensional_arrays, "echo ${a[][b]}"));
    }

    #[test]
    fn a_variable_the_flow_assigns_is_not_a_bashism() {
        // `isAssigned` reads `variableFlow`, so what `read` and `coproc`
        // assign counts as much as `_=` would.
        assert!(!emits_code_shell(
            bashism,
            "read _ x; echo $_",
            3028,
            Shell::Sh
        ));
        assert!(emits_code_shell(bashism, "echo $_", 3028, Shell::Sh));
        assert!(!emits_code_shell(
            bashism,
            "coproc $COPROC",
            3028,
            Shell::BusyboxSh
        ));
        assert!(emits_code_shell(
            bashism,
            "echo $COPROC",
            3028,
            Shell::BusyboxSh
        ));
    }

    // checkMultipleBangs (SC2325)

    #[test]
    fn prop_checkMultipleBangs1() {
        assert!(emits(multiple_bangs, "! ! true"));
    }

    #[test]
    fn prop_checkMultipleBangs2() {
        assert!(!emits(multiple_bangs, "! true"));
    }

    // checkBangAfterPipe (SC2326)

    #[test]
    fn prop_checkBangAfterPipe1() {
        assert!(emits(bang_after_pipe, "true | ! true"));
    }

    #[test]
    fn prop_checkBangAfterPipe2() {
        assert!(!emits(bang_after_pipe, "true | ( ! true )"));
    }

    #[test]
    fn prop_checkBangAfterPipe3() {
        assert!(!emits(bang_after_pipe, "! ! true | true"));
    }

    // checkNegatedUnaryOps (SC2332)

    #[test]
    fn prop_checkNegatedUnaryOps1() {
        assert!(emits(negated_unary_ops, "[ ! -o braceexpand ]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps2() {
        assert!(!emits(negated_unary_ops, "[ -o braceexpand ]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps3() {
        assert!(!emits(negated_unary_ops, "[[ ! -o braceexpand ]]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps4() {
        assert!(!emits(negated_unary_ops, "! [ -o braceexpand ]"));
    }

    #[test]
    fn prop_checkNegatedUnaryOps5() {
        assert!(emits(negated_unary_ops, "[ ! -a file ]"));
    }
}
