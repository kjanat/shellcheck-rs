//! What the checks get: the script, its shell and the facts that are worked out once
//! (`ShellCheck.AnalyzerLib.Parameters`).
use crate::facts::control_flow::CFGParameters;
use crate::facts::control_flow::InternalError;
use crate::facts::data_flow::CFGAnalysis;
use crate::facts::data_flow::ProgramState;
use crate::facts::data_flow::analyze_control_flow;
use crate::facts::last_commands::LastCommands;
use crate::facts::places::lead_type;
use crate::facts::set_and_shopt::ShellOption;
use crate::facts::set_and_shopt::ShellOptions;
use crate::facts::set_and_shopt::contains_allexport;
use crate::facts::set_and_shopt::contains_execfail;
use crate::facts::set_and_shopt::contains_inherit_errexit;
use crate::facts::set_and_shopt::contains_noglob;
use crate::facts::set_and_shopt::contains_pipefail;
use crate::facts::set_and_shopt::contains_posix;
use crate::facts::set_and_shopt::contains_set_e;
use crate::facts::shown_texts::Text;
use crate::facts::shown_texts::Value;
use crate::facts::variables::Scope;
use crate::facts::variables::StackData;
use crate::facts::variables::get_variable_flow;
use crate::idhash::IdMap;
use crate::interface::ExtendedAnalysisMode;
use crate::interface::PositionMap;
use crate::interface::Shell;
use crate::script::commands::get_associative_arrays;
use crate::script::commands::get_command_name;
use crate::script::ignored_codes::is_annotation_ignoring_code;
use crate::script::tree::Annotation;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::script::which_shell::determine_dialect;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;

/// Precomputed analysis context (`ShellCheck.AnalyzerLib.Parameters`).
///
/// Grown as checks require more fields. The linear `variableFlow` and CFG are
/// added when their dependent checks are ported.
pub struct Parameters {
    /// The nearest of upstream's five shells, for a caller that knows no others. No check asks for it.
    pub shell: Shell,
    /// `shellType`: the shell that runs the script.
    pub dialect: Dialect,
    /// `shellTypeSpecified`: true if the shell type was forced via flags.
    pub shell_type_specified: bool,
    /// `rootNode`: the root node of the AST.
    pub root: Token,
    /// `tokenPositions`: map from token id to start and end position.
    pub token_positions: PositionMap,
    /// Id -> parent Id. Iteration order is unspecified.
    pub parent_map: IdMap<Id, Id>,
    /// Id -> a clone of that token (for parent/ancestor inspection).
    /// Iteration order is unspecified; diagnostic ordering must not use it.
    pub id_map: IdMap<Id, Token>,
    /// `hasSetE`, `hasPipefail`, `hasInheritErrexit`, `hasNoglob` and `hasExecfail`,
    /// read through the methods of the same names.
    pub options: ShellOptions,
    /// `hasLastpipe`, for each pipeline.
    pub last_commands: LastCommands,
    /// A linear (bad) analysis of data flow (`ShellCheck.AnalyzerLib.variableFlow`).
    pub variable_flow: Vec<StackData>,
    /// Result of the Control Flow Graph data-flow analysis, when extended
    /// analysis is enabled (`ShellCheck.AnalyzerLib.cfgAnalysis`).
    pub cfg_analysis: Option<CFGAnalysis>,
    /// The internal error that stopped the dataflow analysis, which then
    /// runs as if extended analysis were off.
    pub dataflow_error: Option<InternalError>,
    /// Maps an id to the length of its path to the root, the token included.
    /// [`fix_depth`] fills it.
    pub(crate) fix_depths: std::cell::RefCell<IdMap<Id, i32>>,
    /// Maps an id to the first answer `isQuoteFreeContext` gives on the path
    /// from that token to the root. [`is_quote_free`] fills it.
    pub(crate) quote_free_contexts: std::cell::RefCell<IdMap<Id, bool>>,
    /// The same map for `strict = True`.
    pub(crate) strict_quote_free_contexts: std::cell::RefCell<IdMap<Id, bool>>,
    /// Maps the id of a `&&` or `||` list to its [`Parameters::list_head`].
    list_heads: std::cell::RefCell<IdMap<Id, Token>>,
    /// Maps the id of a command that has assignments only to the substitution whose status it
    /// returns. [`crate::facts::returned_status`] fills it.
    pub(crate) status_substitutions: std::cell::RefCell<IdMap<Id, Option<Id>>>,
    /// [`Parameters::functions`] fills it.
    functions: std::cell::OnceCell<std::collections::HashMap<String, Id>>,
    /// [`Parameters::assigns`] fills it.
    assigned_names: std::cell::OnceCell<std::collections::HashSet<String>>,
    /// [`Parameters::placed`] fills it.
    placed: std::cell::OnceCell<Vec<Placed>>,
    /// [`Parameters::associative_arrays`] fills it.
    associative_arrays: std::cell::OnceCell<std::collections::HashSet<String>>,
    /// What each variable can hold. [`crate::facts::variable_texts`] fills it.
    pub(crate) variable_texts: std::cell::RefCell<KnownTexts>,
}

