//! Where a script sets and reads each variable, in the order of the lines
//! (`ShellCheck.AnalyzerLib.variableFlow`).
use crate::facts::command_effects::DefCtor;
use crate::facts::command_effects::data_type_from;
use crate::facts::command_effects::get_modified_variable_command;
use crate::facts::command_effects::get_referenced_variable_command;
use crate::facts::command_effects::get_variables_from_literal_token;
use crate::facts::commands::command_name_and_token;
use crate::facts::commands::get_all_flags;
use crate::facts::context::parent_of;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::facts::expansions::get_index_references;
use crate::facts::expansions::get_offset_references;
use crate::facts::last_commands::LastCommands;
use crate::facts::places::lead_type;
use crate::facts::words::is_closing_file_op;
use crate::facts::words::oversimplify_concat;
use crate::facts::words::word_parts;
use crate::idhash::IdMap;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_literal_string_ext;
use crate::script::names::is_variable_name;
use crate::script::tree::AssignmentMode;
use crate::script::tree::ConditionType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// Whether the shebang is `#!/bin/sh /etc/rc.common`.
fn is_run_by_rc_common(root: &Token) -> bool {
    let script = match &*root.inner {
        InnerToken::T_Annotation { token, .. } => token,
        _ => root,
    };
    let InnerToken::T_Script { shebang, .. } = &*script.inner else {
        return false;
    };
    matches!(&*shebang.inner, InnerToken::T_Literal(line)
        if line.split_whitespace().nth(1).is_some_and(|file| file == "/etc/rc.common"))
}

/// What sets or reads a variable without its name in the script.
#[derive(Clone, Copy)]
pub(crate) struct Hidden {
    /// Whether `/etc/rc.common` counts.
    by_rc_common: bool,
    /// Whether `eval`, a nameref, and what else gets the name as a text, count.
    pub(crate) by_name: bool,
}

impl Hidden {
    /// The names of `list` in a script that `/etc/rc.common` runs, and none in another.
    pub(crate) fn in_rc_common(
        self,
        root: &Token,
        list: &'static [&'static str],
    ) -> &'static [&'static str] {
        if self.by_rc_common && is_run_by_rc_common(root) {
            list
        } else {
            &[]
        }
    }
}

pub(crate) const ALL_HIDDEN: Hidden = Hidden {
    by_rc_common: true,
    by_name: true,
};

pub(crate) const HIDDEN_BY_RC_COMMON: Hidden = Hidden {
    by_rc_common: true,
    by_name: false,
};

pub(crate) const HIDDEN_BY_NAME: Hidden = Hidden {
    by_rc_common: false,
    by_name: true,
};

// Linear variable-flow model (`ShellCheck.AnalyzerLib`)

/// `data Scope = SubshellScope String | NoneScope`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// `SubshellScope`: a subshell, named by what created it.
    SubshellScope(String),
    /// A function body, executed in the caller's scope.
    FunctionScope,
    /// `NoneScope`.
    NoneScope,
}

/// `data DataType = DataString DataSource | DataArray DataSource`.
#[derive(Debug, Clone)]
pub enum DataType {
    /// `DataString`.
    DataString(DataSource),
    /// `DataArray`.
    DataArray(DataSource),
}

/// `data DataSource = ...`.
#[derive(Debug, Clone)]
pub enum DataSource {
    /// `SourceFrom`: the value comes from these tokens.
    SourceFrom(Vec<Token>),
    /// `SourceExternal`.
    SourceExternal,
    /// `SourceDeclaration`.
    SourceDeclaration,
    /// `SourceInteger`.
    SourceInteger,
    /// `SourceChecked`.
    SourceChecked,
}

/// `data StackData` — one event of the linear flow.
#[derive(Debug, Clone)]
pub enum StackData {
    /// `StackScope`: a scope opens.
    StackScope(Scope),
    /// `StackScopeEnd`: the innermost scope closes.
    StackScopeEnd,
    /// (base expression, specific position, var name, assigned values)
    Assignment(Token, Token, String, DataType),
    /// (base expression, specific position, var name)
    Reference(Token, Token, String),
}

