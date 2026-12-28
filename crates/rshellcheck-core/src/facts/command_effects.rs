//! The variables that a command sets or reads, such as `x` in `read -r x`
//! (`ShellCheck.AnalyzerLib.getModifiedVariableCommand`).
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::set_and_shopt::get_set_params;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::script::commands::command_flag_strings;
use crate::script::commands::get_bsd_opts;
use crate::script::commands::get_command_name;
use crate::script::commands::get_flags_until_args;
use crate::script::commands::get_generic_opts;
use crate::script::commands::get_gnu_opts;
use crate::script::commands::has_flag;
use crate::script::commands::lookup;
use crate::script::commands::without_prefixes;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_def;
use crate::script::literals::get_literal_string_ext;
use crate::script::literals::oversimplify_concat;
use crate::script::names::is_variable_char;
use crate::script::names::is_variable_name;
use crate::script::tree::AssignmentMode;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use crate::shells::known_commands::DECLARATION_COMMANDS;
use crate::shells::known_commands::FLAG_DEFINITIONS;
use crate::shells::known_commands::FLAGS_FOR_MAPFILE;
use crate::shells::known_commands::FLAGS_FOR_READ;
use std::cell::LazyCell;

/// The assignments `a=x` of a command without a name, each with the variable and its value.
pub(crate) fn values_of_variables(t: &Token) -> impl Iterator<Item = (&Token, &str, &Token)> {
    let assignments = match &*t.inner {
        InnerToken::T_SimpleCommand { assignments, words } if words.is_empty() => &assignments[..],
        _ => &[],
    };
    assignments
        .iter()
        .filter_map(|assignment| match &*assignment.inner {
            InnerToken::T_Assignment {
                mode: AssignmentMode::Assign,
                var,
                indices,
                value,
            } if indices.is_empty() => Some((assignment, var.as_str(), value)),
            _ => None,
        })
}

/// Whether a command makes the variables that it names local to a function.
pub(crate) fn makes_local(params: &Parameters, command: &Token) -> bool {
    get_command_name(command).is_some_and(|name| {
        path_iter(params, command)
            .any(|parent| commands_for_locals(params.dialect, parent).contains(&name.as_str()))
    }) && !has_flag(command, "g")
}

// getVariablesFromLiteral(Token)

/// The group of each match of `\$\{?([A-Za-z0-9_]+)`, with the letters of the dialect.
fn get_variables_from_literal(dialect: Dialect, s: &str) -> Vec<String> {
    s.split('$')
        .skip(1)
        .map(|rest| {
            let name = rest.strip_prefix('{').unwrap_or(rest);
            let takes_all = name != rest || dialect.has(Feature::LettersOutsideAsciiWithoutBraces);
            name.chars()
                .take_while(|c| (takes_all || c.is_ascii()) && is_variable_char(dialect, *c))
                .collect()
        })
        .filter(|name: &String| !name.is_empty())
        .collect()
}

pub(crate) fn get_variables_from_literal_token(dialect: Dialect, t: &Token) -> Vec<String> {
    get_variables_from_literal(dialect, &get_literal_string_def(" ", t))
}

#[derive(Clone)]
pub(crate) enum DefCtor {
    Str,
    Arr,
}

const fn apply_def(d: &DefCtor, src: DataSource) -> DataType {
    match d {
        DefCtor::Str => DataType::DataString(src),
        DefCtor::Arr => DataType::DataArray(src),
    }
}

/// `dataTypeFrom defaultType v`.
pub(crate) fn data_type_from(def: &DefCtor, value: &Token) -> DataType {
    let ctor = if matches!(&*value.inner, InnerToken::T_Array(_)) {
        DefCtor::Arr
    } else {
        def.clone()
    };
    apply_def(&ctor, DataSource::SourceFrom(vec![value.clone()]))
}

fn let_param_to_literal(
    dialect: Dialect,
    base: &Token,
    token: &Token,
) -> Vec<(Token, Token, String, DataType)> {
    let s = oversimplify_concat(token);
    let after_sign: String = s.chars().skip_while(|c| *c == '+' || *c == '-').collect();
    let var: String = after_sign
        .chars()
        .take_while(|c| is_variable_char(dialect, *c))
        .collect();
    if var.is_empty() {
        vec![]
    } else {
        vec![(
            base.clone(),
            token.clone(),
            var,
            DataType::DataString(DataSource::SourceFrom(vec![token.clone()])),
        )]
    }
}