type KnownTexts = std::collections::HashMap<Value, std::rc::Rc<[Text]>>;

/// A command, an assignment, a `for` loop, a `${..}` or a function without a name, with the place
/// that it stands in.
pub(crate) struct Placed {
    pub(crate) token: Token,
    /// The name of the command, if it is one.
    pub(crate) command: Option<String>,
    /// The innermost function around it.
    pub(crate) function: Option<Token>,
    /// The innermost subshell around it.
    pub(crate) subshell: Option<Token>,
}

impl Parameters {
    /// Whether the script mentions `set -a` or `set -o allexport` anywhere.
    #[must_use]
    pub const fn has_allexport(&self) -> bool {
        self.options.has(ShellOption::Allexport)
    }

    /// `hasSetE`: whether this script has `set -e` anywhere.
    #[must_use]
    pub const fn has_set_e(&self) -> bool {
        self.options.has(ShellOption::SetE)
    }

    /// `hasPipefail`: whether this script has `set -o pipefail` anywhere.
    #[must_use]
    pub const fn has_pipefail(&self) -> bool {
        self.options.has(ShellOption::Pipefail)
    }

    /// `hasInheritErrexit`: whether a command substitution inherits `set -e`.
    /// See [`Feature::ErrexitInASubstitution`].
    #[must_use]
    pub const fn has_inherit_errexit(&self) -> bool {
        self.options.has(ShellOption::InheritErrexit)
    }

    /// `hasNoglob`: whether this script has `set -f` or `set -o noglob` anywhere.
    #[must_use]
    pub const fn has_noglob(&self) -> bool {
        self.options.has(ShellOption::Noglob)
    }

    /// `hasExecfail`: whether the script goes on after an `exec` that fails: in bash with
    /// `shopt -s execfail`, and in brush.
    #[must_use]
    pub const fn has_execfail(&self) -> bool {
        self.options.has(ShellOption::Execfail)
    }
}

impl Parameters {
    /// The names of the functions that the script defines, each with its first definition.
    pub(crate) fn functions(&self) -> &std::collections::HashMap<String, Id> {
        self.functions.get_or_init(|| {
            let mut names = std::collections::HashMap::new();
            self.root.visit_preorder(&mut |t| {
                if let InnerToken::T_Function { name, .. } = &*t.inner {
                    names.entry(name.clone()).or_insert_with(|| t.id());
                }
            });
            names
        })
    }

    /// Whether something in the script sets the variable, also `read` or `coproc`.
    pub(crate) fn assigns(&self, name: &str) -> bool {
        let names = self.assigned_names.get_or_init(|| {
            let assigned = |data: &StackData| match data {
                StackData::Assignment(_, _, name, _) => Some(name.clone()),
                _ => None,
            };
            self.variable_flow.iter().filter_map(assigned).collect()
        });
        names.contains(name)
    }

    /// Whether `name` can be an associative array where the shell comes to `t`.
    pub(crate) fn is_associative_before(&self, name: &str, t: &Token) -> bool {
        self.is_associative_in(self.state_before(t), name)
    }

    /// Whether `name` can be an associative array after the command `t`.
    pub(crate) fn is_associative_after(&self, name: &str, t: &Token) -> bool {
        self.is_associative_in(self.state_after(t), name)
    }

    /// The state of a function lacks the variables that it does not use. Without an answer, any
    /// declaration in the script counts.
    fn is_associative_in(&self, state: Option<&ProgramState>, name: &str) -> bool {
        state.filter(|state| state.knows(name)).map_or_else(
            || self.associative_arrays().contains(name),
            |state| state.may_be_associative(name),
        )
    }

