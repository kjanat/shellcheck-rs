//! Syntax and commands that the shell of the script does not have.
//!
//! `SC3001` to `SC3067`

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::finding::warn;
use crate::checks::registry::ForShell;
use crate::facts::context::Parameters;
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::words::is_glob;
use crate::facts::words::is_only_redirection;
use crate::script::commands::arguments;
use crate::script::commands::get_leading_flags;
use crate::script::commands::is_flag;
use crate::script::literals::get_literal_string;
use crate::script::literals::only_literal_string;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_posix_name;
use crate::script::names::is_variable_char;
use crate::script::tree::AssignmentMode;
use crate::script::tree::ConditionType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::InnerToken::T_Arithmetic;
use crate::script::tree::InnerToken::T_Array;
use crate::script::tree::InnerToken::T_Assignment;
use crate::script::tree::InnerToken::T_Backticked;
use crate::script::tree::InnerToken::T_BraceExpansion;
use crate::script::tree::InnerToken::T_CoProc;
use crate::script::tree::InnerToken::T_Condition;
use crate::script::tree::InnerToken::T_DollarBraced;
use crate::script::tree::InnerToken::T_DollarBracket;
use crate::script::tree::InnerToken::T_DollarDoubleQuoted;
use crate::script::tree::InnerToken::T_DollarExpansion;
use crate::script::tree::InnerToken::T_DollarSingleQuoted;
use crate::script::tree::InnerToken::T_Extglob;
use crate::script::tree::InnerToken::T_FdRedirect;
use crate::script::tree::InnerToken::T_ForArithmetic;
use crate::script::tree::InnerToken::T_Function;
use crate::script::tree::InnerToken::T_Glob;
use crate::script::tree::InnerToken::T_HereString;
use crate::script::tree::InnerToken::T_IoFile;
use crate::script::tree::InnerToken::T_Literal;
use crate::script::tree::InnerToken::T_Pipe;
use crate::script::tree::InnerToken::T_ProcSub;
use crate::script::tree::InnerToken::T_SelectIn;
use crate::script::tree::InnerToken::T_SimpleCommand;
use crate::script::tree::InnerToken::T_SourceCommand;
use crate::script::tree::InnerToken::TA_Binary;
use crate::script::tree::InnerToken::TA_Expansion;
use crate::script::tree::InnerToken::TA_Unary;
use crate::script::tree::InnerToken::TA_Variable;
use crate::script::tree::InnerToken::TC_Binary;
use crate::script::tree::InnerToken::TC_Unary;
use crate::script::tree::Token;
use crate::shells::builtins::Builtins;
use crate::shells::builtins::EchoFlags;
use crate::shells::feature::Feature;
use crate::shells::known_variables::BASH_DYNAMIC_VARIABLES;
use crate::shells::known_variables::BASH_VARIABLES;

pub fn check_bashisms() -> ForShell {
    ForShell::new(
        // bash and ksh93 have what these are about.
        |shell| shell.builtins().is_some(),
        bashism,
    )
}

/// ksh93 has what the other bashisms are about. It refuses the whole script for `${a^}`.
pub fn check_case_modification_in_ksh() -> ForShell {
    ForShell::new(
        |shell| shell.builtins().is_none() && shell.lacks(3059),
        |p, t, out| {
            if let T_DollarBraced { op, .. } = &*t.inner {
                case_modification(p, t.id(), &with_ascii_names(p, op), out);
            }
        },
    )
}

/// `warnMsg`: names the shell when a run in it has shown what it lacks.
fn warn_msg(out: &mut Out, p: &Parameters, id: Id, code: i64, s: &str) {
    if p.dialect.is_any_sh() {
        warn(out, id, code, &format!("In POSIX sh, {s} undefined."));
    } else {
        let shell = p.dialect.name();
        err(out, id, code, &format!("In {shell}, {s} not supported."));
    }
}

/// `warnMsg` for what `code` alone is about.
fn warn_lacking(out: &mut Out, p: &Parameters, id: Id, code: i64, s: &str) {
    if p.dialect.lacks(code) {
        warn_msg(out, p, id, code, s);
    }
}

/// `warnMsg` for one of the things that `code` is about, unless the lists of the shell have it.
fn warn_unlisted(
    out: &mut Out,
    p: &Parameters,
    id: Id,
    code: i64,
    s: &str,
    is_listed: impl Fn(&Builtins) -> bool,
) {
    // The lists of `sh` are those of POSIX, and the runs in FreeBSD and NetBSD know more than these.
    if p.dialect.builtins().is_some_and(|b| !is_listed(b))
        && (!p.dialect.is_any_sh() || p.dialect.lacks(code))
    {
        warn_msg(out, p, id, code, s);
    }
}

/// The code and the message about an operator with two sides.
fn bashism_binary_test(op: &str) -> Option<(i64, String)> {
    Some(match op {
        "<" | ">" | "\\<" | "\\>" | "<=" | ">=" | "\\<=" | "\\>=" => {
            (3012, format!("lexicographical {op} is"))
        }
        "==" => (3014, format!("{op} in place of = is")),
        "=~" => (3015, format!("{op} regex matching is")),
        _ => return None,
    })
}

/// The code and the message about an operator with one side.
fn bashism_unary_test(op: &str) -> Option<(i64, String)> {
    Some(match op {
        "-v" => (
            3016,
            format!("test {op} (in place of [ -n \"${{var+x}}\" ]) is"),
        ),
        "-a" => (3017, format!("unary {op} in place of -e is")),
        "-o" => (3062, format!("test {op} to check options is")),
        "-R" => (3063, format!("test {op} and namerefs in general are")),
        "-N" => (3064, format!("test {op} is")),
        "-k" => (3065, format!("test {op} is")),
        "-G" => (3066, format!("test {op} is")),
        "-O" => (3067, format!("test {op} is")),
        _ => return None,
    })
}

fn check_test_op(
    out: &mut Out,
    p: &Parameters,
    id: Id,
    brackets: ConditionType,
    op: &str,
    table: fn(&str) -> Option<(i64, String)>,
) {
    let Some((code, msg)) = table(op) else { return };
    let op = op.trim_start_matches('\\');
    warn_unlisted(out, p, id, code, &msg, |b| {
        // The message about `[[ ]]` itself covers the operators that `[ ]` has too.
        let has_double = !b.double_brackets.is_empty();
        let operators = match brackets {
            ConditionType::DoubleBracket if has_double => b.double_brackets,
            _ => b.single_brackets,
        };
        operators.contains(&op)
    });
}

