//! Variable and array checks from `ShellCheck.Analytics`.
use super::common::surround_with;
use crate::analyzer_lib::DataSource;
use crate::analyzer_lib::DataType;
use crate::analyzer_lib::Out;
use crate::analyzer_lib::Parameters;
use crate::analyzer_lib::Scope;
use crate::analyzer_lib::StackData;
use crate::analyzer_lib::declares_global;
use crate::analyzer_lib::err;
use crate::analyzer_lib::get_associative_arrays;
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::get_path;
use crate::analyzer_lib::has_flag;
use crate::analyzer_lib::info;
use crate::analyzer_lib::is_option_set;
use crate::analyzer_lib::is_true_assignment_source;
use crate::analyzer_lib::lead_type;
use crate::analyzer_lib::makes_local;
use crate::analyzer_lib::path_iter;
use crate::analyzer_lib::style;
use crate::analyzer_lib::warn;
use crate::analyzer_lib::warn_with_fix;
use crate::analyzer_lib::word_parts;
use crate::ast::AssignmentMode;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib;
use crate::ast_lib::get_word_parts;
use crate::ast_lib::is_command_substitution;
use crate::ast_lib::is_literal;
use crate::ast_lib::oversimplify;
use crate::cfg;
use crate::dialect::Dialect;
use crate::interface::Fix;
use crate::interface::Shell;
use crate::regex_lib::mk_regex;
use std::cell::LazyCell;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(super) fn check_subshell_assignment(params: &Parameters, _root: &Token, out: &mut Out) {
    enum SubshellCheckScope {
        Subshell(String),
        Function(HashMap<String, VarState>),
    }
    let mut scopes = vec![(SubshellCheckScope::Subshell("oops".to_string()), Vec::new())];
    let mut dead: HashMap<String, VarState> = HashMap::new();

    for sd in &params.variable_flow {
        match sd {
            StackData::Assignment(_base, place, name, dt) => {
                if is_true_assignment_source(dt) {
                    if let Some(top) = scopes.last_mut() {
                        top.1.push((place.clone(), name.clone()));
                    }
                    dead.insert(name.clone(), VarState::Alive);
                }
            }
            StackData::Reference(_base, read_token, name) => {
                let assigned_here = matches!(&*read_token.inner,
                    InnerToken::T_Assignment { mode: AssignmentMode::Assign, var, .. } if var == name);
                if !subshell_should_ignore(name)
                    && !assigned_here
                    && let Some(VarState::Dead(write_token, reason)) = dead.get(name).cloned()
                {
                    info(
                        out,
                        write_token.id(),
                        2030,
                        &format!(
                            "Modification of {name} is local (to subshell caused by {reason})."
                        ),
                    );
                    info(
                        out,
                        read_token.id(),
                        2031,
                        &format!("{name} was modified in a subshell. That change might be lost."),
                    );
                }
            }
            StackData::StackScope(Scope::SubshellScope(reason)) => {
                scopes.push((SubshellCheckScope::Subshell(reason.clone()), Vec::new()));
            }
            StackData::StackScope(Scope::FunctionScope) => {
                scopes.push((
                    SubshellCheckScope::Function(std::mem::take(&mut dead)),
                    Vec::new(),
                ));
            }
            StackData::StackScope(Scope::NoneScope) => {}
            StackData::StackScopeEnd => {
                // The Haskell scope is built by prepending (`x:scope`) and
                // folded from its head, so the *first* assignment is inserted
                // last and is the one the map keeps: `for((i=0;;i++))` names
                // the `i=0`, not the `i++`.
                if let Some((kind, scope)) = scopes.pop() {
                    match kind {
                        SubshellCheckScope::Subshell(reason) => {
                            for (token, var) in scope.into_iter().rev() {
                                dead.insert(var, VarState::Dead(token, reason.clone()));
                            }
                        }
                        SubshellCheckScope::Function(outer) => {
                            for (name, state) in outer {
                                dead.entry(name).or_insert(state);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The arrays of bash whose first element is the function or the file that runs now.
const CALL_STACK: [&str; 2] = ["BASH_SOURCE", "FUNCNAME"];

pub(super) fn check_array_without_index(params: &Parameters, _root: &Token, out: &mut Out) {
    arrays_without_index_where(params, out, true, |is_of_the_call_stack| {
        !is_of_the_call_stack
    });
}

/// The SC2128 that [`check_array_without_index`] withholds.
pub(super) fn withheld_arrays_without_index(params: &Parameters, out: &mut Out) {
    arrays_without_index_where(params, out, false, |is_of_the_call_stack| {
        is_of_the_call_stack
    });
}

/// The warnings of [`check_array_without_index`] where an array of a function or a subshell is one
/// in the rest of the script too, as it is for upstream.
pub(super) fn arrays_without_scopes(params: &Parameters, out: &mut Out) {
    arrays_without_index_where(params, out, false, |is_of_the_call_stack| {
        !is_of_the_call_stack
    });
}

/// The variables that hold an array, and whether the script made it itself.
struct Arrays<'a> {
    own: HashMap<&'a str, bool>,
    scopes: Vec<ArrayScope<'a>>,
}

struct Change<'a> {
    name: &'a str,
    was: Option<bool>,
    /// The scope with the local variable that hides this one.
    hidden_by: Option<usize>,
}

struct ArrayScope<'a> {
    is_function: bool,
    /// The local variables, and what the ones are that they hide.
    locals: HashMap<&'a str, Option<bool>>,
    /// What changes back at the end of a subshell, oldest first.
    before: Vec<Change<'a>>,
}

impl<'a> Arrays<'a> {
    fn enter(&mut self, scope: &Scope) {
        self.scopes.push(ArrayScope {
            is_function: matches!(scope, Scope::FunctionScope),
            locals: HashMap::new(),
            before: Vec::new(),
        });
    }

    fn leave(&mut self) {
        let Some(scope) = self.scopes.pop() else {
            return;
        };
        if scope.is_function {
            for (name, hidden) in scope.locals {
                self.put(name, hidden);
            }
        } else {
            for change in scope.before.into_iter().rev() {
                match change.hidden_by {
                    Some(index) => {
                        self.scopes[index].locals.insert(change.name, change.was);
                    }
                    None => {
                        self.put(change.name, change.was);
                    }
                }
            }
        }
    }

    fn put(&mut self, name: &'a str, own: Option<bool>) -> Option<bool> {
        match own {
            Some(own) => self.own.insert(name, own),
            None => self.own.remove(name),
        }
    }

    fn set(&mut self, name: &'a str, own: Option<bool>) {
        let was = self.put(name, own);
        // A function changes the variables of the script, unless they are its own.
        let ends_with =
            |scope: &&mut ArrayScope| !scope.is_function || scope.locals.contains_key(name);
        if let Some(scope) = self.scopes.iter_mut().rev().find(ends_with)
            && !scope.is_function
        {
            scope.before.push(Change {
                name,
                was,
                hidden_by: None,
            });
        }
    }

    /// The scope that hides the variable of the script behind a local one.
    fn hiding(&self, name: &str) -> Option<usize> {
        let hides = |scope: &ArrayScope| scope.locals.contains_key(name);
        self.scopes.iter().position(hides)
    }

    /// Whether the variable of the script is an array, also behind a local one.
    fn is_global_array(&self, name: &str) -> bool {
        let hidden = self
            .hiding(name)
            .map(|index| self.scopes[index].locals[name]);
        hidden.map_or_else(|| self.own.contains_key(name), |own| own.is_some())
    }

    /// `declare -g` in a function changes the variable of the script, also behind a local one.
    fn set_global(&mut self, name: &'a str, own: Option<bool>) {
        let Some(index) = self.hiding(name) else {
            return self.set(name, own);
        };
        let was = self.scopes[index].locals.insert(name, own).flatten();
        let is_subshell = |(_, scope): &(usize, &mut ArrayScope)| !scope.is_function;
        let mut scopes = self.scopes.iter_mut().enumerate().rev();
        // What a subshell with the local variable itself hides is gone with it.
        if let Some((subshell, scope)) = scopes.find(is_subshell)
            && subshell != index
        {
            scope.before.push(Change {
                name,
                was,
                hidden_by: (subshell > index).then_some(index),
            });
        }
    }

    /// A local variable is a new one, unless the function has it already or it `inherits` the value
    /// of the other.
    fn declare_local(&mut self, name: &'a str, inherits: bool) {
        let function = self.scopes.iter().rposition(|scope| scope.is_function);
        let is_known = |scope: &ArrayScope| scope.locals.contains_key(name);
        if self.scopes[function.unwrap_or(0)..].iter().any(is_known) {
            return;
        }
        if let Some(scope) = self.scopes.last_mut() {
            let hidden = self.own.get(name).copied();
            scope.locals.insert(name, hidden);
            self.set(name, hidden.filter(|_| inherits));
        }
    }
}

/// Whether the script runs `shopt -s localvar_inherit`. The option of a subshell ends with it.
fn locals_inherit(params: &Parameters) -> bool {
    let mut found = false;
    params.root.visit_preorder(&mut |t| {
        found |= get_command_name(t).as_deref() == Some("shopt")
            && is_option_set("localvar_inherit", None, t)
            && !path_iter(params, t).any(|t| {
                let scope = lead_type(|| params.parent(t), params.has_lastpipe(), t);
                matches!(scope, Scope::SubshellScope(_))
            });
    });
    found
}

fn arrays_without_index_where(
    params: &Parameters,
    out: &mut Out,
    has_scopes: bool,
    is_reported: impl Fn(bool) -> bool,
) {
    // doVariableFlowAnalysis readF writeF defaultSet (variableFlow params)
    let mut arrays = Arrays {
        own: HashMap::new(),
        scopes: Vec::new(),
    };
    if params.shell == Shell::Bash {
        arrays
            .own
            .extend(ARRAY_VARIABLES.iter().map(|name| (*name, false)));
    }

    let locals_inherit = LazyCell::new(|| locals_inherit(params));

    for sd in &params.variable_flow {
        match sd {
            StackData::Reference(_base, place, _name) => {
                // readF _ (T_DollarBraced id _ token) _
                if let InnerToken::T_DollarBraced { op, .. } = &*place.inner
                    && let Some(name) = ast_lib::get_literal_string(op)
                    && let Some(&own) = arrays.own.get(name.as_str())
                    // An array that the script makes itself is none of these, whatever its name is.
                    && is_reported(CALL_STACK.contains(&name.as_str()) && !own)
                {
                    warn(
                        out,
                        place.id(),
                        2128,
                        "Expanding an array without an index only gives the first element.",
                    );
                }
            }
            StackData::Assignment(base, place, name, dt) => {
                let is_local = has_scopes && makes_local(params, base);
                if is_local {
                    let inherits = has_flag(base, "I") || *locals_inherit;
                    arrays.declare_local(name, inherits);
                }
                let has_type = is_local && ["a", "A"].iter().any(|flag| has_flag(base, flag));
                let is_global = has_scopes && declares_global(base);
                let is_array = if is_global {
                    arrays.is_global_array(name)
                } else {
                    arrays.own.contains_key(name.as_str())
                };
                let mut set = |own| {
                    if is_global {
                        arrays.set_global(name, own);
                    } else {
                        arrays.set(name, own);
                    }
                };
                match dt {
                    // writeF _ (T_Assignment id mode name [] _) _ (DataString _)
                    DataType::DataString(_)
                        if matches!(&*place.inner,
                            InnerToken::T_Assignment { indices, .. } if indices.is_empty()) =>
                    {
                        if is_array && let InnerToken::T_Assignment { mode, .. } = &*place.inner {
                            match mode {
                                AssignmentMode::Assign => warn(
                                    out,
                                    place.id(),
                                    2178,
                                    "Variable was used as an array but is now assigned a string.",
                                ),
                                AssignmentMode::Append => warn(
                                    out,
                                    place.id(),
                                    2179,
                                    "Use array+=(\"item\") to append items to an array.",
                                ),
                            }
                        }
                        // No state change.
                    }
                    // writeF _ t name (DataArray _)
                    DataType::DataArray(_) => set(Some(true)),
                    // A local name without a value stays what it is.
                    DataType::DataString(_)
                        if is_local
                            && !matches!(&*place.inner, InnerToken::T_Assignment { .. }) => {}
                    // writeF _ expr name _
                    DataType::DataString(_) => set(is_indexed(place).then_some(true)),
                }
                if has_type {
                    arrays.set(name, Some(true));
                }
            }
            StackData::StackScope(scope) if has_scopes => arrays.enter(scope),
            StackData::StackScopeEnd if has_scopes => arrays.leave(),
            _ => {}
        }
    }
}

pub(super) fn check_array_assignment_indices(params: &Parameters, root: &Token, out: &mut Out) {
    let assocs = get_associative_arrays(root);
    root.visit_preorder(&mut |t| {
        if let InnerToken::T_Assignment {
            var,
            indices,
            value,
            ..
        } = &*t.inner
            && indices.is_empty()
            && let InnerToken::T_Array(list) = &*value.inner
        {
            let is_assoc = assocs.contains(var);
            for el in list {
                caai_check_element(params, is_assoc, el, out);
            }
        }
    });
}

pub(super) fn check_array_value_used_as_index(params: &Parameters, _root: &Token, out: &mut Out) {
    // State: name -> (loop token, Vec<(loopWord, arrayName)>).
    let mut var_map: HashMap<String, (Token, Vec<(Token, String)>)> = HashMap::new();
    for sd in &params.variable_flow {
        match sd {
            StackData::Assignment(base, _token, name, dt) => {
                let is_for_from = matches!(&*base.inner, InnerToken::T_ForIn { .. })
                    && matches!(dt, DataType::DataString(DataSource::SourceFrom(_)));
                if is_for_from {
                    if let DataType::DataString(DataSource::SourceFrom(words)) = dt {
                        let arrays: Vec<(Token, String)> = words
                            .iter()
                            .filter_map(|x| {
                                avi_get_array_name(params.dialect, x).map(|n| (x.clone(), n))
                            })
                            .collect();
                        var_map.insert(name.clone(), (base.clone(), arrays));
                    }
                } else {
                    var_map.remove(name);
                }
            }
            StackData::Reference(_base, token, name) => {
                if let Some((loop_tok, arrays)) = var_map.get(name)
                    && let Some((array_ref, array_name)) =
                        avi_get_array_if_used_as_index(params, name, token)
                    && let Some((loop_word, _)) = arrays.iter().find(|(_, n)| *n == array_name)
                {
                    let loop_id = loop_tok.id();
                    let in_loop = get_path(params, token).iter().any(|x| x.id() == loop_id);
                    if in_loop {
                        warn(
                            out,
                            loop_word.id(),
                            2302,
                            "This loops over values. To loop over keys, use \"${!array[@]}\".",
                        );
                        warn(
                            out,
                            array_ref.id(),
                            2303,
                            &format!(
                                "{} is an array value, not a key. Use directly or loop over keys instead.",
                                ast_lib::e4m(name)
                            ),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn check_commarrays(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Array(l) = &*t.inner
        && l.iter().any(|e| commarray_literal(e).contains(','))
    {
        warn(
            out,
            t.id(),
            2054,
            "Use spaces, not commas, to separate array elements.",
        );
    }
}

pub(super) fn check_bad_parameter_substitution(params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBraced { op, .. } = &*t.inner
        && let InnerToken::T_NormalWord(contents) = &*op.inner
        && let Some(first) = contents.first()
    {
        if bps_is_indirection(params.dialect, contents) {
            err(
                out,
                t.id(),
                2082,
                "To expand via indirection, use arrays, ${!name} or (for sh only) eval.",
            );
        } else {
            bps_check_first(params.dialect, first, out);
        }
    }
}

pub(super) fn check_dollar_brackets(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_DollarBracket(_) = &*t.inner {
        style(out, t.id(), 2007, "Use $((..)) instead of deprecated $[..]");
    }
}

/// `checkPrefixAssignmentReference`, as one walk over the whole tree. A
/// stack holds the open commands with words, and its top is the nearest one
/// around each `${..}`. Upstream climbs the parent map from every expansion
/// instead.
pub(super) fn check_prefix_assignment_reference(params: &Parameters, root: &Token, out: &mut Out) {
    // `path` holds the open tokens from the root down. `commands` holds the
    // positions in `path` of the commands with words.
    let open = std::cell::RefCell::new((Vec::<&Token>::new(), Vec::<usize>::new()));
    root.visit_stack(
        &mut |t| {
            let (path, commands) = &mut *open.borrow_mut();
            // Stop at the nearest command with words, even if it has no prefix
            // assignments.
            if let InnerToken::T_DollarBraced { op, .. } = &*t.inner
                && let Some(&at) = commands.last()
                && let InnerToken::T_SimpleCommand { assignments, .. } = &*path[at].inner
                && !assignments.is_empty()
            {
                let name =
                    cfg::get_braced_reference(params.dialect, &ast_lib::oversimplify_concat(op));
                // Upstream asks whether an assignment lies on the path from the
                // expansion to the root. Only the child of the command that the
                // walk came down through can lie on that path.
                let under = path.get(at + 1).map_or_else(|| t.id(), |c| c.id());
                for v in assignments {
                    par_check_var(v, &name, under, t.id(), out);
                }
            }
            if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
                && !words.is_empty()
            {
                commands.push(path.len());
            }
            path.push(t);
        },
        &mut |_| {
            let (path, commands) = &mut *open.borrow_mut();
            path.pop();
            if commands.last() == Some(&path.len()) {
                commands.pop();
            }
        },
    );
}

pub(super) fn check_overriding_path(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return;
    };
    if !words.is_empty() {
        return;
    }
    for var in assignments {
        let InnerToken::T_Assignment {
            mode,
            var: name,
            indices,
            value,
        } = &*var.inner
        else {
            continue;
        };
        if *mode != AssignmentMode::Assign || name != "PATH" || !indices.is_empty() {
            continue;
        }
        let string = oversimplify(value).concat();
        if ["/bin", "/sbin"].iter().any(|s| string.contains(s)) {
            continue;
        }
        let notify = |out: &mut Out| {
            warn(
                out,
                var.id(),
                2123,
                "PATH is the shell search path. Use another name.",
            );
        };
        if string.contains('/') && !string.contains(':') {
            notify(out);
        }
        if is_literal(value) && !string.contains(':') && !string.contains('/') {
            notify(out);
        }
    }
}

pub(super) fn check_suspicious_ifs(params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_Assignment {
        var,
        indices,
        value,
        ..
    } = &*t.inner
    else {
        return;
    };
    if var != "IFS" || !indices.is_empty() {
        return;
    }
    let Some(v) = ast_lib::get_literal_string(value) else {
        return;
    };
    let has_dollar_single = params.shell == Shell::Bash || params.shell == Shell::Ksh;
    let n = if has_dollar_single {
        "$'\\n'"
    } else {
        "'<literal linefeed here>'"
    };
    let tab = if has_dollar_single {
        "$'\\t'"
    } else {
        "\"$(printf '\\t')\""
    };
    let suggest = |out: &mut Out, r: &str| {
        warn(
            out,
            value.id(),
            2141,
            &format!("This backslash is literal. Did you mean IFS={r} ?"),
        );
    };
    let suggest2 = |out: &mut Out, desc: &str| {
        warn(
            out,
            value.id(),
            2141,
            &format!(
                "This IFS value contains {desc}. For tabs/linefeeds/escapes, use $'..', literal, or printf."
            ),
        );
    };
    match v.as_str() {
        "\\n" => suggest(out, n),
        "\\t" => suggest(out, tab),
        x if x.contains('\\') => suggest2(out, "a literal backslash"),
        x if x.contains('n') => suggest2(out, "the literal letter 'n'"),
        x if x.contains('t') => suggest2(out, "the literal letter 't'"),
        _ => {}
    }
}

pub(super) fn check_assign_to_self(_params: &Parameters, t: &Token, out: &mut Out) {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return;
    };
    if !words.is_empty() {
        return;
    }
    for var in assignments {
        let InnerToken::T_Assignment {
            mode,
            var: name,
            indices,
            value,
        } = &*var.inner
        else {
            continue;
        };
        if *mode != AssignmentMode::Assign || !indices.is_empty() {
            continue;
        }
        let parts = get_word_parts(value);
        if parts.len() == 1
            && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
            && ast_lib::get_literal_string(op).as_deref() == Some(name.as_str())
        {
            info(
                out,
                var.id(),
                2269,
                "This variable is assigned to itself, so the assignment does nothing.",
            );
        }
    }
}

pub(super) fn check_ps1_assignments(_params: &Parameters, t: &Token, out: &mut Out) {
    if let InnerToken::T_Assignment { var, value, .. } = &*t.inner
        && var == "PS1"
    {
        let contents = oversimplify(value).concat();
        if contains_unescaped(&contents) {
            info(
                out,
                value.id(),
                2025,
                "Make sure all escape sequences are enclosed in \\[..\\] to prevent line wrapping issues",
            );
        }
    }
}

fn enclosed_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| mk_regex(r"\\\[.*\\\]"))
}

fn escape_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| mk_regex("\\\\x1[Bb]|\\\\e|\x1b|\\\\033"))
}

fn contains_unescaped(s: &str) -> bool {
    let unenclosed = enclosed_regex().replace_all(s, "");
    escape_regex().is_match(&unenclosed)
}

fn subshell_should_ignore(name: &str) -> bool {
    matches!(name, "@" | "*" | "_" | "IFS")
}

/// `data VariableState = Dead Token String | Alive`.
#[derive(Clone)]
enum VarState {
    Alive,
    /// `Dead writeToken reason`
    Dead(Token, String),
}

const ARRAY_VARIABLES: &[&str] = &[
    "BASH_ALIASES",
    "BASH_ARGC",
    "BASH_ARGV",
    "BASH_CMDS",
    "BASH_LINENO",
    "BASH_REMATCH",
    "BASH_SOURCE",
    "BASH_VERSINFO",
    "COMP_WORDS",
    "COPROC",
    "DIRSTACK",
    "FUNCNAME",
    "GROUPS",
    "MAPFILE",
    "PIPESTATUS",
    "COMPREPLY",
];

/// `isIndexed (T_Assignment _ _ _ (_:_) _) = True`.
fn is_indexed(expr: &Token) -> bool {
    matches!(&*expr.inner, InnerToken::T_Assignment { indices, .. } if !indices.is_empty())
}

fn commarray_literal(t: &Token) -> String {
    use InnerToken::T_IndexedElement;
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    let mut out = String::new();
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_IndexedElement { value, .. } => pending.push(value),
            T_NormalWord(l) => pending.extend(l.iter().rev()),
            T_Literal(s) => out.push_str(s),
            _ => {}
        }
    }
    out
}

fn bps_is_indirection_part(dialect: Dialect, t: &Token) -> Option<bool> {
    match &*t.inner {
        InnerToken::T_DollarExpansion(_)
        | InnerToken::T_Backticked(_)
        | InnerToken::T_DollarBraced { .. }
        | InnerToken::T_DollarArithmetic(_) => Some(true),
        InnerToken::T_Literal(s) => {
            if s.chars().all(|c| cfg::is_variable_char(dialect, c)) {
                None
            } else {
                Some(false)
            }
        }
        _ => Some(false),
    }
}

fn bps_is_indirection(dialect: Dialect, vars: &[Token]) -> bool {
    let list: Vec<bool> = vars
        .iter()
        .filter_map(|part| bps_is_indirection_part(dialect, part))
        .collect();
    !list.is_empty() && list.iter().all(|&b| b)
}

fn bps_is_variable(dialect: Dialect, str: &str) -> bool {
    let chars: Vec<char> = str.chars().collect();
    if chars.len() == 1 {
        let c = chars[0];
        cfg::is_variable_start_char(dialect, c)
            || cfg::is_special_variable_char(c)
            || c.is_ascii_digit()
    } else {
        cfg::is_variable_name(dialect, str)
    }
}

fn bps_name(t: &Token) -> &'static str {
    match &*t.inner {
        InnerToken::T_SingleQuoted(_) | InnerToken::T_DoubleQuoted(_) => "quotes",
        _ => "syntax",
    }
}

fn bps_check_first(dialect: Dialect, first: &Token, out: &mut Out) {
    match &*first.inner {
        // One without text comes from a line continuation.
        InnerToken::T_Literal(s) if !s.is_empty() => {
            if let Some(c) = s.chars().next()
                && !(cfg::is_variable_char(dialect, c) || cfg::is_special_variable_char(c))
            {
                err(
                    out,
                    first.id(),
                    2296,
                    &format!(
                        "Parameter expansions can't start with {}. Double check syntax.",
                        ast_lib::e4m(&c.to_string())
                    ),
                );
            }
        }
        InnerToken::T_ParamSubSpecialChar(_) => {}
        InnerToken::T_DoubleQuoted(list)
            if list.len() == 1
                && matches!(&*list[0].inner, InnerToken::T_Literal(s) if bps_is_variable(dialect, s)) =>
        {
            err(
                out,
                first.id(),
                2297,
                "Double quotes must be outside ${}: ${\"invalid\"} vs \"${valid}\".",
            );
        }
        InnerToken::T_DollarBraced { braced, .. }
            if cfg::is_unmodified_parameter_expansion(dialect, first) =>
        {
            let msg = if *braced {
                "${${x}} is invalid. For expansion, use ${x}. For indirection, use arrays, ${!x} or (for sh) eval."
            } else {
                "${$x} is invalid. For expansion, use ${x}. For indirection, use arrays, ${!x} or (for sh) eval."
            };
            err(out, first.id(), 2298, msg);
        }
        InnerToken::T_DollarBraced { .. } => {
            err(
                out,
                first.id(),
                2299,
                "Parameter expansions can't be nested. Use temporary variables.",
            );
        }
        _ if is_command_substitution(first) => {
            err(
                out,
                first.id(),
                2300,
                "Parameter expansion can't be applied to command substitutions. Use temporary variables.",
            );
        }
        _ => {
            err(
                out,
                first.id(),
                2301,
                &format!(
                    "Parameter expansion starts with unexpected {}. Double check syntax.",
                    bps_name(first)
                ),
            );
        }
    }
}

/// `checkVar`, for an expansion under the command's child `under`.
fn par_check_var(v: &Token, name: &str, under: Id, expansion_id: Id, out: &mut Out) {
    if let InnerToken::T_Assignment { var, indices, .. } = &*v.inner
        && indices.is_empty()
        && var == name
        && v.id() != under
    {
        warn(
            out,
            v.id(),
            2097,
            "This assignment is only seen by the forked process.",
        );
        warn(
            out,
            expansion_id,
            2098,
            "This expansion will not see the mentioned assignment.",
        );
    }
}

fn caai_empty_value_id(value: &Token) -> Option<Id> {
    match &*value.inner {
        InnerToken::T_Literal(s) if s.is_empty() => Some(value.id()),
        InnerToken::T_NormalWord(parts) if parts.len() == 1 => match &*parts[0].inner {
            InnerToken::T_Literal(s) if s.is_empty() => Some(parts[0].id()),
            _ => None,
        },
        _ => None,
    }
}

fn caai_check_element(params: &Parameters, is_associative: bool, t: &Token, out: &mut Out) {
    match &*t.inner {
        InnerToken::T_IndexedElement { value, .. } => {
            // Haskell matches `T_IndexedElement _ _ (T_Literal id "")`; this parser
            // wraps an empty element value in a single-literal T_NormalWord.
            if let Some(lit_id) = caai_empty_value_id(value) {
                warn(
                    out,
                    lit_id,
                    2192,
                    "This array element has no value. Remove spaces after = or use \"\" for empty string.",
                );
            }
        }
        InnerToken::T_NormalWord(parts) => {
            // literalEquals: parts that are `<digits>=...`.
            let mut literal_equals: Vec<(Id, Fix)> = Vec::new();
            for p in parts {
                if let InnerToken::T_Literal(str) = &*p.inner {
                    let before: String = str.chars().take_while(|&c| c != '=').collect();
                    let has_eq = before.len() < str.len();
                    if before.chars().all(|c| c.is_ascii_digit()) && has_eq {
                        literal_equals.push((p.id(), surround_with(params, p.id(), "\"")));
                    }
                }
            }
            if literal_equals.is_empty() && is_associative {
                warn(
                    out,
                    t.id(),
                    2190,
                    "Elements in associative arrays need index, e.g. array=( [index]=value ) .",
                );
            } else {
                for (id, fix) in literal_equals {
                    warn_with_fix(
                        out,
                        id,
                        2191,
                        "The = here is literal. To assign by index, use ( [index]=value ) with no spaces. To keep as literal, quote it.",
                        fix,
                    );
                }
            }
        }
        _ => {}
    }
}

fn avi_get_array_name(dialect: Dialect, t: &Token) -> Option<String> {
    let parts = word_parts(t);
    if parts.len() == 1
        && let InnerToken::T_DollarBraced { op, .. } = &*parts[0].inner
    {
        let str = ast_lib::oversimplify_concat(op);
        if cfg::get_braced_modifier(dialect, &str) == "[@]" && !str.starts_with('!') {
            return Some(cfg::get_braced_reference(dialect, &str));
        }
    }
    None
}

/// Returns (arrayRef token, arrayName).
fn avi_get_array_if_used_as_index<'a>(
    params: &'a Parameters,
    name: &str,
    t: &'a Token,
) -> Option<(Token, String)> {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            let reference =
                cfg::get_braced_reference(params.dialect, &ast_lib::oversimplify_concat(op));
            if reference != name {
                return None;
            }
            // parent must be T_NormalWord
            let parent_word = params.parent(t)?;
            if !matches!(&*parent_word.inner, InnerToken::T_NormalWord(_)) {
                return None;
            }
            // grandparent must be T_DollarBraced whose op word-parts are [Literal, index, Literal, ..]
            let grandparent = params.parent(parent_word)?;
            let InnerToken::T_DollarBraced {
                op: parent_list, ..
            } = &*grandparent.inner
            else {
                return None;
            };
            let gp_parts = word_parts(parent_list);
            if gp_parts.len() < 3 {
                return None;
            }
            if !matches!(&*gp_parts[0].inner, InnerToken::T_Literal(_)) {
                return None;
            }
            let index = gp_parts[1];
            if !matches!(&*gp_parts[2].inner, InnerToken::T_Literal(_)) {
                return None;
            }
            let str = ast_lib::oversimplify_concat(parent_word);
            let modifier = cfg::get_braced_modifier(params.dialect, &str);
            if index.id() != t.id() {
                return None;
            }
            if !modifier.starts_with("[${VAR}]") {
                return None;
            }
            Some((t.clone(), cfg::get_braced_reference(params.dialect, &str)))
        }
        InnerToken::T_NormalWord(_) => {
            let parent = params.parent(t)?;
            let InnerToken::T_DollarBraced {
                op: parent_list, ..
            } = &*parent.inner
            else {
                return None;
            };
            let str = ast_lib::oversimplify_concat(t);
            let modifier = cfg::get_braced_modifier(params.dialect, &str);
            let _ = parent_list;
            if !modifier.starts_with(&format!("[{name}]")) {
                return None;
            }
            let pstr = ast_lib::oversimplify_concat(match &*parent.inner {
                InnerToken::T_DollarBraced { op, .. } => op,
                _ => return None,
            });
            Some((
                parent.clone(),
                cfg::get_braced_reference(params.dialect, &pstr),
            ))
        }
        InnerToken::TA_Variable {
            name: reference,
            indices,
        } if indices.is_empty() => {
            if reference != name {
                return None;
            }
            // parent TA_Sequence [element] where element == t
            let seq = params.parent(t)?;
            let seq_elems = match &*seq.inner {
                InnerToken::TA_Sequence(l) if l.len() == 1 => l,
                _ => return None,
            };
            if seq_elems[0].id() != t.id() {
                return None;
            }
            // parent TA_Variable arrayName [element] where element == seq
            let arr = params.parent(seq)?;
            match &*arr.inner {
                InnerToken::TA_Variable {
                    name: array_name,
                    indices,
                } if indices.len() == 1 => {
                    if indices[0].id() != seq.id() {
                        return None;
                    }
                    Some((arr.clone(), array_name.clone()))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn prop_checkPS11() {
        assert!(emits(check_ps1_assignments, "PS1='\\033[1;35m\\$ '"));
    }

    #[test]
    fn prop_checkPS11a() {
        assert!(emits(check_ps1_assignments, "export PS1='\\033[1;35m\\$ '"));
    }

    #[test]
    fn prop_checkPSf2() {
        assert!(emits(check_ps1_assignments, "PS1='\\h \\e[0m\\$ '"));
    }

    #[test]
    fn prop_checkPS13() {
        assert!(emits(check_ps1_assignments, "PS1=$'\\x1b[c '"));
    }

    #[test]
    fn prop_checkPS14() {
        assert!(emits(check_ps1_assignments, "PS1=$'\\e[3m; '"));
    }

    #[test]
    fn prop_checkPS14a() {
        assert!(emits(check_ps1_assignments, "export PS1=$'\\e[3m; '"));
    }

    #[test]
    fn prop_checkPS15() {
        assert!(!emits(check_ps1_assignments, "PS1='\\[\\033[1;35m\\]\\$ '"));
    }

    #[test]
    fn prop_checkPS16() {
        assert!(!emits(check_ps1_assignments, "PS1='\\[\\e1m\\e[1m\\]\\$ '"));
    }

    #[test]
    fn prop_checkPS17() {
        assert!(!emits(check_ps1_assignments, "PS1='e033x1B'"));
    }

    #[test]
    fn prop_checkPS18() {
        assert!(!emits(check_ps1_assignments, "PS1='\\[\\e\\]'"));
    }

    /// `e4m` escapes the character that SC2296 quotes.
    #[test]
    fn sc2296_escapes_its_character() {
        assert_eq!(
            message_of("${\\v}", 2296),
            "Parameter expansions can't start with \\\\. Double check syntax."
        );
    }

    #[test]
    fn a_parameter_expansion_starts_with_nothing_but_a_line_continuation() {
        for start in ["\\\n", "\\\r\n"] {
            assert_eq!(
                message_of(&format!("${{{start}\"bar\"}}"), 2301),
                "Parameter expansion starts with unexpected syntax. Double check syntax."
            );
        }
    }

    #[test]
    fn prop_checkArrayWithoutIndex1() {
        assert!(tree_emits(
            check_array_without_index,
            "foo=(a b); echo $foo"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex2() {
        assert!(!tree_emits(
            check_array_without_index,
            "foo='bar baz'; foo=($foo); echo ${foo[0]}"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex3() {
        assert!(tree_emits(
            check_array_without_index,
            "coproc foo while true; do echo cow; done; echo $foo"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex4() {
        assert!(tree_emits(
            check_array_without_index,
            "coproc tail -f log; echo $COPROC"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex5() {
        assert!(tree_emits(check_array_without_index, "a[0]=foo; echo $a"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex6() {
        assert!(tree_emits(check_array_without_index, "echo $PIPESTATUS"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex7() {
        assert!(tree_emits(check_array_without_index, "a=(a b); a+=c"));
    }

    #[test]
    fn prop_checkArrayWithoutIndex8() {
        assert!(tree_emits(
            check_array_without_index,
            "declare -a foo; foo=bar;"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex9() {
        assert!(tree_emits(
            check_array_without_index,
            "read -r -a arr <<< 'foo bar'; echo \"$arr\""
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex10() {
        assert!(tree_emits(
            check_array_without_index,
            "read -ra arr <<< 'foo bar'; echo \"$arr\""
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex11() {
        assert!(!tree_emits(
            check_array_without_index,
            "read -rpfoobar r; r=42"
        ));
    }

    #[test]
    fn prop_checkArrayWithoutIndex12() {
        assert!(!tree_emits(
            check_array_without_index,
            "#!/bin/sh\nPIPESTATUS=foo"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck26() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( a=1; ); f() { echo $a; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck27() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { run true; [ \"$status\" -eq 0 ]; }\nf() { run true; [ \"$status\" -eq 0 ]; }\n@test 'bar' { f; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck28() {
        assert!(tree_emits(
            check_subshell_assignment,
            "f() { ( a=1; ); }; echo $a"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck29() {
        assert!(tree_emits(
            check_subshell_assignment,
            "f() { ( a=1; ); echo $a; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck30() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( f() { a=1; }; ); echo $a"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck31() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { export a=1; }\n@test 'bar' { export a=2; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck32() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( a=1; ); declare -x a=2; echo $a"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck33() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( a=1; ); export a+=2"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck34() {
        assert!(tree_emits(
            check_subshell_assignment,
            "f() { cmd | while read x; do n=1; done; }; f; echo $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck35() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { f() { a=1; }; }\n@test 'bar' { f; echo $a; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck40() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { ( run true; ) & run true; echo $status; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck41() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( run true; ); echo $status"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck42() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/usr/bin/env bats\n@test 'foo' { run true | cat; }\n@test 'bar' { true; }"
        ));
    }

    // SC2030 / SC2031 — subshellAssignmentCheck

    #[test]
    fn prop_subshellAssignmentCheck() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat foo | while read bar; do a=$bar; done; echo \"$a\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck2() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "while read bar; do a=$bar; done < file; echo \"$a\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck3() {
        assert!(tree_emits(check_subshell_assignment, "( A=foo; ); rm $A"));
    }

    #[test]
    fn prop_subshellAssignmentCheck4() {
        assert!(!tree_emits(check_subshell_assignment, "( A=foo; rm $A; )"));
    }

    #[test]
    fn prop_subshellAssignmentCheck5() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat foo | while read cow; do true; done; echo $cow;"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck6() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( export lol=$(ls); ); echo $lol;"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck6a() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( typeset -a lol=a; ); echo $lol;"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck7() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cmd | while read foo; do (( n++ )); done; echo \"$n lines\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck8() {
        assert!(tree_emits(check_subshell_assignment, "n=3 & echo $((n++))"));
    }

    #[test]
    fn prop_subshellAssignmentCheck9() {
        assert!(tree_emits(check_subshell_assignment, "read n & n=foo$n"));
    }

    #[test]
    fn prop_subshellAssignmentCheck10() {
        assert!(tree_emits(
            check_subshell_assignment,
            "(( n <<= 3 )) & (( n |= 4 )) &"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck11() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat /etc/passwd | while read line; do let n=n+1; done\necho $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck12() {
        assert!(tree_emits(
            check_subshell_assignment,
            "cat /etc/passwd | while read line; do let ++n; done\necho $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck13() {
        assert!(tree_emits(
            check_subshell_assignment,
            "#!/bin/bash\necho foo | read bar; echo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck14() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/bin/ksh93\necho foo | read bar; echo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck15() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/bin/ksh\ncat foo | while read bar; do a=$bar; done\necho \"$a\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck16() {
        assert!(!tree_emits(check_subshell_assignment, "(set -e); echo $@"));
    }

    #[test]
    fn prop_subshellAssignmentCheck17() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "foo=${ { bar=$(baz); } 2>&1; }; echo $foo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck18() {
        assert!(tree_emits(
            check_subshell_assignment,
            "( exec {n}>&2; ); echo $n"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck19() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "#!/bin/bash\nshopt -s lastpipe; echo a | read -r b; echo \"$b\""
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck20() {
        assert!(tree_emits(
            check_subshell_assignment,
            "@test 'foo' { a=1; }\n@test 'bar' { echo $a; }\n"
        ));
    }

    #[test]
    fn subshell_assignment_names_the_first_assignment_in_the_scope() {
        // `for((i=0;;i++))` assigns twice; the scope is built by prepending
        // and folded from its head, so SC2030 points at the `i=0`.
        let params = crate::test_support::params_for("(for((i=0;;i++)); do :; done); echo $i");
        let mut out = Out::new();
        check_subshell_assignment(&params, &params.root, &mut out);
        let sc2030 = out
            .iter()
            .find(|c| c.comment.code == 2030)
            .expect("SC2030 fires");
        let (start, end) = &params.token_positions[&sc2030.id];
        assert_eq!((start.column, end.column), (8, 9));
    }

    #[test]
    fn prop_subshellAssignmentCheck21() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "test1() { echo foo | if [[ $var ]]; then echo $var; fi; }; test2() { echo $var; }"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck22() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( [[ -n $foo || -z $bar ]] ); echo $foo $bar"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck23() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( export foo ); echo $foo"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck24() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( read -r a _ c <<< 'x y z'; ); echo $_"
        ));
    }

    #[test]
    fn prop_subshellAssignmentCheck25() {
        assert!(!tree_emits(
            check_subshell_assignment,
            "( _=discard; ); echo $_"
        ));
    }

    // SC2095 — checkWhileReadPitfalls

    #[test]
    fn prop_checkCommarrays1() {
        assert!(emits(check_commarrays, "a=(1, 2)"));
    }

    #[test]
    fn prop_checkCommarrays2() {
        assert!(emits(check_commarrays, "a+=(1,2,3)"));
    }

    #[test]
    fn prop_checkCommarrays3() {
        assert!(!emits(check_commarrays, "cow=(1 \"foo,bar\" 3)"));
    }

    #[test]
    fn prop_checkCommarrays4() {
        assert!(!emits(check_commarrays, "cow=('one,' 'two')"));
    }

    #[test]
    fn prop_checkCommarrays5() {
        assert!(emits(check_commarrays, "a=([a]=b, [c]=d)"));
    }

    #[test]
    fn prop_checkCommarrays6() {
        assert!(emits(check_commarrays, "a=([a]=b,[c]=d,[e]=f)"));
    }

    #[test]
    fn prop_checkCommarrays7() {
        assert!(emits(check_commarrays, "a=(1,2)"));
    }

    // SC2010 — ls | grep

    // SC2028 — checkUnusedEchoEscapes

    #[test]
    fn prop_checkBadParameterSubstitution1() {
        assert!(emits(check_bad_parameter_substitution, "${foo$n}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution2() {
        assert!(!emits(check_bad_parameter_substitution, "${foo//$n/lol}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution3() {
        assert!(emits(check_bad_parameter_substitution, "${$#}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution4() {
        assert!(emits(
            check_bad_parameter_substitution,
            "${var${n}_$((i%2))}"
        ));
    }

    #[test]
    fn prop_checkBadParameterSubstitution5() {
        assert!(!emits(check_bad_parameter_substitution, "${bar}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution6() {
        assert!(emits(check_bad_parameter_substitution, "${\"bar\"}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution7() {
        assert!(emits(check_bad_parameter_substitution, "${{var}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution8() {
        assert!(emits(check_bad_parameter_substitution, "${$(x)//x/y}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution9() {
        assert!(!emits(
            check_bad_parameter_substitution,
            "$# ${#} $! ${!} ${!#} ${#!}"
        ));
    }

    #[test]
    fn prop_checkBadParameterSubstitution10() {
        assert!(emits(check_bad_parameter_substitution, "${'foo'}"));
    }

    #[test]
    fn prop_checkBadParameterSubstitution11() {
        assert!(emits(check_bad_parameter_substitution, "${${x%.*}##*/}"));
    }

    // SC2088 checkTildeInQuotes

    #[test]
    fn prop_checkDollarBrackets1() {
        assert!(emits(check_dollar_brackets, "echo $[1+2]"));
    }

    #[test]
    fn prop_checkDollarBrackets2() {
        assert!(!emits(check_dollar_brackets, "echo $((1+2))"));
    }

    // SC2087 checkSshHereDoc

    #[test]
    fn prop_checkPrefixAssign1() {
        assert!(tree_emits(
            check_prefix_assignment_reference,
            "var=foo echo $var"
        ));
    }

    #[test]
    fn prop_checkPrefixAssign2() {
        assert!(!tree_emits(
            check_prefix_assignment_reference,
            "var=$(echo $var) cmd"
        ));
    }

    #[test]
    fn prefix_assignment_reference_finds_the_nearest_command_with_words() {
        let codes = |s: &str| {
            let params = params_for(s);
            let mut out = Out::new();
            check_prefix_assignment_reference(&params, &params.root, &mut out);
            let mut codes: Vec<i64> = out.iter().map(|c| c.comment.code).collect();
            codes.sort_unstable();
            codes
        };
        // The expansion inside its own assignment sees the old value on purpose.
        assert_eq!(codes("var=${var}x cmd"), Vec::<i64>::new());
        // An assignment elsewhere in the same command still reaches only the
        // forked process.
        assert_eq!(codes("a=1 b=${a} cmd"), vec![2097, 2098]);
        // An inner command with words stops the search.
        assert_eq!(codes("var=x echo $(echo ${var})"), Vec::<i64>::new());
        // An inner command without words does not.
        assert_eq!(codes("var=x echo $(y=${var})"), vec![2097, 2098]);
        // Leaving a command closes it for later siblings.
        assert_eq!(codes("var=x echo 1; echo ${var}"), Vec::<i64>::new());
        assert_eq!(codes("var=x echo ${a:-${b:-${var}}}"), vec![2097, 2098]);
    }

    // SC2247 checkDollarQuoteParen

    #[test]
    fn prop_checkArrayAssignmentIndices1() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "declare -A foo; foo=(bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices2() {
        assert!(!tree_emits(
            check_array_assignment_indices,
            "declare -a foo; foo=(bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices3() {
        assert!(!tree_emits(
            check_array_assignment_indices,
            "declare -A foo; foo=([i]=bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices4() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "typeset -A foo; foo+=(bar)"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices5() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "arr=( [foo]= bar )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices6() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "arr=( [foo] = bar )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices7() {
        assert!(!tree_emits(
            check_array_assignment_indices,
            "arr=( var=value )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices8() {
        assert!(!tree_emits(
            check_array_assignment_indices,
            "arr=( [foo]=bar )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices9() {
        assert!(!tree_emits(
            check_array_assignment_indices,
            "arr=( [foo]=\"\" )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices10() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "declare -A arr; arr=( var=value )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices11() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "arr=( 1=value )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices12() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "arr=( $a=value )"
        ));
    }

    #[test]
    fn prop_checkArrayAssignmentIndices13() {
        assert!(tree_emits(
            check_array_assignment_indices,
            "arr=( $((1+1))=value )"
        ));
    }

    #[test]
    fn an_associative_array_declared_behind_builtin_or_command_is_associative() {
        for prefix in ["", "builtin ", "command "] {
            for name in ["declare", "local", "typeset"] {
                assert!(
                    tree_emits(
                        check_array_assignment_indices,
                        &format!("{prefix}{name} -A foo; foo=(bar)")
                    ),
                    "{prefix}{name}"
                );
                assert!(
                    !tree_emits(
                        crate::analytics::flow::check_unassigned_references,
                        &format!("{prefix}{name} -A foo; foo=([bar]=1); foo[baz]=2")
                    ),
                    "{prefix}{name}"
                );
            }
        }
    }

    // SC2295 checkUnquotedParameterExpansionPattern

    #[test]
    fn prop_checkArrayValueUsedAsIndex1() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr[i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex2() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr[$i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex3() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo $((arr[i])); done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex4() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr1[@]} ${arr2[@]}; do echo ${arr1[$i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex5() {
        assert!(tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr1[@]} ${arr2[@]}; do echo ${arr2[$i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex7() {
        assert!(!tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr[K]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex8() {
        assert!(!tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do i=42; echo ${arr[i]}; done"
        ));
    }

    #[test]
    fn prop_checkArrayValueUsedAsIndex9() {
        assert!(!tree_emits(
            check_array_value_used_as_index,
            "for i in ${arr[@]}; do echo ${arr2[i]}; done"
        ));
    }

    #[test]
    fn prop_checkOverridingPath1() {
        assert!(emits(check_overriding_path, "PATH=\"$var/$foo\""));
    }

    #[test]
    fn prop_checkOverridingPath2() {
        assert!(emits(check_overriding_path, "PATH=\"mydir\""));
    }

    #[test]
    fn prop_checkOverridingPath3() {
        assert!(emits(check_overriding_path, "PATH=/cow/foo"));
    }

    #[test]
    fn prop_checkOverridingPath4() {
        assert!(!emits(check_overriding_path, "PATH=/cow/foo/bin"));
    }

    #[test]
    fn prop_checkOverridingPath5() {
        assert!(!emits(check_overriding_path, "PATH='/bin:/sbin'"));
    }

    #[test]
    fn prop_checkOverridingPath6() {
        assert!(!emits(check_overriding_path, "PATH=\"$var/$foo\" cmd"));
    }

    #[test]
    fn prop_checkOverridingPath7() {
        assert!(!emits(check_overriding_path, "PATH=$OLDPATH"));
    }

    #[test]
    fn prop_checkOverridingPath8() {
        assert!(!emits(check_overriding_path, "PATH=$PATH:/stuff"));
    }

    // checkTildeInPath

    #[test]
    fn prop_checkSuspiciousIFS1() {
        assert!(emits(check_suspicious_ifs, "IFS=\"\\n\""));
    }

    #[test]
    fn prop_checkSuspiciousIFS2() {
        assert!(!emits(check_suspicious_ifs, "IFS=$'\\t'"));
    }

    #[test]
    fn prop_checkSuspiciousIFS3() {
        assert!(emits(check_suspicious_ifs, "IFS=' \\t\\n'"));
    }

    #[test]
    fn an_escape_in_ifs_ends_before_the_first_character_that_is_no_digit() {
        for script in ["IFS=$'\\1n'", "IFS=$'\\x5n'"] {
            let comments = collect(check_suspicious_ifs, script);
            assert!(
                comments[0]
                    .comment
                    .message
                    .contains("the literal letter 'n'"),
                "{script}: {}",
                comments[0].comment.message
            );
        }
    }

    // checkShouldUseGrepQ

    #[test]
    fn prop_checkAssignToSelf1() {
        assert!(emits(check_assign_to_self, "x=$x"));
    }

    #[test]
    fn prop_checkAssignToSelf2() {
        assert!(emits(check_assign_to_self, "x=${x}"));
    }

    #[test]
    fn prop_checkAssignToSelf3() {
        assert!(emits(check_assign_to_self, "x=\"$x\""));
    }

    #[test]
    fn prop_checkAssignToSelf4() {
        assert!(!emits(check_assign_to_self, "x=$x mycmd"));
    }

    // checkCommandWithTrailingSymbol
}
