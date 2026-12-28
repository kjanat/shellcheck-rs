//! The variables that a command sets or reads, such as `x` in `read -r x`
//! (`ShellCheck.AnalyzerLib.getModifiedVariableCommand`).
use crate::facts::context::Parameters;
use crate::facts::context::path_iter;
use crate::facts::set_and_shopt::get_set_params;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::script::commands::command_flag_strings;
use crate::script::commands::get_bsd_opts as cfg_get_bsd_opts;
use crate::script::commands::get_command_name;
use crate::script::commands::get_generic_opts as cfg_get_generic_opts;
use crate::script::commands::get_gnu_opts as cfg_get_gnu_opts;
use crate::script::commands::has_flag;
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
use crate::shells::known_commands::FLAG_DEFINITIONS;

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

/// `getModifierParam def t`.
fn get_modifier_param(
    dialect: Dialect,
    def: &DefCtor,
    base: &Token,
    t: &Token,
) -> Vec<(Token, Token, String, DataType)> {
    match &*t.inner {
        InnerToken::T_Assignment { var, value, .. } => {
            vec![(
                base.clone(),
                t.clone(),
                var.clone(),
                data_type_from(def, value),
            )]
        }
        InnerToken::T_NormalWord(_) => {
            // `getModifierParam def t@T_NormalWord{}`: the *whole* literal has
            // to be a variable name. `declare foo=bar` is a T_Assignment by the
            // time it gets here, and a word that merely looks like one
            // (`declare a\=b`, `declare 'f=1'`) declares nothing.
            match get_literal_string(t) {
                Some(name) if is_variable_name(dialect, &name) => vec![(
                    base.clone(),
                    t.clone(),
                    name,
                    apply_def(def, DataSource::SourceDeclaration),
                )],
                _ => vec![],
            }
        }
        _ => vec![],
    }
}

fn get_modifier_param_string(
    dialect: Dialect,
    base: &Token,
    t: &Token,
) -> Vec<(Token, Token, String, DataType)> {
    get_modifier_param(dialect, &DefCtor::Str, base, t)
}

/// `getLiteralOfDataType`.
fn get_literal_of_data_type(
    base: &Token,
    t: &Token,
    d: DataType,
) -> Option<(Token, Token, String, DataType)> {
    let s = get_literal_string(t)?;
    if s.starts_with('-') {
        return None;
    }
    Some((base.clone(), t.clone(), s, d))
}

fn get_literal_c(base: &Token, t: &Token) -> Option<(Token, Token, String, DataType)> {
    get_literal_of_data_type(base, t, DataType::DataString(DataSource::SourceExternal))
}