    /// The associative arrays that the script declares.
    pub fn associative_arrays(&self) -> &std::collections::HashSet<String> {
        self.associative_arrays
            .get_or_init(|| get_associative_arrays(&self.root))
    }

    /// Everything in the script that [`Placed`] is about, in its order.
    pub(crate) fn placed(&self) -> &[Placed] {
        self.placed.get_or_init(|| {
            let mut found = Vec::new();
            let mut pending: Vec<(&Token, Option<&Token>, _)> = vec![(&self.root, None, None)];
            while let Some((t, function, mut subshell)) = pending.pop() {
                // The words behind the body of `() { ..; } a b` stand around the function.
                let (is_function, words) = match &*t.inner {
                    InnerToken::T_Function { .. } => (true, &[][..]),
                    InnerToken::T_AnonymousFunction { arguments, .. } => (true, &arguments[..]),
                    _ => (false, &[][..]),
                };
                let is_word = |child: &Token| words.iter().any(|word| word.id() == child.id());
                if self.runs_in_a_subshell(t) {
                    subshell = Some(t);
                }
                let is_command = matches!(&*t.inner, InnerToken::T_SimpleCommand { .. });
                if is_command
                    || matches!(
                        &*t.inner,
                        InnerToken::T_Assignment { .. }
                            | InnerToken::T_ForIn { .. }
                            | InnerToken::T_DollarBraced { .. }
                            | InnerToken::T_AnonymousFunction { .. }
                    )
                {
                    found.push(Placed {
                        token: t.clone(),
                        command: is_command.then(|| get_command_name(t)).flatten(),
                        function: function.cloned(),
                        subshell: subshell.cloned(),
                    });
                }
                let next = pending.len();
                t.inner.for_each_child(|child| {
                    let is_inside = is_function && !is_word(child);
                    let function = if is_inside { Some(t) } else { function };
                    pending.push((child, function, subshell));
                });
                pending[next..].reverse();
            }
            found
        })
    }

    /// Whether a subshell runs what `t` holds: a part of a pipeline, a background command, a
    /// coprocess, a process substitution, `( )` or `$( )`. With `shopt -s lastpipe` the last part of
    /// a pipeline runs in the shell itself.
    pub(crate) fn runs_in_a_subshell(&self, t: &Token) -> bool {
        matches!(&*t.inner, InnerToken::T_ProcSub { .. })
            || matches!(
                lead_type(|| self.parent(t), &self.last_commands, t),
                Scope::SubshellScope(_)
            )
    }

    /// What the variables hold where the shell comes to `t`. `None` without data flow, or where the
    /// shell never comes.
    pub(crate) fn state_before(&self, t: &Token) -> Option<&ProgramState> {
        let flow = self.cfg_analysis.as_ref()?;
        let node = path_iter(self, t)
            .find_map(|t| flow.token_to_range.get(&t.id()))?
            .0;
        let (before, _) = flow.node_to_data.get(&node)?;
        before.state_is_reachable.then_some(before)
    }

    /// What the variables hold after `t`. `None` without data flow, or where the shell never comes.
    fn state_after(&self, t: &Token) -> Option<&ProgramState> {
        let flow = self.cfg_analysis.as_ref()?;
        let node = flow.token_to_range.get(&t.id())?.1;
        let (_, after) = flow.node_to_data.get(&node)?;
        after.state_is_reachable.then_some(after)
    }

    /// The parent of `t` in `parentMap`.
    #[must_use]
    pub fn parent(&self, t: &Token) -> Option<&Token> {
        parent_of(&self.parent_map, &self.id_map, t)
    }

    /// Returns the first token down the left side of `t` that is not a list of
    /// the same operator as `t`. For `a && b && c` that is `a`. For a token
    /// that is no `&&` or `||` list, it is `t` itself. A walk past more than
    /// [`MEMO_AFTER_STEPS`] lists stores the answer for each of them, and the
    /// other lists of the chain reuse it.
    pub(crate) fn list_head(&self, t: &Token) -> Token {
        let lhs_of = |x: &Token| match &*x.inner {
            InnerToken::T_AndIf { lhs, .. } | InnerToken::T_OrIf { lhs, .. } => Some(lhs.clone()),
            _ => None,
        };
        let kind = std::mem::discriminant(&*t.inner);
        let mut steps = 0;
        let mut cur = t.clone();
        let head = loop {
            if let Some(known) = self.list_heads.borrow().get(&cur.id()) {
                break known.clone();
            }
            let Some(lhs) = lhs_of(&cur) else {
                break cur;
            };
            steps += 1;
            if std::mem::discriminant(&*lhs.inner) != kind {
                break lhs;
            }
            cur = lhs;
        };
        if steps > MEMO_AFTER_STEPS {
            let mut memo = self.list_heads.borrow_mut();
            let mut cur = Some(t.clone());
            for _ in 0..steps {
                let Some(list) = cur else {
                    break;
                };
                memo.insert(list.id(), head.clone());
                cur = lhs_of(&list);
            }
        }
        head
    }