/// SC3028, for a variable that bash sets and this shell does not.
fn check_bash_variable(out: &mut Out, p: &Parameters, id: Id, var: &str) {
    if BASH_DYNAMIC_VARIABLES.contains(&var) || (BASH_VARIABLES.contains(&var) && !p.assigns(var)) {
        warn_unlisted(out, p, id, 3028, &format!("{var} is"), |b| {
            b.variables.contains(&var)
        });
    }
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

/// What stands behind the name and the index in the text of an expansion, where it has a name.
fn change_in(s: &[char]) -> Option<char> {
    let name = s.iter().take_while(|&&c| is_v_star_at(c)).count();
    let modifier: String = s[name..].iter().collect();
    let change = after_an_index(&modifier).chars().next();
    change.filter(|_| name > 0)
}

fn re_3059(s: &[char]) -> bool {
    matches!(change_in(s), Some(',' | '^'))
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
    change_in(s) == Some('/')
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
            warn_lacking(out, p, id, 3001, "process substitution is");
        }
        T_Extglob { .. } => warn_lacking(out, p, id, 3002, "extglob is"),
        T_DollarSingleQuoted(_) => {
            // POSIX has it since 2024, so `sh` gets no answer here.
            if p.dialect.support(Feature::AnsiCQuotes).in_every_version() == Some(false) {
                warn_msg(out, p, id, 3003, "$'..' is");
            }
        }
        T_DollarDoubleQuoted(_) => warn_lacking(out, p, id, 3004, "$\"..\" is"),
        T_ForArithmetic { .. } => warn_lacking(out, p, id, 3005, "arithmetic for loops are"),
        T_Arithmetic(_) => warn_lacking(out, p, id, 3006, "standalone ((..)) is"),
        T_DollarBracket(_) => warn_lacking(out, p, id, 3007, "$[..] in place of $((..)) is"),
        T_SelectIn { .. } => warn_lacking(out, p, id, 3008, "select loops are"),
        T_BraceExpansion(_) => warn_lacking(out, p, id, 3009, "brace expansion is"),
        T_Condition {
            typ: ConditionType::DoubleBracket,
            ..
        } => {
            warn_lacking(out, p, id, 3010, "[[ ]] is");
        }
        T_HereString(_) => warn_lacking(out, p, id, 3011, "here-strings are"),

        TC_Binary { typ, op, .. } => check_test_op(out, p, id, *typ, op, bashism_binary_test),
        TC_Unary { typ, op, .. } => check_test_op(out, p, id, *typ, op, bashism_unary_test),

        TA_Unary { op, .. } if matches!(op.as_str(), "|++" | "|--" | "++|" | "--|") => {
            let filtered: String = op.chars().filter(|&c| c != '|').collect();
            warn_lacking(out, p, id, 3018, &format!("{filtered} is"));
        }
        TA_Binary { op, .. } if op == "**" => {
            warn_lacking(out, p, id, 3019, "exponentials are");
        }

        T_FdRedirect { fd, target } => bashism_fd_redirect(p, id, fd, target, out),

        T_Assignment {
            mode: AssignmentMode::Append,
            ..
        } => {
            warn_lacking(out, p, id, 3024, "+= is");
        }

        T_IoFile { file, .. } => bashism_io_file(p, id, file, out),

        T_Glob(s) if s.contains("[^") => {
            warn_lacking(
                out,
                p,
                id,
                3026,
                "^ in place of ! in glob bracket expressions is",
            );
        }

        // Dash, busybox, yash and bosh refuse the `[` of `$((a[1] + 1))`.
        TA_Variable { indices, .. } if !indices.is_empty() => {
            warn_lacking(out, p, id, 3054, "array references are");
        }
        TA_Variable { name, .. } => check_bash_variable(out, p, id, name),

        T_Pipe(op) if op == "|&" => warn_lacking(out, p, id, 3029, "|& in place of 2>&1 | is"),
        T_Array(_) => warn_lacking(out, p, id, 3030, "arrays are"),
        T_CoProc { .. } => warn_lacking(out, p, id, 3032, "coproc is"),

        T_Function { name, .. } if !is_posix_name(name) => {
            warn_lacking(
                out,
                p,
                id,
                3033,
                "naming functions outside [a-zA-Z_][a-zA-Z0-9_]* is",
            );
        }

        T_DollarExpansion(list) if list.len() == 1 && is_only_redirection(&list[0]) => {
            warn_lacking(out, p, id, 3034, "$(<file) to read files is");
        }
        T_Backticked(list) if list.len() == 1 && is_only_redirection(&list[0]) => {
            warn_lacking(out, p, id, 3035, "`<file` to read files is");
        }

        T_DollarBraced { op, .. } => bashism_dollar_braced(p, id, op, out),

        T_SourceCommand { includer, .. } => {
            if crate::script::commands::get_command_name(includer).as_deref() == Some("source") {
                warn_unlisted(out, p, id, 3051, "'source' in place of '.' is", |b| {
                    b.commands.contains(&"source")
                });
            }
        }

        TA_Expansion(pieces) => {
            if let Some(first) = pieces.first()
                && let T_Literal(s) = &*first.inner
                && matches_radix(s)
            {
                warn_lacking(out, p, first.id(), 3052, "arithmetic base conversion is");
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
        warn_lacking(out, p, id, 3020, "&> is");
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
            warn_lacking(out, p, id, 3021, ">& filename (as opposed to >& fd) is");
        }
        return;
    }
    // named file descriptors  (T_FdRedirect ('{':_) _)
    if fd.starts_with('{') {
        warn_lacking(out, p, id, 3022, "named file descriptors are");
        return;
    }
    // FDs outside 0-9  (all digits, length > 1)
    if fd.len() > 1 && fd.chars().all(|c| c.is_ascii_digit()) {
        warn_lacking(out, p, id, 3023, "FDs outside 0-9 are");
    }
}

fn bashism_io_file(p: &Parameters, id: Id, file: &Token, out: &mut Out) {
    let f = only_literal_string(file);
    if f.starts_with("/dev/tcp") || f.starts_with("/dev/udp") {
        warn_lacking(out, p, id, 3025, "/dev/{tcp,udp} is");
    } else if is_glob(file) {
        warn_lacking(out, p, id, 3031, "redirecting to/from globs is");
    }
}

/// The text of an expansion for the expressions here, which know the ASCII letters of a name.
fn with_ascii_names(p: &Parameters, op: &Token) -> Vec<char> {
    let is_another_letter = |c: char| !c.is_ascii() && is_variable_char(p.dialect, c);
    oversimplify_concat(op)
        .chars()
        .map(|c| if is_another_letter(c) { 'a' } else { c })
        .collect()
}

fn case_modification(p: &Parameters, id: Id, text: &[char], out: &mut Out) {
    if re_3059(text) {
        warn_lacking(out, p, id, 3059, "case modification is");
    }
}