/// `getAssociativeArrays`: the names that `declare`, `local` or `typeset` gets
/// with `-A`, also behind `builtin` and `command`.
pub(crate) fn get_associative_arrays(root: &Token) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    root.visit_preorder(&mut |t| {
        if !matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
            || !matches!(
                command_name_and_token(false, t).0.as_deref(),
                Some("declare" | "local" | "typeset")
            )
        {
            return;
        }
        let flags = get_all_flags(t);
        if !flags.iter().any(|(_, flag)| flag == "A") {
            return;
        }
        names.extend(flags.iter().filter(|(_, flag)| flag.is_empty()).filter_map(
            |(argument, _)| {
                get_literal_string_ext(argument, &|part| match part {
                    InnerToken::T_Assignment { var, .. } => Some(var.clone()),
                    _ => None,
                })
            },
        ));
    });
    names
}

// special variable data (ShellCheck.Data)

// getVariableFlow (`ShellCheck.AnalyzerLib.getVariableFlow`)

struct FlowCtx<'a> {
    parent_map: &'a IdMap<Id, Id>,
    id_map: &'a IdMap<Id, Token>,
    last_commands: &'a LastCommands,
    dialect: Dialect,
}

impl FlowCtx<'_> {
    fn parent(&self, t: &Token) -> Option<&Token> {
        parent_of(self.parent_map, self.id_map, t)
    }
}

pub(crate) fn get_variable_flow(
    parent_map: &IdMap<Id, Id>,
    id_map: &IdMap<Id, Token>,
    last_commands: &LastCommands,
    dialect: Dialect,
    root: &Token,
) -> Vec<StackData> {
    let ctx = FlowCtx {
        parent_map,
        id_map,
        last_commands,
        dialect,
    };
    let mut out = Vec::new();
    stack_analysis(&ctx, root, &mut out);
    out
}

/// Returns the references and assignments that `t` itself contributes to
/// [`get_variable_flow`], without the scopes around them. The flow of a
/// subtree consists of exactly these entries for each of its tokens.
pub(crate) fn token_variable_flow(
    parent_map: &IdMap<Id, Id>,
    id_map: &IdMap<Id, Token>,
    last_commands: &LastCommands,
    dialect: Dialect,
    t: &Token,
) -> Vec<StackData> {
    let ctx = FlowCtx {
        parent_map,
        id_map,
        last_commands,
        dialect,
    };
    let mut out: Vec<StackData> = get_referenced_variables(&ctx, t)
        .into_iter()
        .map(|(b, tok, name)| StackData::Reference(b, tok, name))
        .collect();
    push_modified(dialect, t, &mut out);
    out
}

fn assign_first(t: &Token) -> bool {
    matches!(
        &*t.inner,
        InnerToken::T_ForIn { .. } | InnerToken::T_SelectIn { .. } | InnerToken::T_BatsTest { .. }
    )
}

fn stack_analysis(ctx: &FlowCtx, root: &Token, out: &mut Vec<StackData>) {
    /// One step of `doStackAnalysis startScope endScope`. `Leave` carries the
    /// decision of its `Enter` to the matching `endScope`.
    enum Step<'a> {
        Enter(&'a Token),
        Leave {
            t: &'a Token,
            has_scope: bool,
            assign_first: bool,
        },
    }
    let mut pending = vec![Step::Enter(root)];
    let mut children = Vec::new();
    while let Some(step) = pending.pop() {
        match step {
            Step::Enter(t) => {
                // startScope
                let scope = lead_type(|| ctx.parent(t), ctx.last_commands, t);
                let has_scope = !matches!(scope, Scope::NoneScope);
                if has_scope {
                    out.push(StackData::StackScope(scope));
                }
                let af = assign_first(t);
                if af {
                    push_modified(ctx.dialect, t, out);
                }
                pending.push(Step::Leave {
                    t,
                    has_scope,
                    assign_first: af,
                });
                // recurse (doStackAnalysis)
                t.inner.for_each_child(|c| children.push(c));
                pending.extend(children.iter().rev().map(|c| Step::Enter(c)));
                children.clear();
            }
            Step::Leave {
                t,
                has_scope,
                assign_first,
            } => {
                // endScope
                for (b, tok, name) in get_referenced_variables(ctx, t) {
                    out.push(StackData::Reference(b, tok, name));
                }
                if !assign_first {
                    push_modified(ctx.dialect, t, out);
                }
                if has_scope {
                    out.push(StackData::StackScopeEnd);
                }
            }
        }
    }
}