/// Variables populated by Bats' `run`, with options ending at the command or `--`.
fn get_bats_run_variables(args: &[Token]) -> Vec<(&'static str, DataType)> {
    use DataSource::SourceExternal;
    use DataSource::SourceInteger;
    use DataType::DataArray;
    use DataType::DataString;
    let mut variables = vec![
        ("status", DataString(SourceInteger)),
        ("output", DataString(SourceExternal)),
        ("lines", DataArray(SourceExternal)),
    ];
    let separate_stderr = args
        .iter()
        .map(|arg| get_literal_string(arg).unwrap_or_default())
        .take_while(|arg| arg == "!" || (arg != "--" && arg.starts_with('-')))
        .any(|arg| arg == "--separate-stderr");
    if separate_stderr {
        variables.extend([
            ("stderr", DataString(SourceExternal)),
            ("stderr_lines", DataArray(SourceExternal)),
        ]);
    }
    variables
}

/// Whether the command `name` makes its arguments other names of variables. `has_n` says whether it has
/// the option `-n`.
pub(crate) fn declares_references(name: &str, has_n: bool) -> bool {
    name == "nameref" || has_n && matches!(name, "declare" | "typeset" | "local")
}

/// The variable that a word of `declare` and its like names: `x` in `x`, `x=1` and `"x=$y"`.
pub(crate) fn declared_name(dialect: Dialect, word: &Token) -> Option<String> {
    if let InnerToken::T_Assignment { var, .. } = &*word.inner {
        return Some(var.clone());
    }
    let text = text_with_gaps(word);
    let end = text.find(|c| !is_variable_char(dialect, c));
    let (name, behind) = text.split_at(end.unwrap_or(text.len()));
    let is_one = behind.is_empty() || behind.starts_with(['=', '[']) || behind.starts_with("+=");
    (is_one && is_variable_name(dialect, name)).then(|| name.to_string())
}

/// The text of a word, with a character that no name has for each expansion in it.
fn text_with_gaps(word: &Token) -> String {
    let part = |part: &InnerToken| match part {
        InnerToken::T_Glob(text) => Some(text.clone()),
        _ => Some("\0".to_string()),
    };
    get_literal_string_ext(word, &part).unwrap_or_default()
}

/// A variable that a command gives a value.
pub(crate) struct Filled {
    /// The word that names it, or none if the command chooses it.
    pub(crate) word: Option<Token>,
    /// `None` where the word shows no name, as in `read "$x"`.
    pub(crate) name: Option<String>,
    pub(crate) value: DataType,
}

/// The variables that `read`, `printf -v` and their like fill, for the words of such a command.
pub(crate) fn filled_variables(dialect: Dialect, words: &[Token]) -> Vec<Filled> {
    use DataSource::SourceExternal;
    use DataSource::SourceFrom;
    use DataSource::SourceInteger;
    use DataType::DataArray;
    use DataType::DataString;
    let Some((name, args)) = words.split_first() else {
        return Vec::new();
    };
    let Some(name) = get_literal_string(name) else {
        return Vec::new();
    };
    let in_word = |word: &Token, value: DataType| {
        let text = text_with_gaps(word);
        let (name, index) = text.split_at(text.find('[').unwrap_or(text.len()));
        let is_one = is_variable_name(dialect, name) && (index.is_empty() || index.ends_with(']'));
        Filled {
            word: Some(word.clone()),
            name: is_one.then(|| name.to_string()),
            value: match value {
                DataString(source) if !index.is_empty() => DataArray(source),
                value => value,
            },
        }
    };
    let behind = |flag: &str, options: Option<Vec<(String, (Token, Token))>>, value: DataType| {
        let options = options.unwrap_or_default();
        let value_of = lookup(flag, &options).map(|(_, word)| in_word(&word, value));
        value_of.into_iter().collect()
    };
    let without_a_name = |name: &str, value: DataType| {
        let name = Some(name.to_string());
        let word = None;
        vec![Filled { word, name, value }]
    };
    match name.as_str() {
        "read" => {
            let filled = read_variables(args);
            if filled.is_empty() {
                return without_a_name("REPLY", DataString(SourceExternal));
            }
            filled
                .iter()
                .map(|(word, value)| in_word(word, value.clone()))
                .collect()
        }
        "mapfile" | "readarray" => {
            let value = DataArray(SourceExternal);
            let options = get_gnu_opts(FLAGS_FOR_MAPFILE, args);
            let word = options.map_or_else(
                || {
                    let mut last = args.iter().rev();
                    let word = last.find(|word| in_word(word, value.clone()).name.is_some());
                    word.cloned()
                },
                |options| lookup("", &options).map(|(word, _)| word),
            );
            match word {
                Some(word) => vec![in_word(&word, value)],
                None => without_a_name("MAPFILE", value),
            }
        }
        "printf" => behind(
            "v",
            get_bsd_opts("v:", args),
            DataString(SourceFrom(args.to_vec())),
        ),
        "wait" => behind("p", Some(get_generic_opts(args)), DataString(SourceInteger)),
        // It puts the completions in the array, and prints none.
        "compgen" => behind("V", Some(get_generic_opts(args)), DataArray(SourceExternal)),
        "getopts" => {
            let word = args.get(1).into_iter();
            word.map(|word| in_word(word, DataString(SourceExternal)))
                .collect()
        }
        name if FLAG_DEFINITIONS.contains(&name) => {
            let flag = args.first().filter(|_| args.len() > 1).into_iter();
            flag.map(|word| Filled {
                word: Some(word.clone()),
                name: get_literal_string(word).map(|name| format!("FLAGS_{name}")),
                value: DataString(SourceExternal),
            })
            .collect()
        }
        _ => Vec::new(),
    }
}