fn bashism_dollar_braced(p: &Parameters, id: Id, op: &Token, out: &mut Out) {
    let s = oversimplify_concat(op);
    let cs = with_ascii_names(p, op);
    if re_3057(&cs) {
        warn_lacking(out, p, id, 3057, "string indexing is");
    }
    if re_3058(&cs) {
        warn_lacking(out, p, id, 3058, "string operations on $@/$* are");
    }
    if re_3060(&cs) {
        warn_lacking(out, p, id, 3060, "string replacement is");
    }
    if re_3053(&cs) {
        warn_lacking(out, p, id, 3053, "indirect expansion is");
    }
    if re_3054(&cs) {
        warn_lacking(out, p, id, 3054, "array references are");
    }
    if re_3055(&cs) {
        warn_lacking(out, p, id, 3055, "array key expansion is");
    }
    if re_3056(&cs) {
        warn_lacking(out, p, id, 3056, "name matching prefixes are");
    }
    case_modification(p, id, &cs, out);
    let var = get_braced_reference(p.dialect, &s);
    if !has_a_fallback(&get_braced_modifier(p.dialect, &s)) {
        check_bash_variable(out, p, id, &var);
    }
}

/// Whether `${VAR-..}` or `${VAR:=..}` says what to use where the shell does not set `VAR`. With
/// `${VAR:+..}` such a shell always gets an empty text.
fn has_a_fallback(modifier: &str) -> bool {
    let modifier = modifier.strip_prefix(':').unwrap_or(modifier);
    modifier.starts_with(['-', '='])
}

fn check_simple_command(p: &Parameters, t: &Token, words: &[Token], out: &mut Out) {
    let id = t.id();
    let name = crate::script::commands::get_command_name(t).unwrap_or_default();
    let Some(first) = words.first().map(get_literal_string) else {
        return;
    };
    // `command shopt` and `exec shopt` never run a function.
    if first.as_deref() == Some(&*name) && is_own_function(p, &name) {
        return;
    }

    // test-command forms: `test x == y`, `test -v var`.
    if first.as_deref() == Some("test") {
        let mut operator = |at: usize, table| {
            if let Some(op) = get_literal_string(&words[at]) {
                check_test_op(out, p, id, ConditionType::SingleBracket, &op, table);
            }
        };
        match words.len() {
            3 => {
                operator(1, bashism_unary_test);
            }
            4 => {
                operator(2, bashism_binary_test);
            }
            _ => {}
        }
    }

    // The name of `exec cmd` is `cmd`.
    let is_exec = first.as_deref() == Some("exec");
    if is_exec {
        check_exec(p, words, out);
    }
    match name.as_str() {
        "echo" => check_echo(p, words, out),
        _ if is_exec => {}
        "let" => warn_unlisted(out, p, id, 3039, "'let' is", |b| {
            b.commands.contains(&"let")
        }),
        "set" => check_set_options(p, t, out),
        _ => check_general_command(p, t, &name, words, out),
    }
}

/// Whether the script has a function of this name, which runs instead of a command of the shell.
fn is_own_function(p: &Parameters, command: &str) -> bool {
    let is_reported =
        UNSUPPORTED_COMMANDS.contains(&command) || matches!(command, "let" | "local" | "source");
    is_reported && p.functions().contains_key(command)
}

/// The letters of a flag as `-ne`.
fn flag_letters(word: &Token) -> Option<String> {
    let word = oversimplify_concat(word);
    word.strip_prefix('-')
        .filter(|letters| !letters.is_empty())
        .map(str::to_owned)
}

fn check_echo(p: &Parameters, words: &[Token], out: &mut Out) {
    let Some(arg) = words.get(1) else { return };
    let Some(letters) = flag_letters(arg).filter(|l| l.chars().all(|c| "eEsn".contains(c))) else {
        return;
    };
    let Some(flags) = p.dialect.builtins().map(|b| b.echo_flags) else {
        return;
    };
    if flags.take(&letters) {
        return;
    }
    if let EchoFlags::AnyOf(taken) = flags {
        let taken: Vec<String> = taken.chars().map(|c| format!("-{c}")).collect();
        let taken = taken.join(" and ");
        warn_msg(
            out,
            p,
            arg.id(),
            3036,
            &format!("echo flags besides {taken}"),
        );
    } else {
        warn_msg(out, p, arg.id(), 3037, "echo flags are");
    }
}

fn check_exec(p: &Parameters, words: &[Token], out: &mut Out) {
    let Some(shell) = p.dialect.builtins() else {
        return;
    };
    let taken = shell.flags_of("exec").unwrap_or_default();
    let mut words = words[1..].iter();
    while let Some(word) = words.next() {
        let Some(letters) = flag_letters(word).filter(|l| l != "-") else {
            return;
        };
        // `-a` takes the rest of the word as a name, or the next word.
        let end = letters.find('a').map_or(letters.len(), |a| a + 1);
        if !letters[..end].chars().all(|c| taken.contains(c)) {
            warn_unlisted(out, p, word.id(), 3038, "exec flags are", |_| false);
            return;
        }
        if letters.ends_with('a') && end == letters.len() {
            words.next();
        }
    }
}