fn push_modified(dialect: Dialect, t: &Token, out: &mut Vec<StackData>) {
    for (b, tok, name, dt) in get_modified_variables(dialect, t) {
        out.push(StackData::Assignment(b, tok, name, dt));
    }
}

// getModifiedVariables

/// `getVariableForTestDashV`.
fn get_variable_for_test_dash_v(dialect: Dialect, t: &Token) -> Option<String> {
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

fn mark_as_checked(
    dialect: Dialect,
    place: &Token,
    token: &Token,
) -> Vec<(Token, Token, String, DataType)> {
    let mut out = Vec::new();
    for part in word_parts(token) {
        if let InnerToken::T_DollarBraced { op, .. } = &*part.inner {
            let str = get_braced_reference(dialect, &oversimplify_concat(op));
            if is_variable_name(dialect, &str) {
                out.push((
                    place.clone(),
                    part.clone(),
                    str,
                    DataType::DataString(DataSource::SourceChecked),
                ));
            }
        }
    }
    out
}

fn get_modified_variables(dialect: Dialect, t: &Token) -> Vec<(Token, Token, String, DataType)> {
    use DataSource::SourceChecked;
    use DataSource::SourceExternal;
    use DataSource::SourceFrom;
    use DataSource::SourceInteger;
    use DataType::DataArray;
    use DataType::DataString;
    use InnerToken::T_Assignment;
    use InnerToken::T_BatsTest;
    use InnerToken::T_CoProc;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_FdRedirect;
    use InnerToken::T_ForIn;
    use InnerToken::T_SelectIn;
    use InnerToken::T_SimpleCommand;
    use InnerToken::TA_Assignment;
    use InnerToken::TA_Unary;
    use InnerToken::TC_Nullary;
    use InnerToken::TC_Unary;
    let own = |name: String, dt: DataType| (t.clone(), t.clone(), name, dt);
    match &*t.inner {
        T_SimpleCommand { assignments, words } if words.is_empty() => assignments
            .iter()
            .filter_map(|x| match &*x.inner {
                T_Assignment { var, value, .. } => Some((
                    x.clone(),
                    x.clone(),
                    var.clone(),
                    data_type_from(&DefCtor::Str, value),
                )),
                _ => None,
            })
            .collect(),
        T_SimpleCommand { words, .. } => get_modified_variable_command(dialect, t, words),

        TA_Unary { .. } | TA_Assignment { .. } => get_modified_arithmetic_variable(t),

        T_BatsTest { .. } => vec![
            own("lines".into(), DataArray(SourceExternal)),
            own("status".into(), DataString(SourceInteger)),
            own("output".into(), DataString(SourceExternal)),
            own("stderr".into(), DataString(SourceExternal)),
            own("stderr_lines".into(), DataArray(SourceExternal)),
        ],

        TC_Unary { op, token, .. } if op == "-v" => get_variable_for_test_dash_v(dialect, token)
            .map(|str| (t.clone(), token.clone(), str, DataString(SourceChecked)))
            .into_iter()
            .collect(),
        TC_Unary { op, token, .. } if op == "-n" || op == "-z" => {
            mark_as_checked(dialect, t, token)
        }
        TC_Nullary { token, .. } => mark_as_checked(dialect, t, token),

        T_DollarBraced { op, .. } => {
            let string = oversimplify_concat(op);
            let modifier = get_braced_modifier(dialect, &string);
            if modifier.starts_with('=') || modifier.starts_with(":=") {
                vec![own(
                    get_braced_reference(dialect, &string),
                    DataString(SourceFrom(vec![op.clone()])),
                )]
            } else {
                vec![]
            }
        }

        T_FdRedirect { fd, target } if fd.starts_with('{') => {
            if is_closing_file_op(target) {
                vec![]
            } else {
                let var: String = fd[1..].chars().take_while(|c| *c != '}').collect();
                vec![own(var, DataString(SourceInteger))]
            }
        }

        T_CoProc { name: None, .. } => vec![own("COPROC".into(), DataArray(SourceInteger))],
        T_CoProc {
            name: Some(token), ..
        } => get_literal_string(token)
            .map(|name| own(name, DataArray(SourceInteger)))
            .into_iter()
            .collect(),

        T_ForIn { var, items, .. } if items.is_empty() => {
            vec![own(var.clone(), DataString(SourceExternal))]
        }
        T_ForIn { var, items, .. } | T_SelectIn { var, items, .. } => {
            vec![own(var.clone(), DataString(SourceFrom(items.clone())))]
        }
        _ => vec![],
    }
}

/// The `TA_Unary` and `TA_Assignment` cases of `getModifiedVariables`.
fn get_modified_arithmetic_variable(t: &Token) -> Vec<(Token, Token, String, DataType)> {
    use InnerToken::TA_Assignment;
    use InnerToken::TA_Unary;
    use InnerToken::TA_Variable;
    match &*t.inner {
        TA_Unary { op, operand } if op.contains("++") || op.contains("--") => {
            match &*operand.inner {
                TA_Variable { name, .. } => vec![(
                    t.clone(),
                    operand.clone(),
                    name.clone(),
                    DataType::DataString(DataSource::SourceInteger),
                )],
                _ => vec![],
            }
        }
        TA_Assignment { op, lhs, rhs: _ } => {
            if crate::script::keywords::ARITHMETIC_ASSIGNMENT_OPS.contains(&op.as_str())
                && let TA_Variable { name, .. } = &*lhs.inner
            {
                return vec![(
                    t.clone(),
                    t.clone(),
                    name.clone(),
                    DataType::DataString(DataSource::SourceInteger),
                )];
            }
            vec![]
        }
        _ => vec![],
    }
}

// getReferencedVariables

fn is_arithmetic_assignment(ctx: &FlowCtx, t: &Token) -> bool {
    ctx.parent(t).is_some_and(|p| match &*p.inner {
        InnerToken::TA_Assignment { op, lhs, .. } if op == "=" => lhs == t,
        _ => false,
    })
}

fn get_if_reference(
    dialect: Dialect,
    context: &Token,
    token: &Token,
) -> Vec<(Token, Token, String)> {
    get_variable_for_test_dash_v(dialect, token)
        .map(|str| {
            (
                context.clone(),
                token.clone(),
                get_braced_reference(dialect, &str),
            )
        })
        .into_iter()
        .collect()
}

fn special_references(
    dialect: Dialect,
    name: &str,
    base: &Token,
    word: &Token,
) -> Vec<(Token, Token, String)> {
    if crate::shells::known_variables::PROMPT_VARIABLES.contains(&name) {
        get_variables_from_literal_token(dialect, word)
            .into_iter()
            .map(|x| (base.clone(), base.clone(), x))
            .collect()
    } else {
        vec![]
    }
}

fn get_referenced_variables(ctx: &FlowCtx, t: &Token) -> Vec<(Token, Token, String)> {
    use InnerToken::T_Assignment;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_FdRedirect;
    use InnerToken::TA_Variable;
    use InnerToken::TC_Binary;
    use InnerToken::TC_Unary;
    let dialect = ctx.dialect;
    match &*t.inner {
        T_DollarBraced { op, .. } => {
            let str = oversimplify_concat(op);
            let mut out = vec![(t.clone(), t.clone(), get_braced_reference(dialect, &str))];
            let l = op.clone();
            let mut idx = get_index_references(dialect, &str);
            idx.extend(get_offset_references(
                dialect,
                &get_braced_modifier(dialect, &str),
            ));
            for x in idx {
                out.push((l.clone(), l.clone(), x));
            }
            out
        }
        TA_Variable { name, .. } => {
            if is_arithmetic_assignment(ctx, t) {
                vec![]
            } else {
                vec![(t.clone(), t.clone(), name.clone())]
            }
        }
        T_Assignment {
            mode, var, value, ..
        } => {
            let mut out = Vec::new();
            if *mode == AssignmentMode::Append {
                out.push((t.clone(), t.clone(), var.clone()));
            }
            out.extend(special_references(dialect, var, t, value));
            out
        }
        TC_Unary { op, token, .. } if op == "-v" || op == "-R" => {
            get_if_reference(dialect, t, token)
        }
        TC_Binary {
            typ: ConditionType::DoubleBracket,
            op,
            lhs,
            rhs,
        } => {
            if crate::script::keywords::ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) {
                let mut out = get_if_reference(dialect, t, lhs);
                out.extend(get_if_reference(dialect, t, rhs));
                out
            } else {
                vec![]
            }
        }
        T_FdRedirect { fd, target } if fd.starts_with('{') => {
            if is_closing_file_op(target) {
                let var: String = fd[1..].chars().take_while(|c| *c != '}').collect();
                vec![(t.clone(), t.clone(), var)]
            } else {
                vec![]
            }
        }
        _ => get_referenced_variable_command(dialect, t),
    }
}