    /// Returns the first answer `decide` gives on the path from `start` to the
    /// root, or false when it gives none. A climb past more than
    /// [`MEMO_AFTER_STEPS`] tokens stores the answer in `memo` for each of
    /// them. Tokens under one long chain of undecided ancestors then climb
    /// only to the first token with a stored answer.
    pub(crate) fn first_decision(
        &self,
        memo: &std::cell::RefCell<IdMap<Id, bool>>,
        start: Option<&Token>,
        decide: impl Fn(&Token) -> Option<bool>,
    ) -> bool {
        let mut steps = 0;
        let mut node = start;
        let answer = loop {
            let Some(a) = node else {
                break false;
            };
            if let Some(&known) = memo.borrow().get(&a.id()) {
                break known;
            }
            steps += 1;
            if let Some(decided) = decide(a) {
                break decided;
            }
            node = self.parent(a);
        };
        if steps > MEMO_AFTER_STEPS {
            let mut memo = memo.borrow_mut();
            let mut node = start;
            for _ in 0..steps {
                let Some(a) = node else {
                    break;
                };
                memo.insert(a.id(), answer);
                node = self.parent(a);
            }
        }
        answer
    }
}

/// How many tokens a climb passes before [`Parameters::first_decision`] and
/// [`Parameters::list_head`] store its answer. Shorter climbs cost less than
/// the stores, and the bound keeps every climb over a long chain linear.
const MEMO_AFTER_STEPS: usize = 16;

/// Build Id -> parent-Id and Id -> token maps.
#[must_use]
pub fn build_maps(root: &Token) -> (IdMap<Id, Id>, IdMap<Id, Token>) {
    let mut parent = IdMap::default();
    let mut id_map = IdMap::default();
    // Pre-order, so both maps are filled in the order a recursive walk would
    // fill them: a node's parent entry, then the node, then its subtree.
    let mut pending: Vec<(&Token, Option<Id>)> = vec![(root, None)];
    let mut children = Vec::new();
    while let Some((t, up)) = pending.pop() {
        if let Some(up) = up {
            parent.insert(t.id(), up);
        }
        id_map.insert(t.id(), t.clone());
        t.inner.for_each_child(|c| children.push((c, Some(t.id()))));
        pending.extend(children.iter().rev());
        children.clear();
    }
    (parent, id_map)
}

/// Build the full `Parameters` for a parsed script.
#[must_use]
pub fn make_parameters(
    root: Token,
    token_positions: PositionMap,
    shell_override: Option<Shell>,
    fallback_shell: Option<Shell>,
) -> Parameters {
    make_parameters_ext(root, token_positions, shell_override, fallback_shell, None)
}

/// Like [`make_parameters`] but with an explicit extended-analysis override from
/// the `CheckSpec` (`--extended-analysis` / rc `extended-analysis=`).
///
/// The override takes precedence over any inline directive, matching the Haskell
/// `AnalyzerLib`: `fromMaybe ExtendedAnalysisFull $ msum [asExtendedAnalysis spec, directive]`.
#[must_use]
pub fn make_parameters_ext(
    root: Token,
    token_positions: PositionMap,
    shell_override: Option<Shell>,
    fallback_shell: Option<Shell>,
    extended_analysis_override: Option<ExtendedAnalysisMode>,
) -> Parameters {
    make_parameters_as(
        root,
        token_positions,
        shell_override.map(Dialect::from),
        fallback_shell,
        extended_analysis_override,
    )
}

