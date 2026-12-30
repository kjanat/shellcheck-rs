//! Whether a script has aliases or `extglob` where a shell reads it.

use super::arithmetic_spellings::READONLY_IN_BASH;
use super::dialects::shell_hint;
use super::spellings::without_quotes;
use rshellcheck_core::Shell;
use rshellcheck_core::script::tree::Token;

/// Whether a script has aliases and a line that switches them on. Posix mode does that too.
pub fn may_expand_aliases(script: &str) -> bool {
    let text = without_quotes(script);
    let mut lines = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'));
    let switches_on = |line: &str| {
        let has = |words: [&str; 2]| words.iter().all(|word| line.contains(word));
        has(["shopt -s", "expand_aliases"])
            || has(["set -", "o posix"])
            || line.contains("posixly_correct=")
    };
    lines.any(switches_on) && text.replace("expand_aliases", "").contains("alias")
}

/// Whether bash runs `shopt -s extglob` on a line above everything but comments and commands that
/// can't keep it from that, and no other text names the option. Bash parses a whole line before it
/// runs any of it, so the option stands alone on its line.
pub fn sets_extglob(script: &str) -> bool {
    // The parser takes such characters for a space, or for nothing. Bash does neither.
    let is_odd = |c: char| {
        !matches!(c, ' ' | '\t' | '\n')
            && (c.is_whitespace() || c.is_control() || matches!(c, '\u{200b}' | '\u{feff}'))
    };
    let mut lines = script.lines();
    let is_known = |flag: &str| {
        flag.strip_prefix('-')
            .is_some_and(|flags| flags.bytes().all(|flag| b"eEux".contains(&flag)))
    };
    let shebang_is_plain = script.strip_prefix("#!").is_none_or(|rest| {
        let words = rest.lines().next().unwrap_or_default().split_whitespace();
        words
            .skip(1)
            .all(|word| is_known(word) || word.bytes().all(|c| c.is_ascii_alphanumeric()))
    });
    let is_harmless = |line: &&str| {
        let line = line.trim_start();
        line.is_empty() || line.starts_with('#') || is_harmless_command(line)
    };
    let option = lines.find(|line| !is_harmless(line));
    let text = without_quotes(script);
    shebang_is_plain
        && !script.contains(is_odd)
        && option.is_some_and(|line| is_shopt(line, true))
        // Posix mode reads some quotes in another way than `-n` does.
        && !text.contains("o posix")
        && !text.contains("posixly_correct")
        && text.matches("extglob").count() == 1
}

/// Whether a line is `shopt -s` or `shopt -u` with options that change no parsing but `extglob`.
fn is_shopt(line: &str, with_extglob: bool) -> bool {
    let harmless = [
        "checkwinsize",
        "dotglob",
        "globstar",
        "inherit_errexit",
        "lastpipe",
        "nocaseglob",
        "nocasematch",
        "nullglob",
    ];
    let words: Vec<&str> = line.split_whitespace().collect();
    let ["shopt", mode, options @ ..] = words.as_slice() else {
        return false;
    };
    let sets = options.contains(&"extglob");
    let is_known = |option: &&str| *option == "extglob" || harmless.contains(option);
    !options.is_empty()
        && options.iter().all(is_known)
        && sets == with_extglob
        && (*mode == "-s" || *mode == "-u" && !sets)
}

/// Whether a line is one command that can't stop the ones below it: a [`is_shopt`], a `set` of
/// options such as `errexit`, or an assignment of plain text. Another variable may be unset, and
/// then `nounset` stops bash. It sets `IFS` itself.
fn is_harmless_command(line: &str) -> bool {
    let is_name = |text: &str| {
        text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    };
    let line = line.trim_end();
    if let Some((name, value)) = line.split_once('=') {
        let is_plain = |c: u8| c.is_ascii_alphanumeric() || b"_-+.,:/%@".contains(&c);
        let quoted = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        let is_text = quoted.map_or_else(
            || value.bytes().all(is_plain),
            |text| text == "$IFS" || text.bytes().all(|c| c == b' ' || is_plain(c)),
        );
        let is_readonly = READONLY_IN_BASH.contains(&name);
        return is_name(name) && !name.starts_with("BASH") && !is_readonly && is_text;
    }
    let mut words = line.split_whitespace();
    if words.next() != Some("set") {
        return is_shopt(line, false);
    }
    let mut takes_name = false;
    let mut is_known = words.clone().next().is_some();
    for word in words {
        if std::mem::take(&mut takes_name) {
            is_known &= ["errexit", "errtrace", "nounset", "pipefail", "xtrace"].contains(&word);
            continue;
        }
        let flags = word.strip_prefix(['-', '+']).unwrap_or_default();
        let letters = flags.strip_suffix('o').unwrap_or(flags);
        takes_name = letters != flags;
        is_known &= !flags.is_empty() && letters.bytes().all(|flag| b"eEux".contains(&flag));
    }
    is_known && !takes_name
}