/// The words that name the variables of a `read`.
fn read_variables(args: &[Token]) -> Vec<(Token, DataType)> {
    let text = || DataType::DataString(DataSource::SourceExternal);
    let array = || DataType::DataArray(DataSource::SourceExternal);
    let is_an_option =
        |word: &Token| get_literal_string(word).is_some_and(|word| word.starts_with('-'));
    let options = get_gnu_opts(FLAGS_FOR_READ, args);
    let named = options.as_ref().and_then(|options| lookup("a", options));
    if let Some((_, word)) = named.as_ref().filter(|(_, word)| !is_an_option(word)) {
        return vec![(word.clone(), array())];
    }
    if let Some(options) = options.filter(|_| named.is_none()) {
        let words = options.into_iter().filter(|(flag, _)| flag.is_empty());
        return words.map(|(_, (word, _))| (word, text())).collect();
    }
    // `read -ar x`, or an option that this shell doesn't have. The words at the end then are the names.
    let is_a_name =
        |word: &&Token| get_literal_string(word).is_some_and(|word| !word.starts_with('-'));
    let count = args.iter().rev().take_while(is_a_name).count();
    let flags = get_flags_until_args(&|word| word == "--", args);
    let is_array = flags.iter().any(|(_, flag)| flag == "a" || flag == "A");
    let value = || if is_array { array() } else { text() };
    let words = args[args.len() - count..].iter();
    words.map(|word| (word.clone(), value())).collect()
}

/// `getModifiedVariableCommand`: the variables that the command `base` with these words sets. Each
/// with the word that names it, and its value.
pub fn get_modified_variable_command(
    dialect: Dialect,
    base: &Token,
    words: &[Token],
) -> Vec<(Token, Token, String, DataType)> {
    let words = without_prefixes(words);
    let Some(name) = words.first().and_then(get_literal_string) else {
        return Vec::new();
    };
    let args = &words[1..];
    let flags = LazyCell::new(|| command_flag_strings(words));
    let has = |flags_of: &[&str]| flags.iter().any(|flag| flags_of.contains(&flag.as_str()));
    let at_base = |name: &str, value| (base.clone(), base.clone(), name.to_string(), value);
    match name.as_str() {
        "run" => get_bats_run_variables(args)
            .into_iter()
            .map(|(name, value)| at_base(name, value))
            .collect(),
        "let" => args
            .iter()
            .flat_map(|t| let_param_to_literal(dialect, base, t))
            .collect(),
        name if declares_no_variable(name, &|flag| has(&[flag])) => Vec::new(),
        name if DECLARATION_COMMANDS.contains(&name) => {
            let has_an_array = name != "export" && has(&["a", "A"]);
            let def = if has_an_array {
                DefCtor::Arr
            } else {
                DefCtor::Str
            };
            let words = args.iter();
            words
                .filter_map(|word| {
                    let variable = declared_name(dialect, word)?;
                    let value = match &*word.inner {
                        InnerToken::T_Assignment { value, .. } => data_type_from(&def, value),
                        _ if text_with_gaps(word) == variable => {
                            apply_def(&def, DataSource::SourceDeclaration)
                        }
                        _ => apply_def(&def, DataSource::SourceFrom(vec![word.clone()])),
                    };
                    Some((base.clone(), word.clone(), variable, value))
                })
                .collect()
        }
        "set" => get_set_params(dialect, args)
            .map(|params| {
                let value = DataType::DataString(DataSource::SourceFrom(params.to_vec()));
                at_base("@", value)
            })
            .into_iter()
            .collect(),
        "test" => tested_names(args)
            .filter_map(|word| {
                let variable = get_variable_for_test_dash_v(dialect, word)?;
                let value = DataType::DataString(DataSource::SourceChecked);
                Some((base.clone(), word.clone(), variable, value))
            })
            .collect(),
        _ => filled_variables(dialect, words)
            .into_iter()
            .filter_map(|filled| {
                let word = filled.word.unwrap_or_else(|| base.clone());
                Some((base.clone(), word, filled.name?, filled.value))
            })
            .collect(),
    }
}