/// [`make_parameters_ext`] with the script checked as `dialect_override`.
#[must_use]
pub fn make_parameters_as(
    root: Token,
    token_positions: PositionMap,
    dialect_override: Option<Dialect>,
    fallback_shell: Option<Shell>,
    extended_analysis_override: Option<ExtendedAnalysisMode>,
) -> Parameters {
    let dialect = dialect_override.unwrap_or_else(|| determine_dialect(fallback_shell, &root));
    let shell_type_specified = dialect_override.is_some() || fallback_shell.is_some();
    let (parent_map, id_map) = build_maps(&root);
    let has_set_e = contains_set_e(dialect, &root);
    let has_allexport = contains_allexport(dialect, &root);
    let has_noglob = contains_noglob(dialect, &root);
    let has_pipefail = contains_pipefail(dialect, &root);
    let has_inherit_errexit = dialect.has(Feature::ErrexitInASubstitution)
        || dialect.has(Feature::Shopt) && contains_inherit_errexit(dialect, &root)
        || dialect.has(Feature::ErrexitInASubstitutionInPosixMode)
            && contains_posix(dialect, &root);
    let last_commands = LastCommands::of(dialect, &root);
    // `hasExecfail`, computed here once as upstream does. `checkSpuriousExec`
    // consults it on every node, and `isOptionSet` walks the whole tree.
    let has_execfail = dialect.has(Feature::GoesOnAfterAFailedExec)
        || dialect.has(Feature::Execfail) && contains_execfail(dialect, &root);

    // Linear variable-flow analysis (does not depend on itself or the CFG).
    let variable_flow = get_variable_flow(&parent_map, &id_map, &last_commands, dialect, &root);

    // Control Flow Graph data-flow analysis, gated on extended analysis. The
    // spec override (CLI/rc) wins over a `# shellcheck extended-analysis=...`
    // directive, which wins over the default `full` (Haskell `msum`).
    let extended_analysis_mode = extended_analysis_override
        .or_else(|| get_extended_analysis_directive(&root))
        .unwrap_or(ExtendedAnalysisMode::Full);
    let (cfg_analysis, dataflow_error) = if extended_analysis_mode == ExtendedAnalysisMode::None {
        (None, None)
    } else {
        let cf_params = CFGParameters {
            cf_last_commands: last_commands.clone(),
            // In 'local' mode, sourced files are data-flow boundaries: their
            // bodies are not inlined into the CFG (bounds memory on large
            // mutually-sourcing trees). See CFG.cfSourceAsBoundary.
            cf_source_as_boundary: extended_analysis_mode == ExtendedAnalysisMode::Local,
        };
        match flow_of(cf_params, dialect, &root) {
            Ok(analysis) => (Some(analysis), None),
            Err(e) => (None, Some(e)),
        }
    };

    Parameters {
        shell: dialect.floor(),
        dialect,
        shell_type_specified,
        root,
        token_positions,
        parent_map,
        id_map,
        options: ShellOptions::default()
            .with(ShellOption::SetE, has_set_e)
            .with(ShellOption::Allexport, has_allexport)
            .with(ShellOption::Pipefail, has_pipefail)
            .with(ShellOption::InheritErrexit, has_inherit_errexit)
            .with(ShellOption::Noglob, has_noglob)
            .with(ShellOption::Execfail, has_execfail),
        last_commands,
        variable_flow,
        cfg_analysis,
        dataflow_error,
        fix_depths: std::cell::RefCell::default(),
        quote_free_contexts: std::cell::RefCell::default(),
        strict_quote_free_contexts: std::cell::RefCell::default(),
        list_heads: std::cell::RefCell::default(),
        status_substitutions: std::cell::RefCell::default(),
        functions: std::cell::OnceCell::default(),
        assigned_names: std::cell::OnceCell::default(),
        placed: std::cell::OnceCell::default(),
        associative_arrays: std::cell::OnceCell::default(),
        variable_texts: std::cell::RefCell::default(),
    }
}