const UNSUPPORTED_COMMANDS: &[&str] = &[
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

/// The flags that take the rest of their word for a value, as in `read -t5`.
const FLAGS_WITH_A_VALUE: &[(&str, &str)] =
    &[("printf", "v"), ("read", "adiknNptu"), ("wait", "p")];

fn check_general_command(p: &Parameters, t: &Token, name: &str, words: &[Token], out: &mut Out) {
    let id = t.id();
    let rest = &words[1..];

    // Upstream guards neither of these on the arguments: `local i=` and
    // `declare "f"=x` are both the command, whatever follows it.
    if name == "local" {
        warn_unlisted(out, p, id, 3043, "'local' is", |b| {
            b.commands.contains(&name)
        });
    }
    if UNSUPPORTED_COMMANDS.contains(&name) {
        warn_unlisted(out, p, id, 3044, &format!("'{name}' is"), |b| {
            b.commands.contains(&name)
        });
    }
    if name == "source" {
        warn_unlisted(out, p, id, 3046, "'source' in place of '.' is", |b| {
            b.commands.contains(&name)
        });
    }

    if let Some(taken) = p.dialect.builtins().and_then(|b| b.flags_of(name)) {
        let with_a_value = FLAGS_WITH_A_VALUE
            .iter()
            .find(|(command, _)| *command == name);
        let mut rest_of = None;
        for (word, flag) in get_leading_flags(t) {
            if flag.is_empty() || rest_of == Some(word.id()) {
                continue;
            }
            // `--lp` is one flag of two letters.
            if flag.len() > 1 || !taken.contains(&flag) {
                warn_unlisted(
                    out,
                    p,
                    word.id(),
                    3045,
                    &format!("{name} -{flag} is"),
                    |_| false,
                );
                break;
            }
            if with_a_value.is_some_and(|(_, flags)| flags.contains(&flag)) {
                rest_of = Some(word.id());
            }
        }
    }

    if name == "trap" {
        for token in rest.iter().skip(1) {
            if let Some(s) = get_literal_string(token) {
                check_trapped_signal(p, token.id(), &s, out);
            }
        }
    }

    if name == "printf"
        && let Some(format) = rest.first()
        && only_literal_string(format).contains("%q")
    {
        warn_lacking(out, p, format.id(), 3050, "printf %q is");
    }

    if name == "read" && rest.iter().all(is_flag) {
        warn_lacking(out, p, words[0].id(), 3061, "read without a variable is");
    }
}

fn check_trapped_signal(p: &Parameters, id: Id, signal: &str, out: &mut Out) {
    let upper = signal.to_uppercase();
    if matches!(upper.as_str(), "ERR" | "DEBUG" | "RETURN") {
        warn_unlisted(out, p, id, 3047, &format!("trapping {signal} is"), |b| {
            b.traps.contains(&upper.as_str())
        });
    }
    if upper.starts_with("SIG") {
        warn_unlisted(
            out,
            p,
            id,
            3048,
            "prefixing signal names with 'SIG' is",
            |b| b.traps.contains(&"SIG"),
        );
    }
    if upper != signal {
        warn_unlisted(
            out,
            p,
            id,
            3049,
            "using lower/mixed case for signal names is",
            |b| b.traps.contains(&"lowercase"),
        );
    }
}

fn set_starts_option(s: &str) -> bool {
    let b = s.as_bytes();
    s.starts_with('+') || (b.first() == Some(&b'-') && b.len() >= 2 && b[1] != b'-')
}

fn set_begins_double_dash(s: &str) -> bool {
    s.starts_with("--") && s.len() > 2
}

fn set_o_flag(s: &str, letters: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && (b[0] == b'-' || b[0] == b'+')
        && s.ends_with('o')
        && s[1..].chars().all(|c| letters.contains(c))
}

fn set_valid_flags(s: &str, letters: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && (b[0] == b'-' || b[0] == b'+') && s[1..].chars().all(|c| letters.contains(c))
}

fn check_set_options(p: &Parameters, t: &Token, out: &mut Out) {
    let Some(shell) = p.dialect.builtins() else {
        return;
    };
    let mut args: Vec<(Id, String)> = vec![];
    for a in arguments(t) {
        match get_literal_string(a) {
            Some(s) => args.push((a.id(), s)),
            None => break,
        }
    }
    check_set_options_rec(p, shell, &args, out);
}

/// `checkOptions` and `checkFlags`, which call each other once per argument.
/// `checkOptions` drops the option name after an `-o` flag and passes the
/// flag on. `checkFlags` reads one flag and passes the rest back.
fn check_set_options_rec(p: &Parameters, shell: &Builtins, args: &[(Id, String)], out: &mut Out) {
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
                    if set_o_flag(flag, shell.set_flags) {
                        if !shell.set_options.contains(opt)
                            && p.dialect.option_with_the_start(opt).is_none()
                        {
                            warn_unlisted(
                                out,
                                p,
                                *oid,
                                3040,
                                &format!("set option {opt} is"),
                                |_| false,
                            );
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
                    if !set_valid_flags(&flag, shell.set_flags) {
                        for letter in flag.chars().skip(1) {
                            if !shell.set_flags.contains(letter) {
                                warn_unlisted(
                                    out,
                                    p,
                                    fid,
                                    3041,
                                    &format!("set flag -{letter} is"),
                                    |_| false,
                                );
                            }
                        }
                    }
                } else if set_begins_double_dash(&flag) {
                    warn_lacking(out, p, fid, 3042, &format!("set flag {flag} is"));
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
    use super::bashism;
    use crate::interface::Shell;
    use crate::shells::dialect::Dialect;
    use crate::test_support::collect;
    use crate::test_support::emits_code_shell;
    use crate::test_support::emits_for_sh;

    #[test]
    fn prop_checkBashisms() {
        assert!(emits_for_sh(bashism, "while read a; do :; done < <(a)"));
    }

    #[test]
    fn prop_checkBashisms2() {
        assert!(!emits_for_sh(bashism, "[ foo -nt bar ]"));
    }

    #[test]
    fn prop_checkBashisms3() {
        assert!(emits_for_sh(bashism, "echo $((i++))"));
    }

    #[test]
    fn prop_checkBashisms4() {
        assert!(emits_for_sh(bashism, "rm !(*.hs)"));
    }

    #[test]
    fn prop_checkBashisms5() {
        assert!(emits_for_sh(bashism, "source file"));
    }

    #[test]
    fn prop_checkBashisms6() {
        assert!(emits_for_sh(bashism, "[ \"$a\" == 42 ]"));
    }

    #[test]
    fn prop_checkBashisms6b() {
        assert!(emits_for_sh(bashism, "test \"$a\" == 42"));
    }

    #[test]
    fn prop_checkBashisms6c() {
        assert!(emits_for_sh(bashism, "[ foo =~ bar ]"));
    }

    #[test]
    fn prop_checkBashisms6d() {
        assert!(emits_for_sh(bashism, "test foo =~ bar"));
    }

    #[test]
    fn prop_checkBashisms7() {
        assert!(emits_for_sh(bashism, "echo ${var[1]}"));
    }

    #[test]
    fn prop_checkBashisms8() {
        assert!(emits_for_sh(bashism, "echo ${!var[@]}"));
    }

    #[test]
    fn prop_checkBashisms9() {
        assert!(emits_for_sh(bashism, "echo ${!var*}"));
    }

    #[test]
    fn prop_checkBashisms10() {
        assert!(emits_for_sh(bashism, "echo ${var:4:12}"));
    }

    #[test]
    fn prop_checkBashisms11() {
        assert!(!emits_for_sh(bashism, concat!("echo ${var", ":-4}")));
    }

    #[test]
    fn prop_checkBashisms12() {
        assert!(emits_for_sh(bashism, "echo ${var//foo/bar}"));
    }

    #[test]
    fn prop_checkBashisms13() {
        assert!(emits_for_sh(bashism, "exec -c env"));
    }

    #[test]
    fn prop_checkBashisms14() {
        assert!(emits_for_sh(bashism, "echo -n \"Foo: \""));
    }

    #[test]
    fn prop_checkBashisms15() {
        assert!(emits_for_sh(bashism, "let n++"));
    }

    #[test]
    fn prop_checkBashisms16() {
        assert!(emits_for_sh(bashism, "echo $RANDOM"));
    }

    #[test]
    fn prop_checkBashisms17() {
        assert!(emits_for_sh(bashism, "echo $((RANDOM%6+1))"));
    }

    #[test]
    fn prop_checkBashisms18() {
        assert!(emits_for_sh(bashism, "foo &> /dev/null"));
    }

    #[test]
    fn prop_checkBashisms19() {
        assert!(emits_for_sh(bashism, "foo > file*.txt"));
    }

    #[test]
    fn prop_checkBashisms20() {
        assert!(emits_for_sh(bashism, "read -ra foo"));
    }

    #[test]
    fn prop_checkBashisms21() {
        assert!(emits_for_sh(bashism, "[ -a foo ]"));
    }

    #[test]
    fn prop_checkBashisms21b() {
        assert!(emits_for_sh(bashism, "test -a foo"));
    }

    #[test]
    fn prop_checkBashisms22() {
        assert!(!emits_for_sh(bashism, "[ foo -a bar ]"));
    }

    #[test]
    fn prop_checkBashisms23() {
        assert!(emits_for_sh(bashism, "trap mything ERR INT"));
    }

    #[test]
    fn prop_checkBashisms24() {
        assert!(!emits_for_sh(bashism, "trap mything INT TERM"));
    }

    #[test]
    fn prop_checkBashisms25() {
        assert!(emits_for_sh(bashism, "cat < /dev/tcp/host/123"));
    }

    #[test]
    fn prop_checkBashisms26() {
        assert!(emits_for_sh(bashism, "trap mything ERR SIGTERM"));
    }

    #[test]
    fn prop_checkBashisms27() {
        assert!(emits_for_sh(bashism, "echo *[^0-9]*"));
    }

    #[test]
    fn prop_checkBashisms28() {
        assert!(emits_for_sh(bashism, "exec {n}>&2"));
    }

    #[test]
    fn prop_checkBashisms29() {
        assert!(emits_for_sh(bashism, "echo ${!var}"));
    }

    #[test]
    fn prop_checkBashisms30() {
        assert!(emits_for_sh(bashism, "printf -v '%s' \"$1\""));
    }

    #[test]
    fn prop_checkBashisms31() {
        assert!(emits_for_sh(bashism, "printf '%q' \"$1\""));
    }

    #[test]
    fn prop_checkBashisms32() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\n[ foo -nt bar ]"));
    }

    #[test]
    fn prop_checkBashisms33() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho -n foo"));
    }

    #[test]
    fn prop_checkBashisms34() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\necho -n foo"));
    }

    #[test]
    fn prop_checkBashisms35() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\nlocal foo"));
    }

    #[test]
    fn prop_checkBashisms36() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\nread -p foo -r bar"));
    }

    #[test]
    fn prop_checkBashisms37() {
        assert!(!emits_for_sh(bashism, "HOSTNAME=foo; echo $HOSTNAME"));
    }

    #[test]
    fn prop_checkBashisms38() {
        assert!(emits_for_sh(bashism, "RANDOM=9; echo $RANDOM"));
    }

    #[test]
    fn prop_checkBashisms39() {
        assert!(emits_for_sh(bashism, "foo-bar() { true; }"));
    }

    #[test]
    fn prop_checkBashisms40() {
        assert!(emits_for_sh(bashism, "echo $(<file)"));
    }

    #[test]
    fn prop_checkBashisms41() {
        assert!(emits_for_sh(bashism, "echo `<file`"));
    }

    #[test]
    fn prop_checkBashisms42() {
        assert!(emits_for_sh(bashism, "trap foo int"));
    }

    #[test]
    fn prop_checkBashisms43() {
        assert!(emits_for_sh(bashism, "trap foo sigint"));
    }

    #[test]
    fn prop_checkBashisms44() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\ntrap foo int"));
    }

    #[test]
    fn prop_checkBashisms45() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\ntrap foo INT"));
    }

    #[test]
    fn prop_checkBashisms46() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\ntrap foo SIGINT"));
    }

    #[test]
    fn prop_checkBashisms47() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\necho foo 42>/dev/null"));
    }

    #[test]
    fn prop_checkBashisms48() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\necho $LINENO"));
    }

    #[test]
    fn prop_checkBashisms49() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\necho $MACHTYPE"));
    }

    #[test]
    fn prop_checkBashisms50() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\ncmd >& file"));
    }

    #[test]
    fn prop_checkBashisms51() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\ncmd 2>&1"));
    }

    #[test]
    fn prop_checkBashisms52() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\ncmd >&2"));
    }

    #[test]
    fn prop_checkBashisms52b() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\ncmd >& $var"));
    }

    #[test]
    fn prop_checkBashisms52c() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\ncmd >& $dir/$var"));
    }

    #[test]
    fn prop_checkBashisms53() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nprintf -- -f\n"));
    }

    #[test]
    fn prop_checkBashisms54() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nfoo+=bar"));
    }

    #[test]
    fn prop_checkBashisms55() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho ${@%foo}"));
    }

    #[test]
    fn prop_checkBashisms56() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\necho ${##}"));
    }

    #[test]
    fn prop_checkBashisms57() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\nulimit -m unlimited"));
    }

    #[test]
    fn prop_checkBashisms58() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nulimit -x unlimited"));
    }

    #[test]
    fn prop_checkBashisms59() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\njobs -s"));
    }

    #[test]
    fn prop_checkBashisms60() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\njobs -p"));
    }

    #[test]
    fn prop_checkBashisms61() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\njobs -lp"));
    }

    #[test]
    fn prop_checkBashisms62() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nexport -f foo"));
    }

    #[test]
    fn prop_checkBashisms63() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nexport -p"));
    }

    #[test]
    fn prop_checkBashisms64() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nreadonly -a"));
    }

    #[test]
    fn prop_checkBashisms65() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nreadonly -p"));
    }

    #[test]
    fn prop_checkBashisms66() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\ncd -P ."));
    }

    #[test]
    fn prop_checkBashisms67() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\ncd -P -e ."));
    }

    #[test]
    fn prop_checkBashisms68() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\numask -p"));
    }

    #[test]
    fn prop_checkBashisms69() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\numask -S"));
    }

    #[test]
    fn prop_checkBashisms70() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\ntrap -l"));
    }

    #[test]
    fn prop_checkBashisms71() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\ntype -a ls"));
    }

    #[test]
    fn prop_checkBashisms72() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\ntype ls"));
    }

    #[test]
    fn prop_checkBashisms73() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nunset -n namevar"));
    }

    #[test]
    fn prop_checkBashisms74() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nunset -f namevar"));
    }

    #[test]
    fn prop_checkBashisms75() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\necho \"-n foo\""));
    }

    #[test]
    fn prop_checkBashisms76() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\necho \"-ne foo\""));
    }

    #[test]
    fn prop_checkBashisms77() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\necho -Q foo"));
    }

    #[test]
    fn prop_checkBashisms78() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho -ne foo"));
    }

    #[test]
    fn prop_checkBashisms79() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nhash -l"));
    }

    #[test]
    fn prop_checkBashisms80() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nhash -r"));
    }

    #[test]
    fn prop_checkBashisms81() {
        // Upstream asserts silence, but each dash says "Illegal option -v".
        assert!(emits_for_sh(bashism, "#!/bin/dash\nhash -v"));
    }

    #[test]
    fn prop_checkBashisms82() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/sh\nset -v +o allexport -o errexit -C"
        ));
    }

    #[test]
    fn prop_checkBashisms83() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nset --"));
    }

    #[test]
    fn prop_checkBashisms84() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nset -o pipefail"));
    }

    #[test]
    fn prop_checkBashisms85() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nset -B"));
    }

    #[test]
    fn prop_checkBashisms86() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\nset -o emacs"));
    }

    #[test]
    fn prop_checkBashisms87() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nset -o emacs"));
    }

    #[test]
    fn prop_checkBashisms88() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/sh\nset -- wget -o foo 'https://some.url'"
        ));
    }

    #[test]
    fn prop_checkBashisms89() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nopts=$-\nset -\"$opts\""));
    }

    #[test]
    fn prop_checkBashisms90() {
        assert!(!emits_for_sh(bashism, "#!/bin/sh\nset -o \"$opt\""));
    }

    #[test]
    fn prop_checkBashisms91() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nwait -n"));
    }

    #[test]
    fn prop_checkBashisms92() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho $((16#FF))"));
    }

    #[test]
    fn prop_checkBashisms93() {
        assert!(emits_for_sh(
            bashism,
            "#!/bin/sh\necho $(( 10#$(date +%m) ))"
        ));
    }

    #[test]
    fn prop_checkBashisms94() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\n[ -v var ]"));
    }

    #[test]
    fn prop_checkBashisms95() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho $_"));
    }

    #[test]
    fn prop_checkBashisms96() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\necho $_"));
    }

    #[test]
    fn prop_checkBashisms97() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho ${var,}"));
    }

    #[test]
    fn prop_checkBashisms98() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\necho ${var^^}"));
    }

    #[test]
    fn prop_checkBashisms99() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\necho [^f]oo"));
    }

    #[test]
    fn prop_checkBashisms100() {
        assert!(emits_for_sh(bashism, "read -r"));
    }

    #[test]
    fn prop_checkBashisms101() {
        assert!(emits_for_sh(bashism, "read"));
    }

    #[test]
    fn prop_checkBashisms102() {
        assert!(!emits_for_sh(bashism, "read -r foo"));
    }

    #[test]
    fn prop_checkBashisms103() {
        assert!(!emits_for_sh(bashism, "read foo"));
    }

    #[test]
    fn prop_checkBashisms104() {
        assert!(!emits_for_sh(bashism, "read ''"));
    }

    #[test]
    fn prop_checkBashisms105() {
        assert!(!emits_for_sh(bashism, "#!/bin/busybox sh\nset -o pipefail"));
    }

    #[test]
    fn prop_checkBashisms106() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx=x\n[[ \"$x\" = \"$x\" ]]"
        ));
    }

    #[test]
    fn prop_checkBashisms107() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx=x\n[ \"$x\" == \"$x\" ]"
        ));
    }

    #[test]
    fn prop_checkBashisms108() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\necho magic &> /dev/null"
        ));
    }

    #[test]
    fn prop_checkBashisms109() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\ntrap stop EXIT SIGTERM"
        ));
    }

    #[test]
    fn prop_checkBashisms110() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nsource /dev/null"
        ));
    }

    #[test]
    fn prop_checkBashisms111() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\nx='test'\n${x:0:3}"));
    }

    #[test]
    fn prop_checkBashisms112() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx='test'\n${x:0:3}"
        ));
    }

    #[test]
    fn prop_checkBashisms113() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\nx='test'\n${x/st/xt}"));
    }

    #[test]
    fn prop_checkBashisms114() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx='test'\n${x/st/xt}"
        ));
    }

    #[test]
    fn prop_checkBashisms115() {
        assert!(emits_for_sh(bashism, "#!/bin/busybox sh\nx='test'\n${!x}"));
    }

    #[test]
    fn prop_checkBashisms116() {
        assert!(emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx='test'\n${x[1]}"
        ));
    }

    #[test]
    fn prop_checkBashisms117() {
        assert!(emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx='test'\n${!x[@]}"
        ));
    }

    #[test]
    fn prop_checkBashisms118() {
        assert!(emits_for_sh(bashism, "#!/bin/busybox sh\nxyz=1\n${!x*}"));
    }

    #[test]
    fn prop_checkBashisms119() {
        assert!(emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nx='test'\n${x^^[t]}"
        ));
    }

    #[test]
    fn prop_checkBashisms120() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\n[ x == y ]"));
    }

    #[test]
    fn prop_checkBashisms121() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/sh\n# shellcheck shell=busybox\n[ x == y ]"
        ));
    }

    #[test]
    fn prop_checkBashisms122() {
        // Upstream asserts silence, but dash prints the `$` up to 0.5.12.
        assert!(emits_for_sh(bashism, "#!/bin/dash\n$'a'"));
    }

    #[test]
    fn prop_checkBashisms123() {
        assert!(!emits_for_sh(bashism, "#!/bin/busybox sh\n$'a'"));
    }

    #[test]
    fn prop_checkBashisms124() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\ntype -p test"));
    }

    #[test]
    fn prop_checkBashisms125() {
        assert!(!emits_for_sh(bashism, "#!/bin/busybox sh\ntype -p test"));
    }

    #[test]
    fn prop_checkBashisms126() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\nread -p foo -r bar"
        ));
    }

    #[test]
    fn prop_checkBashisms127() {
        assert!(!emits_for_sh(bashism, "#!/bin/busybox sh\necho -ne foo"));
    }

    #[test]
    fn prop_checkBashisms128() {
        assert!(emits_for_sh(bashism, "#!/bin/dash\ntype -p test"));
    }

    #[test]
    fn prop_checkBashisms129() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\n[ -k /tmp ]"));
    }

    #[test]
    fn prop_checkBashisms130() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\ntest -k /tmp"));
    }

    #[test]
    fn prop_checkBashisms131() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\n[ -o errexit ]"));
    }

    #[test]
    fn prop_checkBashisms132() {
        assert!(emits_for_sh(bashism, "echo $\"hello\""));
    }

    #[test]
    fn prop_checkBashisms133() {
        assert!(emits_for_sh(bashism, "for ((;;)); do break; done"));
    }

    #[test]
    fn prop_checkBashisms134() {
        assert!(emits_for_sh(bashism, "((var))"));
    }

    #[test]
    fn prop_checkBashisms135() {
        assert!(emits_for_sh(bashism, "var=$[1 + 2]"));
    }

    #[test]
    fn prop_checkBashisms136() {
        assert!(emits_for_sh(bashism, "select x; do :; done"));
    }

    #[test]
    fn prop_checkBashisms137a() {
        assert!(emits_for_sh(bashism, "echo {a,b}"));
    }

    #[test]
    fn prop_checkBashisms137b() {
        assert!(emits_for_sh(bashism, "echo {1..3}"));
    }

    #[test]
    fn prop_checkBashisms138() {
        assert!(emits_for_sh(bashism, "[[ -z $var ]]"));
    }

    #[test]
    fn prop_checkBashisms139() {
        assert!(emits_for_sh(bashism, "cat <<< foo"));
    }

    #[test]
    fn prop_checkBashisms140a() {
        assert!(emits_for_sh(bashism, "[ a '<' b ]"));
    }

    #[test]
    fn prop_checkBashisms140b() {
        assert!(emits_for_sh(bashism, "test a \\> b"));
    }

    #[test]
    fn prop_checkBashisms141() {
        assert!(emits_for_sh(bashism, "echo $((2 ** 3))"));
    }

    #[test]
    fn prop_checkBashisms142() {
        assert!(emits_for_sh(bashism, "make |& less"));
    }

    #[test]
    fn prop_checkBashisms143() {
        assert!(emits_for_sh(bashism, "a=(foo bar)"));
    }

    #[test]
    fn prop_checkBashisms144() {
        assert!(emits_for_sh(bashism, "coproc foo { :; }"));
    }

    #[test]
    fn prop_checkBashisms145a() {
        assert!(emits_for_sh(bashism, "#!/bin/sh\nf() { local i=; }"));
    }

    #[test]
    fn prop_checkBashisms145b() {
        assert!(!emits_for_sh(bashism, "#!/bin/dash\nf() { local i=; }"));
    }

    #[test]
    fn prop_checkBashisms146() {
        assert!(emits_for_sh(bashism, "readarray < file"));
    }

    #[test]
    fn prop_checkBashisms147() {
        assert!(emits_for_sh(bashism, "[ -R ref ]"));
    }

    #[test]
    fn prop_checkBashisms148() {
        assert!(emits_for_sh(bashism, "[ -N file ]"));
    }

    #[test]
    fn prop_checkBashisms149() {
        assert!(emits_for_sh(bashism, "[ -G file ]"));
    }

    #[test]
    fn prop_checkBashisms150() {
        assert!(emits_for_sh(bashism, "[ -O file ]"));
    }

    #[test]
    fn prop_checkBashisms151() {
        assert!(!emits_for_sh(
            bashism,
            "#!/bin/busybox sh\npwd | tee >(gzip > log.gz)"
        ));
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

    /// The added shells and the three of upstream that get these checks.
    fn shells_with(code: i64, script: &str) -> String {
        const SHELLS: &str = "sh dash busybox yash posh bosh mksh oksh loksh zsh osh brush";
        crate::test_support::shells_with(SHELLS, code, script)
    }

    /// Each row was run in every shell. The third column has those where the script fails.
    #[test]
    fn each_shell_gets_the_warnings_about_the_syntax_it_lacks() {
        const POSIX: &str = "sh dash busybox yash posh bosh";
        const KSH: &str = "mksh oksh loksh";
        for (code, script, without) in [
            (
                3003,
                "echo $'a\\tb'",
                "dash posh bosh oksh loksh".to_owned(),
            ),
            (
                3005,
                "for ((i=0;i<2;i++)); do :; done",
                format!("{POSIX} {KSH}"),
            ),
            (
                3008,
                "select x in a b; do break; done",
                "sh dash busybox yash posh osh brush".to_owned(),
            ),
            (
                3011,
                "cat <<< hi",
                "sh dash busybox posh bosh oksh loksh".to_owned(),
            ),
            (
                3014,
                "x=1; [ \"$x\" == 1 ]",
                "sh dash posh bosh zsh".to_owned(),
            ),
            (
                3060,
                "x=abc; echo \"${x//b/d}\"",
                "sh dash posh bosh oksh loksh".to_owned(),
            ),
            (2051, "n=3; echo {1..$n}", "osh brush".to_owned()),
            (
                2079,
                "echo $((1.5 * 2))",
                format!("sh dash busybox posh bosh {KSH} osh brush"),
            ),
            (2325, "! ! true", "sh dash busybox yash zsh".to_owned()),
            (
                2326,
                "true | ! false",
                "sh dash busybox yash zsh osh brush".to_owned(),
            ),
        ] {
            assert_eq!(shells_with(code, script), without, "SC{code}: {script}");
        }
    }

    /// `echo -e a` prints `a` in FreeBSD 14.5 and 15.1 and in NetBSD 10.2 and 11.0, and `-e a` in the others.
    #[test]
    fn echo_takes_flags_in_the_sh_of_freebsd_and_netbsd() {
        for (dialect, is_reported) in [
            (Dialect::FreebsdSh, false),
            (Dialect::NetbsdSh, false),
            (Dialect::Bosh, true),
            (Dialect::Yash, true),
        ] {
            let name = dialect.name();
            let reported = crate::test_support::shells_with(name, 3037, "echo -e a");
            assert_eq!(!reported.is_empty(), is_reported, "{name}");
        }
    }

    /// What `bin/sh/bltin/echo.c` of FreeBSD and NetBSD prints: `a` for the first two, and the
    /// flag and `a` for the others.
    #[test]
    fn echo_prints_the_other_flags_in_the_sh_of_freebsd_and_netbsd() {
        for (script, is_reported) in [
            ("echo -n a", false),
            ("echo -e a", false),
            ("echo -E a", true),
            ("echo -ne a", true),
            ("echo -en a", true),
        ] {
            for dialect in [Dialect::FreebsdSh, Dialect::NetbsdSh] {
                let name = dialect.name();
                let reported = crate::test_support::shells_with(name, 3037, script);
                assert_eq!(!reported.is_empty(), is_reported, "{name}: {script}");
            }
        }
    }

    /// What busybox, mksh, yash and zsh say to each, such as `exec: illegal option -c`.
    #[test]
    fn each_option_of_exec_counts() {
        for (script, dialect, is_reported) in [
            ("exec -a n true", Dialect::BusyboxSh, false),
            ("exec -a n -c true", Dialect::BusyboxSh, true),
            ("exec -an -l true", Dialect::BusyboxSh, true),
            ("exec -a n true -c", Dialect::BusyboxSh, false),
            ("exec -a -c true", Dialect::BusyboxSh, false),
            ("exec -a n -- -c", Dialect::BusyboxSh, false),
            ("exec -an -l true", Dialect::Mksh, true),
            ("exec -an -l true", Dialect::Yash, true),
            ("exec -a n -c -l true", Dialect::Zsh, false),
        ] {
            let name = dialect.name();
            let reported = crate::test_support::shells_with(name, 3038, script);
            assert_eq!(!reported.is_empty(), is_reported, "{name}: {script}");
        }
    }

    /// ksh prints `x]^` and `x]/y` here: the `]` is a part of the text behind `:-`.
    #[test]
    fn a_change_is_one_right_after_an_index() {
        for (code, script, is_reported) in [
            (3059, "a=(1); echo \"${a[0]:-x]^}\"", false),
            (3059, "a=(1); echo \"${a[0]:-\nx]^}\"", false),
            (3059, "a=(1); echo \"${a[0]^}\"", true),
            (3059, "a=(1); b=(0); echo \"${a[b[0]]^}\"", true),
            (3060, "a=(1); echo \"${a[0]:-x]/y}\"", false),
            (3060, "a=(1); b=(0); echo \"${a[b[0]]/1/2}\"", true),
        ] {
            let shells = shells_with(code, script);
            assert_eq!(
                !shells.is_empty(),
                is_reported,
                "SC{code}: {script}: {shells}"
            );
        }
    }

    #[test]
    fn each_shell_gets_the_warnings_about_the_commands_it_lacks() {
        const POSIX: &str = "sh dash busybox yash posh bosh";
        const KSH: &str = "mksh oksh loksh";
        for (code, script, without) in [
            (3018, "i=1; echo $((i++))", "sh dash".to_owned()),
            (3028, "echo \"$RANDOM\"", "sh dash posh bosh osh".to_owned()),
            (
                3028,
                "echo \"${PIPESTATUS[0]}\"",
                "sh dash busybox yash posh bosh oksh loksh zsh".to_owned(),
            ),
            (3032, "coproc cat", format!("{POSIX} {KSH} osh")),
            (3036, "echo -E a", "dash posh osh".to_owned()),
            (3038, "exec -a n ls", "sh dash posh oksh loksh".to_owned()),
            (
                3039,
                "let x=1+1; echo \"$x\"",
                "sh dash yash posh bosh osh".to_owned(),
            ),
            (3040, "set -o pipefail", "posh bosh".to_owned()),
            (
                3044,
                "typeset x=1; echo \"$x\"",
                "sh dash busybox posh bosh".to_owned(),
            ),
            (3044, "shopt -s nullglob", format!("{POSIX} {KSH} zsh")),
            (
                3045,
                "read -r -n 1 x; echo \"$x\"",
                "sh dash yash posh bosh oksh loksh zsh".to_owned(),
            ),
            (
                3045,
                "read -r -t5 x; echo \"$x\"",
                "sh dash yash posh bosh oksh loksh osh".to_owned(),
            ),
            (
                3045,
                "type -t ls",
                "sh dash yash posh bosh mksh oksh loksh zsh".to_owned(),
            ),
            (
                3045,
                "export -n PATH",
                format!("sh dash yash posh bosh {KSH} zsh"),
            ),
            (
                3046,
                "source ./x",
                "sh dash yash posh bosh oksh loksh".to_owned(),
            ),
            (
                3047,
                "trap 'echo x' ERR",
                "sh dash busybox yash posh".to_owned(),
            ),
            (3047, "trap 'echo x' DEBUG", format!("{POSIX} {KSH}")),
            (3048, "trap 'echo x' SIGINT", "sh dash posh bosh".to_owned()),
            (3049, "trap 'echo x' int", "sh posh bosh zsh".to_owned()),
            (3053, "x=PATH; echo \"${!x}\"", format!("{POSIX} {KSH} zsh")),
            (
                3057,
                "x=abc; echo \"${x:1:1}\"",
                "sh dash yash posh bosh oksh loksh".to_owned(),
            ),
        ] {
            assert_eq!(shells_with(code, script), without, "SC{code}: {script}");
        }
    }

    #[test]
    fn zsh_refuses_some_options_of_bash() {
        let without_zsh = |script: String| shells_with(3040, &script).contains("zsh");
        for option in [
            "errtrace",
            "functrace",
            "history",
            "keyword",
            "onecmd",
            "posix",
        ] {
            assert!(without_zsh(format!("set -o {option}")), "{option}");
        }
        for option in ["pipefail", "extendedglob", "NO_CASE_GLOB", "physical"] {
            assert!(!without_zsh(format!("set -o {option}")), "{option}");
        }
    }

    #[test]
    fn a_text_for_a_variable_that_the_shell_never_sets_is_reported() {
        // ksh93 does not set it either, but gets none of these checks.
        let without = "sh dash busybox yash posh bosh mksh oksh loksh";
        for script in ["echo \"${EUID:+set}\"", "echo \"${EUID+set}\""] {
            assert_eq!(shells_with(3028, script), without, "{script}");
        }
    }

    #[test]
    fn a_feature_that_the_script_can_do_without_is_no_problem() {
        for script in [
            "shopt() { :; }; shopt -s x",
            "echo \"${HOSTNAME:-$(uname -n)}\"",
            "echo \"${HOSTNAME=x}\"",
            "HOSTNAME=x; echo \"$HOSTNAME\"",
            "exec 3<&-",
        ] {
            for code in [3028, 3038, 3044, 3045] {
                assert_eq!(shells_with(code, script), "", "SC{code}: {script}");
            }
        }
    }

    #[test]
    fn the_message_names_the_shell() {
        let message = |shebang: &str| {
            let script = format!("{shebang}\necho \"${{!x}}\"");
            collect(bashism, &script)[0].comment.message.clone()
        };
        for (shebang, says) in [
            ("#!/bin/sh", "In POSIX sh, indirect expansion is undefined."),
            (
                "#!/bin/dash",
                "In dash, indirect expansion is not supported.",
            ),
            (
                "#!/bin/busybox sh",
                "In busybox, indirect expansion is not supported.",
            ),
            (
                "#!/bin/mksh",
                "In mksh, indirect expansion is not supported.",
            ),
        ] {
            assert_eq!(message(shebang), says);
        }
    }
}