/// `isTrueAssignmentSource` from `ShellCheck.AnalyzerLib`.
pub(crate) const fn is_true_assignment_source(dt: &DataType) -> bool {
    !matches!(
        dt,
        DataType::DataString(DataSource::SourceChecked | DataSource::SourceDeclaration)
            | DataType::DataArray(DataSource::SourceChecked | DataSource::SourceDeclaration)
    )
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {

    #[test]
    fn bats_run_variable_flow() {
        use crate::facts::variables::DataSource;
        use crate::facts::variables::DataType;
        use crate::facts::variables::StackData;
        for (command, stderr) in [
            ("run true", false),
            ("run -1 --separate-stderr false", true),
            ("run ! --separate-stderr false", true),
            ("run -- --separate-stderr", false),
            ("run true --separate-stderr", false),
            ("run $opts --separate-stderr true", false),
        ] {
            let params = crate::test_support::params_for(command);
            let assignments: Vec<_> = params
                .variable_flow
                .iter()
                .filter_map(|event| {
                    if let StackData::Assignment(_, _, name, value) = event {
                        Some((name.as_str(), value))
                    } else {
                        None
                    }
                })
                .collect();
            assert_eq!(assignments.len(), if stderr { 5 } else { 3 }, "{command}");
            assert!(matches!(
                assignments[0],
                ("status", DataType::DataString(DataSource::SourceInteger))
            ));
            assert!(matches!(
                assignments[1],
                ("output", DataType::DataString(DataSource::SourceExternal))
            ));
            assert!(matches!(
                assignments[2],
                ("lines", DataType::DataArray(DataSource::SourceExternal))
            ));
            if stderr {
                assert!(matches!(
                    assignments[3],
                    ("stderr", DataType::DataString(DataSource::SourceExternal))
                ));
                assert!(matches!(
                    assignments[4],
                    (
                        "stderr_lines",
                        DataType::DataArray(DataSource::SourceExternal)
                    )
                ));
            }
        }
    }
}