/// `getEnableDirectives`: the `enable=` names on the file-wide annotation, which
/// turn optional checks on exactly as `--enable` does.
///
/// Only the root is
/// consulted, as upstream does -- an `enable=` deeper in the file does nothing.
#[must_use]
pub fn get_enable_directives(root: &Token) -> Vec<String> {
    match &*root.inner {
        InnerToken::T_Annotation { annotations, .. } => annotations
            .iter()
            .filter_map(|a| match a {
                Annotation::EnableComment(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static INJECTED_DATAFLOW_ERROR: std::cell::Cell<Option<InternalError>> =
        const { std::cell::Cell::new(None) };
}

/// [`analyze_control_flow`], or the error that a test wants to see.
fn flow_of(
    params: CFGParameters,
    dialect: Dialect,
    root: &Token,
) -> Result<CFGAnalysis, InternalError> {
    #[cfg(test)]
    if let Some(error) = INJECTED_DATAFLOW_ERROR.with(std::cell::Cell::take) {
        return Err(error);
    }
    analyze_control_flow(params, dialect, root)
}

/// `getExtendedAnalysisDirective`: the first `extended-analysis=` annotation, if any.
fn get_extended_analysis_directive(root: &Token) -> Option<ExtendedAnalysisMode> {
    if let InnerToken::T_Annotation { annotations, .. } = &*root.inner {
        annotations.iter().find_map(|a| match a {
            Annotation::ExtendedAnalysis(mode) => Some(*mode),
            _ => None,
        })
    } else {
        None
    }
}

/// The token and its ancestors, stopping without allocating when a caller
/// finds the enclosing construct it needs.
pub(crate) fn path_iter<'a>(
    params: &'a Parameters,
    t: &'a Token,
) -> impl Iterator<Item = &'a Token> {
    std::iter::successors(Some(t), |node| params.parent(node))
}

/// `getPath tree t`: the token and its ancestors up to the root (owned clones).
pub(crate) fn get_path(params: &Parameters, t: &Token) -> Vec<Token> {
    path_iter(params, t).cloned().collect()
}

/// The parent of `t` in `parentMap`.
pub(crate) fn parent_of<'a>(
    parent_map: &IdMap<Id, Id>,
    id_map: &'a IdMap<Id, Token>,
    t: &Token,
) -> Option<&'a Token> {
    id_map.get(parent_map.get(&t.id())?)
}

pub(crate) fn is_sourced(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t).any(|p| matches!(&*p.inner, InnerToken::T_SourceCommand { .. }))
}

/// `shouldIgnoreCode`.
pub(crate) fn should_ignore_code(params: &Parameters, code: i64, t: &Token) -> bool {
    path_iter(params, t).any(|p| is_annotation_ignoring_code(code, p))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use crate::interface::Shell;
    use crate::shells::dialect::Dialect;

    #[test]
    fn list_head_equals_the_plain_walk() {
        let params = crate::test_support::params_for(
            "a && b && c || d || e && f && g\n{ x || y; } && z\nh || i\nj",
        );
        let walk = |t: &crate::script::tree::Token| {
            let kind = std::mem::discriminant(&*t.inner);
            let mut cur = t.clone();
            loop {
                let lhs = match &*cur.inner {
                    crate::script::tree::InnerToken::T_AndIf { lhs, .. }
                    | crate::script::tree::InnerToken::T_OrIf { lhs, .. } => lhs.clone(),
                    _ => return cur,
                };
                if std::mem::discriminant(&*lhs.inner) != kind {
                    return lhs;
                }
                cur = lhs;
            }
        };
        let mut lists = 0;
        for _ in 0..2 {
            for t in params.id_map.values() {
                assert_eq!(params.list_head(t).id(), walk(t).id(), "{t:?}");
                if matches!(
                    &*t.inner,
                    crate::script::tree::InnerToken::T_AndIf { .. }
                        | crate::script::tree::InnerToken::T_OrIf { .. }
                ) {
                    lists += 1;
                }
            }
        }
        assert_eq!(lists, 2 * 9);
    }

    #[test]
    fn parameters_name_the_dialect() {
        let parsed = crate::script::parser::parse_script("script", "#!/bin/yash\necho hi\n");
        let params = crate::facts::context::make_parameters(
            parsed.root.expect("parses"),
            parsed.positions,
            None,
            None,
        );
        assert!(!params.shell_type_specified);
        assert_eq!(params.dialect, Dialect::Yash);
        assert_eq!(params.shell, Shell::Sh);
        let parsed = crate::script::parser::parse_script("script", "echo hi\n");
        let params = crate::facts::context::make_parameters_as(
            parsed.root.expect("parses"),
            parsed.positions,
            Some(Dialect::Zsh),
            None,
            None,
        );
        assert!(params.shell_type_specified);
        assert_eq!(params.dialect, Dialect::Zsh);
        assert_eq!(params.shell, Shell::Bash);
        let parsed = crate::script::parser::parse_script("script", "echo hi\n");
        let params = crate::facts::context::make_parameters(
            parsed.root.expect("parses"),
            parsed.positions,
            Some(Shell::Dash),
            None,
        );
        assert!(params.shell_type_specified);
        assert_eq!(params.dialect, Dialect::Dash);
        assert_eq!(params.shell, Shell::Dash);
    }
}