fn get_literal_array_c(base: &Token, t: &Token) -> Option<(Token, Token, String, DataType)> {
    get_literal_of_data_type(base, t, DataType::DataArray(DataSource::SourceExternal))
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

fn get_flag_assigned_variable(
    base: &Token,
    flag_name: &str,
    source: DataSource,
    maybe_flags: Option<Vec<(String, (Token, Token))>>,
) -> Option<(Token, Token, String, DataType)> {
    let flags = maybe_flags?;
    let (_, (_flag, value)) = flags.iter().find(|(f, _)| f == flag_name)?;
    let variable_name = get_literal_string_ext(value, &|_| Some("!".to_string()))?;
    let base_name: String = variable_name.chars().take_while(|c| *c != '[').collect();
    let has_index = base_name.chars().count() != variable_name.chars().count();
    let dt = if has_index {
        DataType::DataArray(source)
    } else {
        DataType::DataString(source)
    };
    Some((base.clone(), value.clone(), base_name, dt))
}

fn get_mapfile_array(
    dialect: Dialect,
    base: &Token,
    rest: &[Token],
) -> Option<(Token, Token, String, DataType)> {
    let parse_args = || -> Option<(Token, Token, String, DataType)> {
        let args = cfg_get_gnu_opts("d:n:O:s:u:C:c:t", rest)?;
        let non_opts: Vec<&(String, (Token, Token))> =
            args.iter().filter(|(f, _)| f.is_empty()).collect();
        match non_opts.first() {
            None => Some((
                base.clone(),
                base.clone(),
                "MAPFILE".into(),
                DataType::DataArray(DataSource::SourceExternal),
            )),
            Some((_, (_, y))) => {
                let name = get_literal_string(y)?;
                if !is_variable_name(dialect, &name) {
                    return None;
                }
                Some((
                    base.clone(),
                    y.clone(),
                    name,
                    DataType::DataArray(DataSource::SourceExternal),
                ))
            }
        }
    };
    let fallback = || -> Option<(Token, Token, String, DataType)> {
        for tok in rest.iter().rev() {
            if let Some(name) = get_literal_string(tok)
                && is_variable_name(dialect, &name)
            {
                return Some((
                    base.clone(),
                    tok.clone(),
                    name,
                    DataType::DataArray(DataSource::SourceExternal),
                ));
            }
        }
        None
    };
    parse_args().or_else(fallback)
}

fn get_flag_variable(base: &Token, rest: &[Token]) -> Option<(Token, Token, String, DataType)> {
    if rest.len() >= 2 {
        let name = get_literal_string(&rest[0])?;
        Some((
            base.clone(),
            rest[0].clone(),
            format!("FLAGS_{name}"),
            DataType::DataString(DataSource::SourceExternal),
        ))
    } else {
        None
    }
}

/// The `x` of `T_NormalWord _ (T_Literal _ x:_)`: a word's leading literal.
fn leading_literal(word: &Token) -> Option<&str> {
    let InnerToken::T_NormalWord(parts) = &*word.inner else {
        return None;
    };
    match &*parts.first()?.inner {
        InnerToken::T_Literal(s) => Some(s),
        _ => None,
    }
}

/// `getPrintfVariable`.
fn get_printf_variable(base: &Token, rest: &[Token]) -> Option<(Token, Token, String, DataType)> {
    get_flag_assigned_variable(
        base,
        "v",
        DataSource::SourceFrom(rest.to_vec()),
        cfg_get_bsd_opts("v:", rest),
    )
}

/// `getCompgenArray`: compgen -V arr stores the completions in the array arr
/// rather than printing them.
fn get_compgen_array(
    dialect: Dialect,
    base: &Token,
    rest: &[Token],
) -> Option<(Token, Token, String, DataType)> {
    let flags = cfg_get_generic_opts(rest);
    let (_, (_, value)) = flags.iter().find(|(f, _)| f == "V")?;
    let name = get_literal_string(value)?;
    if !crate::script::names::is_variable_name(dialect, &name) {
        return None;
    }
    Some((
        base.clone(),
        value.clone(),
        name,
        DataType::DataArray(DataSource::SourceExternal),
    ))
}

/// `getWaitVariable`.
fn get_wait_variable(base: &Token, rest: &[Token]) -> Option<(Token, Token, String, DataType)> {
    get_flag_assigned_variable(
        base,
        "p",
        DataSource::SourceInteger,
        Some(cfg_get_generic_opts(rest)),
    )
}

/// `forDeclare`, with its `declaredVars`.
fn for_declare(
    dialect: Dialect,
    base: &Token,
    rest: &[Token],
    has: &dyn Fn(&str) -> bool,
) -> Vec<(Token, Token, String, DataType)> {
    if has("F") || has("f") || has("p") {
        return vec![];
    }
    let def = if has("a") || has("A") {
        DefCtor::Arr
    } else {
        DefCtor::Str
    };
    rest.iter()
        .flat_map(|t| get_modifier_param(dialect, &def, base, t))
        .collect()
}

/// The `"read"` case of `getModifiedVariableCommand`.
fn get_read_variables(base: &Token, rest: &[Token]) -> Vec<(Token, Token, String, DataType)> {
    let fallback = || -> Vec<(Token, Token, String, DataType)> {
        let mut v = Vec::new();
        for tok in rest.iter().rev() {
            match get_literal_c(base, tok) {
                Some(a) => v.push(a),
                None => break,
            }
        }
        v
    };
    let Some(parsed) = cfg_get_gnu_opts("sreu:n:N:i:p:a:t:", rest) else {
        return fallback();
    };
    match parsed.iter().find(|(f, _)| f == "a") {
        // Haskell: `Just (_, var) -> (:[]) <$> getLiteralArray var`
        // inside `fromMaybe fallback $ do ...`. When getLiteralArray
        // is Nothing (non-literal, or `-`-prefixed such as the
        // bundled `-ar` in `read -ar foo`), the whole `do` is Nothing
        // and control falls back to the trailing-literal run.
        Some((_, (_, var))) => get_literal_array_c(base, var).map_or_else(fallback, |a| vec![a]),
        None => parsed
            .iter()
            .filter(|(f, _)| f.is_empty())
            .filter_map(|(_, (_, v))| get_literal_c(base, v))
            .collect(),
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

/// `getModifiedVariableCommand` — `base` is the `T_SimpleCommand`, `words[0]` its name.
pub(crate) fn get_modified_variable_command(
    dialect: Dialect,
    base: &Token,
    mut words: &[Token],
) -> Vec<(Token, Token, String, DataType)> {
    // first word's leading literal is the command name x; `builtin cmd ..`
    // is `cmd ..`, however many times it is repeated.
    let x = loop {
        let Some(x) = words.first().and_then(leading_literal) else {
            return vec![];
        };
        if x != "builtin" {
            break x;
        }
        words = &words[1..];
    };
    let rest = &words[1..];
    let flags = command_flag_strings(words);
    let has = |f: &str| flags.iter().any(|s| s == f);

    let result: Vec<(Token, Token, String, DataType)> = match x {
        "read" => get_read_variables(base, rest),
        "run" => get_bats_run_variables(rest)
            .into_iter()
            .map(|(name, value)| (base.clone(), base.clone(), name.to_string(), value))
            .collect(),
        "getopts" => {
            if rest.len() >= 2 {
                get_literal_c(base, &rest[1]).into_iter().collect()
            } else {
                vec![]
            }
        }
        "let" => rest
            .iter()
            .flat_map(|t| let_param_to_literal(dialect, base, t))
            .collect(),
        "export" => {
            if has("f") {
                vec![]
            } else {
                rest.iter()
                    .flat_map(|t| get_modifier_param_string(dialect, base, t))
                    .collect()
            }
        }
        "declare" | "typeset" => for_declare(dialect, base, rest, &has),
        "local" => rest
            .iter()
            .flat_map(|t| get_modifier_param_string(dialect, base, t))
            .collect(),
        "readonly" => {
            if has("f") || has("p") {
                vec![]
            } else {
                rest.iter()
                    .flat_map(|t| get_modifier_param_string(dialect, base, t))
                    .collect()
            }
        }
        "set" => get_set_params(dialect, rest)
            .map(|params| {
                (
                    base.clone(),
                    base.clone(),
                    "@".into(),
                    DataType::DataString(DataSource::SourceFrom(params.to_vec())),
                )
            })
            .into_iter()
            .collect(),
        "printf" => get_printf_variable(base, rest).into_iter().collect(),
        "wait" => get_wait_variable(base, rest).into_iter().collect(),
        "mapfile" | "readarray" => get_mapfile_array(dialect, base, rest).into_iter().collect(),
        "compgen" => get_compgen_array(dialect, base, rest).into_iter().collect(),
        name if FLAG_DEFINITIONS.contains(&name) => {
            get_flag_variable(base, rest).into_iter().collect()
        }
        _ => vec![],
    };
    result
        .into_iter()
        .filter(|(_, _, s, _)| !s.starts_with('-'))
        .collect()
}

fn get_reference(t: &Token) -> Vec<(Token, Token, String)> {
    match &*t.inner {
        InnerToken::T_Assignment { var, .. } => vec![(t.clone(), t.clone(), var.clone())],
        InnerToken::T_NormalWord(parts) => {
            // `T_NormalWord [T_Literal name]` where not "-"-prefixed.
            if parts.len() == 1
                && let InnerToken::T_Literal(name) = &*parts[0].inner
                && !name.starts_with('-')
            {
                return vec![(t.clone(), t.clone(), name.clone())];
            }
            vec![]
        }
        _ => vec![],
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
    let Some(x) = words.first().and_then(leading_literal) else {
        return vec![];
    };
    let rest = &words[1..];
    let flags = command_flag_strings(words);
    let has = |f: &str| flags.iter().any(|s| s == f);

    match x {
        "declare" | "typeset" => {
            if (has("x") || has("p")) && !(has("f") || has("F")) {
                rest.iter().flat_map(get_reference).collect()
            } else {
                vec![]
            }
        }
        "export" => {
            if has("f") {
                vec![]
            } else {
                rest.iter().flat_map(get_reference).collect()
            }
        }
        "local" => {
            if has("x") {
                rest.iter().flat_map(get_reference).collect()
            } else {
                vec![]
            }
        }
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
        | InnerToken::T_BatsTest { .. } => &["local", "declare", "typeset"],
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