/// The variables that `export` and its like name, each with its word.
fn references_in(
    dialect: Dialect,
    words: &[Token],
) -> impl Iterator<Item = (Token, Token, String)> + '_ {
    words.iter().filter_map(move |word| {
        let name = declared_name(dialect, word)?;
        Some((word.clone(), word.clone(), name))
    })
}

/// Whether a declaration is about functions, or only shows what there is.
pub(crate) fn declares_no_variable(command: &str, has: &dyn Fn(&str) -> bool) -> bool {
    match command {
        "export" => has("f"),
        "readonly" => has("f") || has("p"),
        "declare" | "typeset" => has("F") || has("f") || has("p"),
        _ => false,
    }
}

/// Whether a declaration gives the values of its variables to other programs, or shows them.
pub(crate) fn passes_values_on(command: &str, has: &dyn Fn(&str) -> bool) -> bool {
    match command {
        "declare" | "typeset" => (has("x") || has("p")) && !(has("f") || has("F")),
        "export" => !has("f"),
        "local" => has("x"),
        _ => false,
    }
}

/// `getReferencedVariableCommand`.
pub(crate) fn get_referenced_variable_command(
    dialect: Dialect,
    base: &Token,
) -> Vec<(Token, Token, String)> {
    let words = match &*base.inner {
        InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => words,
        _ => return vec![],
    };
    let words = without_prefixes(words);
    let Some(x) = words.first().and_then(get_literal_string) else {
        return vec![];
    };
    let rest = &words[1..];
    let flags = LazyCell::new(|| command_flag_strings(words));
    let has = |f: &str| flags.iter().any(|s| s == f);

    match x.as_str() {
        name if passes_values_on(name, &has) => references_in(dialect, rest).collect(),
        "test" => tested_names(rest)
            .filter_map(|word| {
                let variable = get_variable_for_test_dash_v(dialect, word)?;
                Some((base.clone(), word.clone(), variable))
            })
            .collect(),
        "trap" => rest.first().map_or_else(Vec::new, |head| {
            get_variables_from_literal_token(dialect, head)
                .into_iter()
                .map(|v| (base.clone(), head.clone(), v))
                .collect()
        }),
        "alias" => rest
            .iter()
            .flat_map(|token| {
                get_variables_from_literal_token(dialect, token)
                    .into_iter()
                    .map(move |name| (base.clone(), token.clone(), name))
            })
            .collect(),
        _ => vec![],
    }
}

/// `getVariableForTestDashV`.
pub(crate) fn get_variable_for_test_dash_v(dialect: Dialect, t: &Token) -> Option<String> {
    let full = get_literal_string_ext(t, &|inner| match inner {
        InnerToken::T_Glob(s) => Some(s.clone()),
        _ => Some("\0".to_string()),
    })?;
    let str: String = full.chars().take_while(|c| *c != '[').collect();
    if is_variable_name(dialect, &str) {
        Some(str)
    } else {
        None
    }
}

/// The words of `test` that name a variable, as `test -v x` does.
fn tested_names(words: &[Token]) -> impl Iterator<Item = &Token> {
    let pairs = words.windows(2);
    pairs.filter_map(|pair| {
        let operator = get_literal_string(&pair[0])?;
        matches!(operator.as_str(), "-v" | "-R").then_some(&pair[1])
    })
}

/// The commands that make the variables that they name local to `t`.
pub(crate) fn commands_for_locals(dialect: Dialect, t: &Token) -> &'static [&'static str] {
    match &*t.inner {
        // ksh93 has no `local`, and a script that uses it means one.
        InnerToken::T_Function { keyword: false, .. }
            if dialect.has(Feature::TypesetIsGlobalInAPlainFunction) =>
        {
            &["local"]
        }
        InnerToken::T_Function { .. }
        | InnerToken::T_AnonymousFunction { .. }
        | InnerToken::T_BatsTest { .. } => &["local", "declare", "typeset", "nameref"],
        _ => &[],
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::get_variables_from_literal;
    use crate::shells::dialect::Dialect;

    #[test]
    fn prop_getVariablesFromLiteral1() {
        assert_eq!(
            get_variables_from_literal(Dialect::Bash, "$foo${bar//a/b}$BAZ"),
            ["foo", "bar", "BAZ"]
        );
    }
}