/// The literal words of a command from this one on. It can stand behind another one, such as
/// `builtin`.
fn words_from(name: &str, words: &[Token]) -> Vec<Option<String>> {
    let literal = rshellcheck_core::script::literals::get_literal_string;
    let words = words.iter().map(literal);
    words
        .skip_while(|word| word.as_deref() != Some(name))
        .collect()
}

/// Whether a command of a script [`runs_a_hidden_text`], or is a `shopt` with a word that is not all
/// there to read. Two of them can name `extglob` where one writes it with an escape. No other text
/// may name `shopt`: it can become a command.
pub fn may_undo_extglob(script: &str, filename: &str, shell: Option<&str>) -> bool {
    use rshellcheck_core::script::tree::InnerToken;
    let parsed = rshellcheck_core::script::parser::parse_script_with(
        filename,
        script,
        shell.is_some(),
        shell_hint(filename, shell),
    );
    let mut is_hidden = false;
    let mut commands = 0;
    let mut names = 0;
    parsed.root.is_none_or(|root| {
        root.visit_preorder(&mut |token| {
            if let InnerToken::T_SimpleCommand { words, .. } = &*token.inner {
                let options = words_from("shopt", words);
                is_hidden |= runs_a_hidden_text(words) || options.iter().any(Option::is_none);
                commands += usize::from(!options.is_empty());
                let is_extglob = |word: &&Option<String>| word.as_deref() == Some("extglob");
                names += options.iter().filter(is_extglob).count();
            }
        });
        is_hidden || names > 1 || without_quotes(script).matches("shopt").count() != commands
    })
}

/// Whether a text is one assignment and nothing else.
fn is_one_assignment(text: &str) -> bool {
    use rshellcheck_core::script::tree::InnerToken;
    let parsed =
        rshellcheck_core::script::parser::parse_script_with("-", text, false, Some(Shell::Bash));
    let Some(root) = &parsed.root else {
        return false;
    };
    let mut token = root;
    loop {
        token = match &*token.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Script { commands, .. } | InnerToken::T_Pipeline { commands, .. } => {
                let [only] = commands.as_slice() else {
                    return false;
                };
                only
            }
            InnerToken::T_Redirecting { redirs, cmd } if redirs.is_empty() => cmd,
            InnerToken::T_SimpleCommand { assignments, words } => {
                return assignments.len() == 1 && words.is_empty();
            }
            _ => return false,
        };
    }
}

/// Whether a command runs a text while the script goes on, and that text is not all there to read:
/// an `eval` of more than one assignment, or a `trap` with an expansion in it. What an expansion in
/// the assignment gives counts as a part of its name or value.
fn runs_a_hidden_text(words: &[Token]) -> bool {
    let eval = words_from("eval", words);
    let evaluated = &words[(words.len() - eval.len() + 1).min(words.len())..];
    let expansion = |_: &_| Some("x".to_owned());
    let text = |word| rshellcheck_core::script::literals::get_literal_string_ext(word, &expansion);
    let texts: Option<Vec<String>> = evaluated.iter().map(text).collect();
    let assigns = texts.is_some_and(|texts| is_one_assignment(&texts.join(" ")));
    let trap = words_from("trap", words);
    let is_late = |signal: &Option<String>| {
        let signal = signal.as_ref().map(|signal| signal.to_uppercase());
        signal.is_some_and(|signal| !["DEBUG", "ERR", "RETURN"].contains(&signal.as_str()))
    };
    let is_readable = |word: &Option<String>| {
        let word = word.as_deref();
        word.is_some_and(|word| !word.contains("eval"))
    };
    !eval.is_empty() && !assigns
        || !trap.iter().skip(2).all(is_late) && !trap.iter().all(is_readable)
}
