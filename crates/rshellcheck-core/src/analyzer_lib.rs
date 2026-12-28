//! Port of `ShellCheck.AnalyzerLib`: the check-authoring API and shared context.
//!
//! Haskell models a check as `Parameters -> Token -> Writer [TokenComment] ()`
//! and combines them monoidally into a `Checker { perScript, perToken }`.
//! Here a [`Checker`] holds vectors of tree-checks (run once on the root) and
//! node-checks (run on every node pre-order); each is a boxed closure that
//! pushes diagnostics into an output vector.

use crate::ast_lib::commands_for_locals;
use crate::ast_lib::executable_from_shebang;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_def;
use crate::ast_lib::get_literal_string_ext;
use crate::ast_lib::get_word_parts;
use crate::ast_lib::is_annotation_ignoring_code;
use crate::ast_lib::is_closing_file_op;
use crate::ast_lib::is_flag;
use crate::ast_lib::is_only_redirection;
use crate::ast_lib::oversimplify;
use crate::ast_lib::oversimplify_concat;
use crate::ast_lib::script_shebang;
use crate::data::FLAG_DEFINITIONS;
use crate::facts::control_flow::CFGParameters;
use crate::facts::control_flow::InternalError;
use crate::facts::data_flow::CFGAnalysis;
use crate::facts::data_flow::analyze_control_flow_as;
use crate::facts::last_commands::LastCommands;
use crate::idhash::IdMap;
use crate::interface::Code;
use crate::interface::Comment;
use crate::interface::ExtendedAnalysisMode;
use crate::interface::Fix;
use crate::interface::PositionMap;
use crate::interface::Severity;
use crate::interface::Shell;
use crate::interface::TokenComment;
use crate::script::tree::Annotation;
use crate::script::tree::AssignmentMode;
use crate::script::tree::ConditionType;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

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
    fix_depths: std::cell::RefCell<IdMap<Id, i32>>,
    /// Maps an id to the first answer `isQuoteFreeContext` gives on the path
    /// from that token to the root. [`is_quote_free`] fills it.
    pub(crate) quote_free_contexts: std::cell::RefCell<IdMap<Id, bool>>,
    /// The same map for `strict = True`.
    pub(crate) strict_quote_free_contexts: std::cell::RefCell<IdMap<Id, bool>>,
    /// Maps the id of a `&&` or `||` list to its [`Parameters::list_head`].
    list_heads: std::cell::RefCell<IdMap<Id, Token>>,
    /// Maps the id of a command that has assignments only to the substitution whose status it
    /// returns. The check for SC2164 fills it.
    pub(crate) status_substitutions: std::cell::RefCell<IdMap<Id, Option<Id>>>,
    /// [`Parameters::function_names`] fills it.
    function_names: std::cell::OnceCell<std::collections::HashSet<String>>,
    /// [`Parameters::placed`] fills it.
    placed: std::cell::OnceCell<Vec<Placed>>,
    /// [`Parameters::associative_arrays`] fills it.
    associative_arrays: std::cell::OnceCell<std::collections::HashSet<String>>,
}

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
    /// See [`Dialect::keeps_errexit_in_a_substitution`].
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

/// A shell option that `Parameters` records for the whole script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellOption {
    /// `set -e`.
    SetE,
    /// `set -o pipefail`.
    Pipefail,
    /// `shopt -s inherit_errexit`, or a shell that works like that.
    InheritErrexit,
    /// `set -f` or `set -o noglob`.
    Noglob,
    /// `shopt -s execfail`, or a shell that works like that.
    Execfail,
    /// `set -a` or `set -o allexport`.
    Allexport,
}

/// The set of `ShellOption`s that hold for a script.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShellOptions(u8);

impl ShellOptions {
    const fn bit(option: ShellOption) -> u8 {
        1 << option as u8
    }

    /// Whether `option` holds.
    #[must_use]
    pub const fn has(self, option: ShellOption) -> bool {
        self.0 & Self::bit(option) != 0
    }

    /// This set, with `option` added when `on` holds.
    #[must_use]
    pub const fn with(self, option: ShellOption, on: bool) -> Self {
        if on {
            Self(self.0 | Self::bit(option))
        } else {
            self
        }
    }
}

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

impl Parameters {
    /// The names of the functions that the script defines.
    pub(crate) fn function_names(&self) -> &std::collections::HashSet<String> {
        self.function_names.get_or_init(|| {
            let mut names = std::collections::HashSet::new();
            self.root.visit_preorder(&mut |t| {
                if let InnerToken::T_Function { name, .. } = &*t.inner {
                    names.insert(name.clone());
                }
            });
            names
        })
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

/// A check pushes `TokenComment`s into this sink via the emit helpers.
pub type Out = Vec<TokenComment>;

/// `makeComment`.
#[must_use]
pub fn make_comment(severity: Severity, id: Id, code: Code, note: &str) -> TokenComment {
    TokenComment {
        id,
        comment: Comment {
            severity,
            code,
            message: note.to_string(),
        },
        fix: None,
    }
}

/// `makeCommentWithFix`.
#[must_use]
pub fn make_comment_with_fix(
    severity: Severity,
    id: Id,
    code: Code,
    note: &str,
    fix: Fix,
) -> TokenComment {
    TokenComment {
        id,
        comment: Comment {
            severity,
            code,
            message: note.to_string(),
        },
        // "If fix is empty, pretend it wasn't there" -- a check that decides it
        // cannot suggest a rewrite passes `fixWith []`, and that must read as no
        // fix at all, not as a fix with nothing in it.
        fix: if fix.replacements.is_empty() {
            None
        } else {
            Some(fix)
        },
    }
}

/// `err`: emit a `ErrorC` comment.
pub fn err(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::ErrorC, id, code, note));
}
/// `warn`: emit a `WarningC` comment.
pub fn warn(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::WarningC, id, code, note));
}
/// `info`: emit a `InfoC` comment.
pub fn info(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::InfoC, id, code, note));
}
/// `style`: emit a `StyleC` comment.
pub fn style(out: &mut Out, id: Id, code: Code, note: &str) {
    out.push(make_comment(Severity::StyleC, id, code, note));
}
/// `errWithFix`: emit a `ErrorC` comment with a fix.
pub fn err_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(Severity::ErrorC, id, code, note, fix));
}
/// `warnWithFix`: emit a `WarningC` comment with a fix.
pub fn warn_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(
        Severity::WarningC,
        id,
        code,
        note,
        fix,
    ));
}
/// `infoWithFix`: emit a `InfoC` comment with a fix.
pub fn info_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(Severity::InfoC, id, code, note, fix));
}
/// `styleWithFix`: emit a `StyleC` comment with a fix.
pub fn style_with_fix(out: &mut Out, id: Id, code: Code, note: &str, fix: Fix) {
    out.push(make_comment_with_fix(Severity::StyleC, id, code, note, fix));
}

// fix construction (from ShellCheck.Analytics)

use crate::interface::InsertionPoint;
use crate::interface::Position;
use crate::interface::Replacement;

/// Precedence = length of the parent path (getPath) from the token to the root,
/// counting the token itself. Higher precedence is applied first.
///
/// Each call climbs to the first ancestor with a known depth and records the
/// depth of every token it passed.
fn fix_depth(params: &Parameters, id: Id) -> i32 {
    let mut depths = params.fix_depths.borrow_mut();
    let mut chain = Vec::new();
    let mut cur = id;
    // A token without a parent entry has a path of length one, like the root.
    let mut depth = loop {
        if let Some(&known) = depths.get(&cur) {
            break known;
        }
        chain.push(cur);
        match params.parent_map.get(&cur) {
            Some(&up) => cur = up,
            None => break 0,
        }
    };
    while let Some(id) = chain.pop() {
        depth += 1;
        depths.insert(id, depth);
    }
    depth
}

/// `replaceStart id params n r`: replace `n` columns at the token's start.
#[must_use]
pub fn replace_start(params: &Parameters, id: Id, n: i64, r: &str) -> Replacement {
    let (start, _) = params.token_positions.get(&id).cloned().unwrap_or_default();
    let new_end = Position {
        column: start.column + n,
        ..start.clone()
    };
    Replacement {
        start,
        end: new_end,
        string: r.to_string(),
        precedence: fix_depth(params, id),
        insertion_point: InsertionPoint::InsertAfter,
    }
}

/// `replaceEnd id params n r`: replace `n` columns at the token's end.
#[must_use]
pub fn replace_end(params: &Parameters, id: Id, n: i64, r: &str) -> Replacement {
    let (_, end) = params.token_positions.get(&id).cloned().unwrap_or_default();
    let new_start = Position {
        column: end.column - n,
        ..end.clone()
    };
    Replacement {
        start: new_start,
        end,
        string: r.to_string(),
        precedence: fix_depth(params, id),
        insertion_point: InsertionPoint::InsertBefore,
    }
}

/// `replaceToken id params r`: replace the whole token span.
#[must_use]
pub fn replace_token(params: &Parameters, id: Id, r: &str) -> Replacement {
    let (start, end) = params.token_positions.get(&id).cloned().unwrap_or_default();
    Replacement {
        start,
        end,
        string: r.to_string(),
        precedence: fix_depth(params, id),
        insertion_point: InsertionPoint::InsertBefore,
    }
}

/// `fixWith`.
#[must_use]
pub const fn fix_with(replacements: Vec<Replacement>) -> Fix {
    Fix { replacements }
}

/// A single tree- or node-level check: `Parameters -> Token -> Writer [TokenComment] ()`.
///
/// A check over one token: Haskell's `Parameters -> Token -> Writer [TokenComment] ()`.
/// Plain functions and closures implement it directly; `CommandCheck` and
/// `ForShell` implement it with their dispatch in front.
pub trait Check {
    /// Whether this check applies to a node kind. This must depend only on
    /// the enum variant, never its fields: dispatch caches it by discriminant.
    fn accepts_kind(&self, _kind: &InnerToken) -> bool {
        true
    }

    /// Run the check on `t`, pushing its comments into `out`.
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out);
}

impl<F: Fn(&Parameters, &Token, &mut Out)> Check for F {
    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        self(params, t, out);
    }
}

struct KindCheck<C> {
    accepts: fn(&InnerToken) -> bool,
    check: C,
}

impl<C: Check> Check for KindCheck<C> {
    fn accepts_kind(&self, kind: &InnerToken) -> bool {
        (self.accepts)(kind)
    }

    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        self.check.run(params, t, out);
    }
}

/// A boxed [`Check`].
pub type CheckFn = Box<dyn Check>;

/// `ShellCheck.AnalyzerLib.Checker` — a set of tree- and node-level checks.
#[derive(Default)]
pub struct Checker {
    /// `perScript`: checks run once on the root.
    pub tree_checks: Vec<CheckFn>,
    /// `perToken`: checks run on every node.
    pub node_checks: Vec<CheckFn>,
}

impl Checker {
    /// `mempty`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a tree check.
    pub fn tree<C: Check + 'static>(&mut self, c: C) {
        self.tree_checks.push(Box::new(c));
    }

    /// Add a node check.
    pub fn node<C: Check + 'static>(&mut self, c: C) {
        self.node_checks.push(Box::new(c));
    }

    /// Add a check restricted to enum variants. `accepts` must ignore fields.
    pub fn node_for<C: Check + 'static>(&mut self, accepts: fn(&InnerToken) -> bool, check: C) {
        self.node(KindCheck { accepts, check });
    }

    /// `<>`: append the checks of `other`.
    pub fn merge(&mut self, mut other: Self) {
        self.tree_checks.append(&mut other.tree_checks);
        self.node_checks.append(&mut other.node_checks);
    }
}

/// `runChecker`: run tree checks on the root, then node checks on every node.
#[must_use]
pub fn run_checker(params: &Parameters, checker: &Checker) -> Out {
    let mut out = Out::new();
    for c in &checker.tree_checks {
        c.run(params, &params.root, &mut out);
    }
    if !checker.node_checks.is_empty() {
        let mut dispatch = crate::idhash::IdMap::default();
        params.root.visit_preorder(&mut |t| {
            let checks = dispatch
                .entry(std::mem::discriminant(&*t.inner))
                .or_insert_with(|| {
                    checker
                        .node_checks
                        .iter()
                        .filter(|c| c.accepts_kind(&t.inner))
                        .collect::<Vec<_>>()
                });
            for c in checks {
                c.run(params, t, &mut out);
            }
        });
    }
    out
}

// context construction

/// `determineShell`: derive the shell from the shebang / shell override, else
/// the fallback, else Bash.
#[must_use]
pub fn determine_shell(fallback: Option<Shell>, root: &Token) -> Shell {
    determine_dialect(fallback, root).floor()
}

/// `determineShell` over every [`Dialect`]: the `shell=` directive or shebang
/// names one, else the fallback, else Bash.
#[must_use]
pub fn determine_dialect(fallback: Option<Shell>, root: &Token) -> Dialect {
    named_dialect(root)
        .or_else(|| fallback.map(Dialect::from))
        .unwrap_or(Dialect::Bash)
}

/// The dialect the script's first `shell=` directive, else its shebang, names.
#[must_use]
pub fn named_dialect(root: &Token) -> Option<Dialect> {
    Dialect::from_name(&get_candidate(root))
}

/// The shell that the script's first `shell=` directive, else its shebang, names. Empty where
/// neither names one.
#[must_use]
pub fn get_candidate(mut t: &Token) -> String {
    loop {
        t = match &*t.inner {
            InnerToken::T_Script { shebang, .. } => return from_shebang(shebang),
            InnerToken::T_Annotation { annotations, token } => {
                for a in annotations {
                    if let Annotation::ShellOverride(s) = a {
                        return s.clone();
                    }
                }
                token
            }
            _ => return String::new(),
        };
    }
}

fn from_shebang(shebang: &Token) -> String {
    if let InnerToken::T_Literal(s) = &*shebang.inner {
        executable_from_shebang(s)
    } else {
        String::new()
    }
}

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

/// `isOptionSet`: Detect shell option (`set -o errexit`, `shopt -o -s errexit`,
/// `set -e`, `#!/bin/sh -e`).
///
/// This is a hack that does not account for flow control, but helps disable
/// certain warnings.
#[must_use]
pub fn is_option_set(
    dialect: Dialect,
    long_opt: &str,
    short_opt: Option<char>,
    root: &Token,
) -> bool {
    let mut found = short_opt.is_some_and(|flag| {
        script_shebang(root).is_some_and(|line| shebang_has_short_flag(line, flag))
    });
    root.visit_preorder(&mut |t| {
        found = found
            || matches!(&*t.inner, InnerToken::T_SimpleCommand { .. })
                && option_switch(dialect, t, long_opt, short_opt) == Some(true);
    });
    found
}

/// Whether a command turns a shell option on (`set -o errexit`, `set -e`, `shopt -s lastpipe`) or off
/// (`set +o errexit`, `set +e`, `shopt -u lastpipe`).
pub(crate) fn option_switch(
    dialect: Dialect,
    t: &Token,
    long_opt: &str,
    short_opt: Option<char>,
) -> Option<bool> {
    match command_name_and_token(false, t).0.as_deref() {
        Some("set") => {
            let (options, _) = read_set(dialect, effective_arguments(t));
            let switched = |option: &SetOption| {
                let is_it = match &option.name {
                    Some(name) => dialect.names_an_option(name, long_opt)?,
                    None => (short_opt == Some(option.letter)).then_some(true)?,
                };
                Some(is_it == option.is_on)
            };
            options.iter().rev().find_map(switched)
        }
        Some("shopt") if oversimplify(t).iter().any(|word| word == long_opt) => {
            let flags = get_all_flags(t);
            let has = |flag: &str| flags.iter().any(|(_, f)| f == flag);
            if has("s") {
                Some(true)
            } else {
                has("u").then_some(false)
            }
        }
        _ => None,
    }
}

/// `shebangRegex c`, the pattern `[[:space:]]-[^-]*c`: a whitespace
/// character, a dash, and `flag` before the next dash.
pub(crate) fn shebang_has_short_flag(shebang: &str, flag: char) -> bool {
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c');
    let mut chars = shebang.chars();
    while let Some(c) = chars.next() {
        let mut rest = chars.clone();
        if is_space(c)
            && rest.next() == Some('-')
            && rest.take_while(|&c| c != '-').any(|c| c == flag)
        {
            return true;
        }
    }
    false
}

/// `containsNoglob`.
#[must_use]
pub fn contains_noglob(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "noglob", Some('f'), root)
}

/// `containsPipefail`.
#[must_use]
pub fn contains_pipefail(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "pipefail", None, root)
}

/// `containsExecfail`.
#[must_use]
pub fn contains_execfail(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "execfail", None, root)
}

/// `containsInheritErrexit`.
#[must_use]
pub fn contains_inherit_errexit(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "inherit_errexit", None, root)
}

/// `containsPosix`.
#[must_use]
pub fn contains_posix(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "posix", None, root)
}

/// `getFlagsUntil stopCondition`: turn a simple command's arguments into
/// `(token, flag)` pairs the way `ASTLib` does — `-avz` yields `a`, `v`, `z`;
/// `--bar=baz` yields `bar`; a non-flag argument yields `""`. From the first
/// argument satisfying `stop` onward, everything (that argument included) is
/// a non-flag, so for `get_all_flags` nothing at or after `--` is a flag.
/// Argument text comes from `oversimplify`, as in Haskell.
pub(crate) fn get_flags_until<'a>(
    stop: &dyn Fn(&str) -> bool,
    t: &'a Token,
) -> Vec<(&'a Token, String)> {
    get_flags_until_args(stop, arguments(t))
}

/// The body of `getFlagsUntil` over an already-extracted argument list, for
/// checks that (like `checkCommand`'s `builtin x ..` rewrite) operate on a
/// word slice rather than the `T_SimpleCommand` token.
pub(crate) fn get_flags_until_args<'a>(
    stop: &dyn Fn(&str) -> bool,
    args: &'a [Token],
) -> Vec<(&'a Token, String)> {
    let texts: Vec<(&Token, String)> = args.iter().map(|x| (x, oversimplify(x).concat())).collect();
    let split = texts
        .iter()
        .position(|(_, s)| stop(s))
        .unwrap_or(texts.len());
    let mut out = Vec::new();
    for (x, s) in &texts[..split] {
        if let Some(arg) = s.strip_prefix("--") {
            out.push((*x, arg.split('=').next().unwrap_or("").to_string()));
        } else if let Some(group) = s.strip_prefix('-') {
            for c in group.chars() {
                out.push((*x, c.to_string()));
            }
        } else {
            out.push((*x, String::new()));
        }
    }
    for (x, _) in &texts[split..] {
        out.push((*x, String::new()));
    }
    out
}

/// `getAllFlags`: all flags in the GNU way, up until `--`.
pub(crate) fn get_all_flags(t: &Token) -> Vec<(&Token, String)> {
    get_flags_until(&|s| s == "--", t)
}

/// Whether a command makes the variables that it names local to a function.
pub(crate) fn makes_local(params: &Parameters, command: &Token) -> bool {
    get_command_name(command).is_some_and(|name| {
        path_iter(params, command)
            .any(|parent| commands_for_locals(params.dialect, parent).contains(&name.as_str()))
    }) && !has_flag(command, "g")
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

/// `containsErrexit`: does the script enable errexit anywhere?
#[must_use]
pub fn contains_set_e(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "errexit", Some('e'), root)
}

/// `containsAllexport`.
#[must_use]
pub fn contains_allexport(dialect: Dialect, root: &Token) -> bool {
    is_option_set(dialect, "allexport", Some('a'), root)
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
    let has_inherit_errexit = dialect.keeps_errexit_in_a_substitution()
        || dialect.has_shopt() && contains_inherit_errexit(dialect, &root)
        // POSIX mode enables inherit_errexit by default in Bash.
        || dialect == Dialect::Bash && contains_posix(dialect, &root);
    let last_commands = LastCommands::of(dialect, &root);
    // `hasExecfail`, computed here once as upstream does. `checkSpuriousExec`
    // consults it on every node, and `isOptionSet` walks the whole tree.
    let has_execfail =
        dialect == Dialect::Brush || dialect == Dialect::Bash && contains_execfail(dialect, &root);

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
        match analyze_control_flow(cf_params, dialect, &root) {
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
        function_names: std::cell::OnceCell::default(),
        placed: std::cell::OnceCell::default(),
        associative_arrays: std::cell::OnceCell::default(),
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

fn analyze_control_flow(
    params: CFGParameters,
    dialect: Dialect,
    root: &Token,
) -> Result<CFGAnalysis, InternalError> {
    #[cfg(test)]
    if let Some(error) = INJECTED_DATAFLOW_ERROR.with(std::cell::Cell::take) {
        return Err(error);
    }
    analyze_control_flow_as(params, dialect, root)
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

// Shared AST helpers for the dataflow checks (SC2154/SC2034/SC2086)
// Ported from ShellCheck.ASTLib / ShellCheck.AnalyzerLib / ShellCheck.Data.

use crate::facts::control_flow::get_braced_modifier;
use crate::facts::control_flow::get_braced_reference;
use crate::facts::control_flow::get_bsd_opts as cfg_get_bsd_opts;
use crate::facts::control_flow::get_generic_opts as cfg_get_generic_opts;
use crate::facts::control_flow::get_gnu_opts as cfg_get_gnu_opts;
use crate::facts::control_flow::get_index_references;
use crate::facts::control_flow::get_offset_references;
use crate::facts::control_flow::is_variable_char;
use crate::facts::control_flow::is_variable_name;

/// `getPrintfFormats` from `ShellCheck.Checks.Commands`: the format string's
/// conversions as a string of type characters, `*` for each argument-consuming
/// width/precision — e.g. `"Hello %s"` -> `"s"`, `"%(%s)T %0*d\n"` -> `"T*d"`.
pub(crate) fn get_printf_formats(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    get_formats(&cs)
}

/// `getFormats`, with `regexBasedGetFormats` folded in.
///
/// Both Haskell functions read a piece, recurse on the rest of the string
/// and prepend the piece. This loop appends each piece as it reads it,
/// which gives the same order.
fn get_formats(mut cs: &[char]) -> String {
    let mut out = String::new();
    while let Some(&c) = cs.first() {
        if c != '%' {
            cs = &cs[1..];
            continue;
        }
        if cs.get(1) == Some(&'%') {
            cs = &cs[2..];
            continue;
        }
        if cs.get(1) == Some(&'(') {
            let rest = &cs[2..];
            if let Some(pos) = rest.iter().position(|&c| c == ')')
                && pos + 1 < rest.len()
            {
                out.push(rest[pos + 1]);
                cs = &rest[pos + 2..];
                continue;
            }
            break;
        }
        // regexBasedGetFormats
        let rest = &cs[1..];
        if let Some((width_star, prec_star, typ, remaining)) = match_format_re(rest) {
            if width_star {
                out.push('*');
            }
            if prec_star {
                out.push('*');
            }
            out.push(typ);
            cs = remaining;
        } else {
            out.extend(rest.iter().take(1));
            cs = rest;
        }
    }
    out
}

const PRINTF_TYPE_CHARS: &str = "diouxXfFeEgGaAcsbqQSC";

/// Manual match of
/// `^#?-?\+? ?0?(\*|\d*)\.?(\d*|\*)(hh|h|l|ll|q|L|j|z|Z|t)?([diouxXfFeEgGaAcsbqQSC])((\n|.)*)`
/// Returns (`width_is_star`, `precision_is_star`, `type_char`, `remaining_after_type`).
fn match_format_re(rest: &[char]) -> Option<(bool, bool, char, &[char])> {
    let mut i = 0usize;
    // flags: #? -? +? space? 0?  (each optional, fixed order)
    if rest.get(i) == Some(&'#') {
        i += 1;
    }
    if rest.get(i) == Some(&'-') {
        i += 1;
    }
    if rest.get(i) == Some(&'+') {
        i += 1;
    }
    if rest.get(i) == Some(&' ') {
        i += 1;
    }
    if rest.get(i) == Some(&'0') {
        i += 1;
    }
    // width: (\*|\d*)
    let width_star;
    if rest.get(i) == Some(&'*') {
        width_star = true;
        i += 1;
    } else {
        width_star = false;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
    }
    // \.?
    if rest.get(i) == Some(&'.') {
        i += 1;
    }
    // precision: (\d*|\*) — '*' only via backtracking; equivalently, '*' here is star.
    let prec_star;
    if rest.get(i) == Some(&'*') {
        prec_star = true;
        i += 1;
    } else {
        prec_star = false;
        while rest.get(i).is_some_and(char::is_ascii_digit) {
            i += 1;
        }
    }
    // length modifier (hh|h|l|ll|q|L|j|z|Z|t)? — greedy, but only if a type char
    // then follows (regex backtracking). Alternation preference order preserved.
    let type_at = |j: usize| -> Option<char> {
        rest.get(j)
            .copied()
            .filter(|c| PRINTF_TYPE_CHARS.contains(*c))
    };
    let mods = ["hh", "h", "l", "ll", "q", "L", "j", "z", "Z", "t"];
    let mut chosen_len = 0usize;
    for m in mods {
        let mc: Vec<char> = m.chars().collect();
        if i + mc.len() <= rest.len()
            && rest[i..i + mc.len()] == mc[..]
            && type_at(i + mc.len()).is_some()
        {
            chosen_len = mc.len();
            break;
        }
    }
    let type_pos = i + chosen_len;
    let typ = type_at(type_pos)?;
    Some((width_star, prec_star, typ, &rest[type_pos + 1..]))
}

/// `getWordParts`.
pub(crate) fn word_parts(t: &Token) -> Vec<&Token> {
    get_word_parts(t)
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

// command-name resolution

/// `getCommand`.
pub(crate) fn get_command(mut t: &Token) -> Option<&Token> {
    loop {
        t = match &*t.inner {
            InnerToken::T_Redirecting { cmd, .. } => cmd,
            InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => return Some(t),
            InnerToken::T_Annotation { token, .. } => token,
            _ => return None,
        };
    }
}

pub(crate) fn get_effective_command_token<'a>(s: &str, args: &'a [Token]) -> Option<&'a Token> {
    let first_arg = || -> Option<&'a Token> {
        let arg = args.first()?;
        if is_flag(arg) { None } else { Some(arg) }
    };
    match s {
        "busybox" | "builtin" | "command" | "run" => first_arg(),
        "exec" => {
            let opts = cfg_get_bsd_opts("cla:", args)?;
            let (_, (t, _)) = opts.into_iter().find(|(name, _)| name.is_empty())?;
            // find the token in args by identity
            args.iter().find(|x| x.id() == t.id())
        }
        _ => None,
    }
}

pub(crate) fn get_command_name_and_token(direct: bool, t: &Token) -> (Option<String>, &Token) {
    let (name, token) = command_name_and_token(direct, t);
    (name.map(std::borrow::Cow::into_owned), token)
}

/// [`get_command_name_and_token`], with the name borrowed from the tree when
/// the command word is a single literal.
fn command_name_and_token(direct: bool, t: &Token) -> (Option<std::borrow::Cow<'_, str>>, &Token) {
    if let Some(cmd) = get_command(t)
        && let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner
        && let Some((w, rest)) = words.split_first()
        && let Some(s) = literal_text(w)
    {
        if !direct && let Some(actual) = get_effective_command_token(&s, rest) {
            return (literal_text(actual), actual);
        }
        return (Some(s), w);
    }
    (None, t)
}

/// `getLiteralString w`, borrowed from the tree when `w` is a word of one
/// plain literal.
fn literal_text(w: &Token) -> Option<std::borrow::Cow<'_, str>> {
    if let InnerToken::T_NormalWord(parts) = &*w.inner
        && let [part] = parts.as_slice()
        && let InnerToken::T_Literal(s)
        | InnerToken::T_SingleQuoted(s)
        | InnerToken::T_ParamSubSpecialChar(s) = &*part.inner
    {
        return Some(std::borrow::Cow::Borrowed(s));
    }
    get_literal_string(w).map(std::borrow::Cow::Owned)
}

/// `getCommandName`.
pub(crate) fn get_command_name(t: &Token) -> Option<String> {
    get_command_name_and_token(false, t).0
}

/// `getCommandTokenOrThis`.
pub(crate) fn get_command_token_or_this(t: &Token) -> &Token {
    command_name_and_token(false, t).1
}

/// `getCommandBasename`.
pub(crate) fn get_command_basename(t: &Token) -> Option<String> {
    command_name_and_token(false, t)
        .0
        .map(|s| s.rsplit('/').next().unwrap_or(&s).to_string())
}

/// `isCommandMatch`.
pub(crate) fn is_command_match(t: &Token, matcher: impl Fn(&str) -> bool) -> bool {
    command_name_and_token(false, t)
        .0
        .is_some_and(|s| matcher(&s))
}

/// `isCommand token str` (also matches `/usr/bin/str`).
pub(crate) fn is_command(t: &Token, str: &str) -> bool {
    is_command_match(t, |cmd| {
        cmd.strip_suffix(str)
            .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
    })
}

/// The flags of `getAllFlags`, for the words of a command.
fn command_flag_strings(words: &[Token]) -> Vec<String> {
    let arguments = words.get(1..).unwrap_or_default();
    get_flags_until_args(&|s| s == "--", arguments)
        .into_iter()
        .map(|(_, flag)| flag)
        .collect()
}

// predicates for SC2086

/// `isCountingReference` — `${#var}`.
pub(crate) fn is_counting_reference(t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => oversimplify_concat(op).starts_with('#'),
        _ => false,
    }
}

/// `isQuotedAlternativeReference` — `${x:+..}` / `${x[i]:+..}`.
pub(crate) fn is_quoted_alternative_reference(dialect: Dialect, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { op, .. } => {
            let m = get_braced_modifier(dialect, &oversimplify_concat(op));
            // (^|\]):?\+
            if m.starts_with('+') || m.starts_with(":+") {
                return true;
            }
            let b: Vec<char> = m.chars().collect();
            for i in 0..b.len() {
                if b[i] == ']' {
                    let mut j = i + 1;
                    if j < b.len() && b[j] == ':' {
                        j += 1;
                    }
                    if j < b.len() && b[j] == '+' {
                        return true;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

/// `usedAsCommandName`.
pub(crate) fn used_as_command_name(params: &Parameters, token: &Token) -> bool {
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    use InnerToken::T_SimpleCommand;
    let mut current_id = token.id();
    let mut node = params.parent(token);
    while let Some(t) = node {
        match &*t.inner {
            T_NormalWord(list) if list.len() == 1 && list[0].id() == current_id => {
                current_id = t.id();
                node = params.parent(t);
            }
            T_DoubleQuoted(list) if list.len() == 1 && list[0].id() == current_id => {
                current_id = t.id();
                node = params.parent(t);
            }
            T_SimpleCommand { words, .. } if !words.is_empty() => {
                return words[0].id() == current_id
                    || get_command_token_or_this(t).id() == current_id;
            }
            _ => return false,
        }
    }
    false
}

/// `isParamTo tree cmd t`.
pub(crate) fn is_param_to(params: &Parameters, cmd: &str, t: &Token) -> bool {
    let mut cur = t;
    loop {
        let Some(parent) = params.parent(cur) else {
            return false;
        };
        match &*parent.inner {
            InnerToken::T_SingleQuoted(_)
            | InnerToken::T_DoubleQuoted(_)
            | InnerToken::T_NormalWord(_) => {
                cur = parent;
            }
            InnerToken::T_SimpleCommand { .. } | InnerToken::T_Redirecting { .. } => {
                return is_command(parent, cmd);
            }
            _ => return false,
        }
    }
}

// isQuoteFree (parent-context walk, non-strict)

pub(crate) fn is_quote_free(params: &Parameters, t: &Token) -> bool {
    is_quote_free_element(params, t)
        || params.first_decision(&params.quote_free_contexts, params.parent(t), |a| {
            is_quote_free_context(params, a)
        })
}

pub(crate) fn is_quote_free_element(params: &Parameters, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_Assignment { .. } => assignment_is_quoting(params, t),
        InnerToken::T_FdRedirect { .. } => true,
        _ => false,
    }
}

pub(crate) fn is_quote_free_context(params: &Parameters, t: &Token) -> Option<bool> {
    use InnerToken::T_Arithmetic;
    use InnerToken::T_Assignment;
    use InnerToken::T_CaseExpression;
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarDoubleQuoted;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_ForIn;
    use InnerToken::T_HereDoc;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SelectIn;
    use InnerToken::TA_Sequence;
    use InnerToken::TC_Binary;
    use InnerToken::TC_Nullary;
    use InnerToken::TC_Unary;
    match &*t.inner {
        TC_Nullary {
            typ: ConditionType::DoubleBracket,
            ..
        }
        | TC_Unary {
            typ: ConditionType::DoubleBracket,
            ..
        }
        | TC_Binary {
            typ: ConditionType::DoubleBracket,
            ..
        }
        | TA_Sequence(_)
        | T_Arithmetic(_)
        | T_DollarArithmetic(_)
        | T_DoubleQuoted(_)
        | T_DollarDoubleQuoted(_)
        | T_CaseExpression { .. }
        | T_HereDoc { .. }
        | T_DollarBraced { .. }
        | T_ForIn { .. }
        | T_SelectIn { .. } => Some(true),
        T_Assignment { .. } => Some(assignment_is_quoting(params, t)),
        T_Redirecting { .. } => Some(false),
        _ => None,
    }
}

pub(crate) fn assignment_is_quoting(params: &Parameters, assign: &Token) -> bool {
    !params.dialect.splits_the_assignments_of_a_command()
        || !is_assignment_param_to_command(params, assign)
}

pub(crate) fn is_assignment_param_to_command(params: &Parameters, assign: &Token) -> bool {
    if let Some(parent) = params.parent(assign)
        && let InnerToken::T_SimpleCommand { words, .. } = &*parent.inner
        && !words.is_empty()
    {
        return words[1..].iter().any(|w| w.id() == assign.id());
    }
    false
}

// Levenshtein distance (`dist`)

pub(crate) fn dist(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur = vec![0usize; m + 1];
    for i in 1..=n {
        cur[0] = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[m]
}

// getVariablesFromLiteral(Token)

/// The group of each match of `\$\{?([A-Za-z0-9_]+)`, with the letters of the dialect.
fn get_variables_from_literal(dialect: Dialect, s: &str) -> Vec<String> {
    s.split('$')
        .skip(1)
        .map(|rest| {
            let name = rest.strip_prefix('{').unwrap_or(rest);
            let takes_all = name != rest || dialect.takes_letters_outside_ascii_without_braces();
            name.chars()
                .take_while(|c| (takes_all || c.is_ascii()) && is_variable_char(dialect, *c))
                .collect()
        })
        .filter(|name: &String| !name.is_empty())
        .collect()
}

fn get_variables_from_literal_token(dialect: Dialect, t: &Token) -> Vec<String> {
    get_variables_from_literal(dialect, &get_literal_string_def(" ", t))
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

/// The parent of `t` in `parentMap`.
fn parent_of<'a>(
    parent_map: &IdMap<Id, Id>,
    id_map: &'a IdMap<Id, Token>,
    t: &Token,
) -> Option<&'a Token> {
    id_map.get(parent_map.get(&t.id())?)
}

#[derive(Clone)]
enum DefCtor {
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
fn data_type_from(def: &DefCtor, value: &Token) -> DataType {
    let ctor = if matches!(&*value.inner, InnerToken::T_Array(_)) {
        DefCtor::Arr
    } else {
        def.clone()
    };
    apply_def(&ctor, DataSource::SourceFrom(vec![value.clone()]))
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

/// `leadType`: the scope that `t` opens. `parent` looks up the parent of `t`.
pub(crate) fn lead_type<'a>(
    parent: impl FnOnce() -> Option<&'a Token>,
    last_commands: &LastCommands,
    t: &Token,
) -> Scope {
    use InnerToken::T_Backgrounded;
    use InnerToken::T_Backticked;
    use InnerToken::T_BatsTest;
    use InnerToken::T_CoProcBody;
    use InnerToken::T_DollarExpansion;
    use InnerToken::T_KshCoprocess;
    use InnerToken::T_Redirecting;
    use InnerToken::T_Subshell;
    let s = |x: &str| Scope::SubshellScope(x.to_string());
    match &*t.inner {
        T_DollarExpansion(_) => s("$(..) expansion"),
        T_Backticked(_) => s("`..` expansion"),
        T_Backgrounded(_) => s("backgrounding &"),
        T_KshCoprocess(_) => s("backgrounding |&"),
        T_Subshell(_) => s("(..) group"),
        T_BatsTest { .. } => s("@bats test"),
        InnerToken::T_Function { .. } | InnerToken::T_AnonymousFunction { .. } => {
            Scope::FunctionScope
        }
        T_CoProcBody(_) => s("coproc"),
        T_Redirecting { .. } => {
            if causes_subshell(parent(), last_commands, t) {
                s("pipeline")
            } else {
                Scope::NoneScope
            }
        }
        _ => Scope::NoneScope,
    }
}

fn causes_subshell(parent: Option<&Token>, last_commands: &LastCommands, t: &Token) -> bool {
    parent.is_some_and(|parent| match &*parent.inner {
        InnerToken::T_Pipeline { commands, .. } => {
            commands.len() >= 2
                && !(commands.last().map(Token::id) == Some(t.id())
                    && last_commands.run_in_the_shell(parent.id()))
        }
        _ => false,
    })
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
            if crate::data::ARITHMETIC_ASSIGNMENT_OPS.contains(&op.as_str())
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

/// An option that `set` turns on or off: `e`, or `errexit` behind an `o`.
struct SetOption {
    is_on: bool,
    letter: char,
    name: Option<String>,
}

/// The options in the arguments of `set`, and then the words that become `$1`, `$2` and so on. Those
/// stay as they are for none.
fn read_set(dialect: Dialect, mut words: &[Token]) -> (Vec<SetOption>, Option<&[Token]>) {
    let mut options = Vec::new();
    while let Some((word, rest)) = words.split_first() {
        let text = oversimplify_concat(word);
        let Some(letters) = text.strip_prefix(['-', '+']) else {
            return (options, Some(words));
        };
        words = rest;
        if text == "--" {
            return (options, Some(words));
        }
        if letters.is_empty() {
            return (options, Some(words).filter(|words| !words.is_empty()));
        }
        if let Some(name) = letters.strip_prefix('-') {
            if !dialect.has_set_with_long_options() {
                break;
            }
            options.push(SetOption {
                is_on: text.starts_with('-'),
                letter: 'o',
                name: Some(name.to_string()),
            });
            continue;
        }
        for letter in letters.chars() {
            let behind = words.split_first().filter(|_| letter == 'o');
            let mut name = behind.map(|(name, _)| oversimplify_concat(name));
            let is_an_option = |name: &String| name.starts_with(['-', '+']);
            if dialect.reads_an_option_behind_set_o() {
                name = name.filter(|name| !is_an_option(name));
            }
            if let Some((_, rest)) = behind.filter(|_| name.is_some()) {
                words = rest;
            }
            let of_a_name = name.as_ref().and_then(|name| {
                let mut letters = name.strip_prefix(['-', '+'])?.chars();
                letters.next().filter(|_| letters.next().is_none())
            });
            let of_a_name = of_a_name.filter(|_| dialect.has_letters_for_names_of_options());
            options.push(SetOption {
                is_on: text.starts_with('-'),
                letter: of_a_name.unwrap_or(letter),
                name: name.filter(|_| of_a_name.is_none()),
            });
        }
        // `set -A a x` fills the array `a` in ksh and zsh.
        if letters.contains('A') {
            return (options, None);
        }
    }
    (options, None)
}

/// The words that a `set` with these arguments makes the positional parameters, if it does.
pub(crate) fn get_set_params(dialect: Dialect, arguments: &[Token]) -> Option<&[Token]> {
    read_set(dialect, arguments).1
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
    if !crate::facts::control_flow::is_variable_name(dialect, &name) {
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
fn get_modified_variable_command(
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
    if crate::data::PROMPT_VARIABLES.contains(&name) {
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
            if crate::data::ARITHMETIC_BINARY_TEST_OPS.contains(&op.as_str()) {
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
fn get_referenced_variable_command(dialect: Dialect, base: &Token) -> Vec<(Token, Token, String)> {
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

// helpers consolidated from the check batches (ports of AnalyzerLib)

/// The words after the command name of a `T_SimpleCommand`.
pub(crate) fn arguments(t: &Token) -> &[Token] {
    match &*t.inner {
        InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => &words[1..],
        InnerToken::T_AnonymousFunction { arguments, .. } => arguments,
        _ => &[],
    }
}

/// The words behind the name that `getCommandName` gives: `-e` for `builtin set -e`.
pub(crate) fn effective_arguments(t: &Token) -> &[Token] {
    let name = get_command_token_or_this(t).id();
    let words = arguments(t);
    let at = words.iter().position(|word| word.id() == name);
    at.map_or(words, |at| &words[at + 1..])
}

/// `getClosestCommand`: nearest enclosing `T_Redirecting` on the path, stopping
/// at the enclosing `T_Script`.
pub(crate) fn get_closest_command<'a>(params: &'a Parameters, t: &'a Token) -> Option<&'a Token> {
    // `findFirst findCommand $ getPath tree t`, walking the path by reference.
    let mut cur = t;
    loop {
        match &*cur.inner {
            InnerToken::T_Redirecting { .. } => return Some(cur),
            InnerToken::T_Script { .. } => return None,
            _ => {}
        }
        cur = params.parent(cur)?;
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

/// `isUnqualifiedCommand token str` — exact command-name match.
pub(crate) fn is_unqualified_command(t: &Token, str: &str) -> bool {
    get_command_name(t).as_deref() == Some(str)
}

pub(crate) fn head_id(t: &Token) -> Id {
    match &*t.inner {
        InnerToken::T_NormalWord(list) if !list.is_empty() => list[0].id(),
        _ => t.id(),
    }
}

/// `isConfusedGlobRegex`.
pub(crate) fn is_confused_glob_regex(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    if chars.first() == Some(&'*') {
        return true;
    }
    if chars.len() == 2 && chars[1] == '*' && chars[0] != '\\' && chars[0] != '.' {
        return true;
    }
    false
}

pub(crate) fn is_sourced(params: &Parameters, t: &Token) -> bool {
    path_iter(params, t).any(|p| matches!(&*p.inner, InnerToken::T_SourceCommand { .. }))
}

/// Condition-children of a parent node, per `isCondition`'s `getConditionChildren`.
pub(crate) fn condition_children(t: &Token) -> Vec<&Token> {
    match &*t.inner {
        InnerToken::T_AndIf { lhs, .. } | InnerToken::T_OrIf { lhs, .. } => vec![lhs],
        InnerToken::T_IfExpression { clauses, .. } => {
            // concatMap (take 1 . reverse . fst) conditions
            clauses.iter().filter_map(|(cond, _)| cond.last()).collect()
        }
        InnerToken::T_WhileExpression { condition, .. }
        | InnerToken::T_UntilExpression { condition, .. } => condition.last().into_iter().collect(),
        _ => vec![],
    }
}

/// `isCondition (getPath ..)`: walking from `t` up to the root, is each node a
/// condition-child of its parent (or is any node a bats test)?
pub(crate) fn in_condition(params: &Parameters, t: &Token) -> bool {
    let mut child = t;
    loop {
        // `go _ _ T_BatsTest{} = True`: any node examined that is a bats test.
        if matches!(&*child.inner, InnerToken::T_BatsTest { .. }) {
            return true;
        }
        let Some(parent) = params.parent(child) else {
            return false;
        };
        if condition_children(parent)
            .iter()
            .any(|c| c.id() == child.id())
        {
            return true;
        }
        child = parent;
    }
}

/// `isTestCommand`.
pub(crate) fn is_test_command(mut t: &Token) -> bool {
    use InnerToken::T_Annotation;
    use InnerToken::T_Condition;
    use InnerToken::T_Pipeline;
    use InnerToken::T_Redirecting;
    use InnerToken::T_SimpleCommand;
    loop {
        t = match &*t.inner {
            T_Condition { .. } => return true,
            T_SimpleCommand { .. } => return is_command(t, "test"),
            T_Redirecting { cmd, .. } => cmd,
            T_Annotation { token, .. } => token,
            T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
            _ => return false,
        };
    }
}

/// Is the immediate parent of `t` a `T_Function`?
pub(crate) fn is_function_body(params: &Parameters, t: &Token) -> bool {
    matches!(
        params.parent(t).map(|p| &*p.inner),
        Some(InnerToken::T_Function { .. })
    )
}

/// `getLeadingFlags`: flags in the BSD way, up until the first non-flag argument or `--`.
pub(crate) fn get_leading_flags(t: &Token) -> Vec<(&Token, String)> {
    get_flags_until(&|x| x == "--" || !x.starts_with('-'), t)
}

/// checkGrepRe's `f`: walk args to find the regex argument.
pub(crate) fn find_grep_regex(args: &[Token]) -> Option<&Token> {
    let mut rest = args;
    loop {
        let (x, tail) = rest.split_first()?;
        let s = get_literal_string_def("_", x);
        if s == "--" || s == "-e" || s == "--regex" {
            return tail.first(); // Regex is *after* this
        }
        // skippable: not "--regex=" prefix and starts with "-"
        if !s.starts_with("--regex=") && s.starts_with('-') {
            rest = tail; // Regex is elsewhere
        } else {
            return Some(x); // Regex is this
        }
    }
}

pub(crate) fn simple_command_words(t: &Token) -> Option<&Vec<Token>> {
    let cmd = get_command(t)?;
    if let InnerToken::T_SimpleCommand { words, .. } = &*cmd.inner {
        Some(words)
    } else {
        None
    }
}

#[cfg(test)]
mod set_option_tests {
    //! Unit tests for `contains_set_e` / `contains_noglob` / `is_option_set`,
    //! mirroring the semantics of AnalyzerLib.hs `containsSetE`,
    //! `containsNoglob` and `isOptionSet` (flag groups via `getAllFlags`, the
    //! `--` stop, the bare-word forms, and the shebang regexes).
    use super::*;

    fn root(script: &str) -> Token {
        crate::script::parser::parse_script("test", script)
            .root
            .expect("test script parses")
    }

    #[test]
    fn set_e_flag_forms() {
        for s in [
            "set -e",
            "set -ue",
            "set -xe",
            "set -eu",
            "set -o errexit",
            "shopt -s errexit",
            "builtin set -e",
        ] {
            assert!(contains_set_e(Dialect::Bash, &root(s)), "{s}");
        }
    }

    #[test]
    fn set_with_the_name_of_an_option() {
        use Dialect::{Bash, Dash, Ksh, Mksh, Yash, Zsh};
        for (dialect, script, is_on) in [
            (Ksh, "set --errexit", true),
            (Yash, "set --errexit a", true),
            (Ksh, "set --errex -u", true),
            (Yash, "set -o errex", true),
            (Ksh, "set -o noerrexit", false),
            (Ksh, "set --noerrexit", false),
            (Ksh, "set +o noerrexit", true),
            (Zsh, "set +o noerrexit", true),
            (Bash, "set -o errex", false),
            (Zsh, "set --errexit", false),
            (Zsh, "set -o errex", false),
            // The option behind `-o` is no name in the first two.
            (Bash, "set -o -e", true),
            (Bash, "set +o -e", true),
            (Bash, "set -eo +e", false),
            (Bash, "set -o -o errexit", true),
            (Bash, "set -oo errexit nounset", true),
            (Bash, "set -o -- -e", false),
            (Ksh, "set -o -e", true),
            (Mksh, "set -o +e", true),
            (Mksh, "set +o -e", false),
            (Dash, "set -o -e", false),
            (Yash, "set -o -e", false),
            (Zsh, "set -o -e", false),
        ] {
            assert_eq!(
                contains_set_e(dialect, &root(script)),
                is_on,
                "{dialect:?} {script}"
            );
        }
    }

    #[test]
    fn set_e_shebang() {
        assert!(contains_set_e(Dialect::Bash, &root("#!/bin/bash -e\ntrue")));
        assert!(contains_set_e(
            Dialect::Bash,
            &root("#!/bin/bash -xe\ntrue")
        ));
        assert!(!contains_set_e(
            Dialect::Bash,
            &root("#!/bin/bash --posix\ntrue")
        ));
        assert!(!contains_set_e(
            Dialect::Bash,
            &root("#!/usr/bin/env bash\ntrue")
        ));
    }

    #[test]
    fn set_e_negatives() {
        for s in [
            "true",
            "set -u",
            "set -- -e",
            "set --errexit",
            "echo set -e",
            "set errexit",
            "set +o errexit",
            "shopt -u errexit",
        ] {
            assert!(!contains_set_e(Dialect::Bash, &root(s)), "{s}");
        }
    }

    #[test]
    fn noglob_forms() {
        for s in [
            "set -f",
            "set -xf",
            "set -o noglob",
            "#!/bin/sh -f\ntrue",
            "builtin set -f",
            "command set -o noglob",
        ] {
            assert!(contains_noglob(Dialect::Bash, &root(s)), "{s}");
        }
        for s in [
            "true",
            "set -- -f",
            "set -- set -f",
            "builtin set -- set -f",
            "set -e",
            "echo set -f",
            "set noglob",
        ] {
            assert!(!contains_noglob(Dialect::Bash, &root(s)), "{s}");
        }
    }

    #[test]
    fn option_set_shopt_and_set_o() {
        assert!(is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("shopt -s lastpipe")
        ));
        assert!(contains_pipefail(Dialect::Bash, &root("set -o pipefail")));
        assert!(contains_pipefail(Dialect::Bash, &root("set -euo pipefail")));
        assert!(contains_pipefail(Dialect::Bash, &root("shopt -s pipefail")));
        assert!(!is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("shopt -- -s lastpipe")
        ));
        assert!(!is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("shopt -u lastpipe")
        ));
        assert!(!contains_pipefail(
            Dialect::Bash,
            &root("set -- -o pipefail")
        ));
        assert!(!contains_pipefail(Dialect::Bash, &root("set +o pipefail")));
        assert!(!contains_pipefail(Dialect::Bash, &root("true")));
        assert!(!is_option_set(
            Dialect::Bash,
            "lastpipe",
            None,
            &root("set -e")
        ));
        assert!(!contains_pipefail(
            Dialect::Bash,
            &root("echo set -o pipefail")
        ));
    }

    #[test]
    fn option_set_names_the_option() {
        assert!(!contains_pipefail(Dialect::Bash, &root("set -o vi")));
        assert!(!contains_pipefail(
            Dialect::Bash,
            &root("#!/bin/bash -e\ntrue")
        ));
    }

    #[test]
    fn shebang_short_flag_matches_upstream_regex() {
        assert!(shebang_has_short_flag("/bin/sh -e", 'e'));
        assert!(shebang_has_short_flag("/bin/sh -xe", 'e'));
        assert!(shebang_has_short_flag("/bin/sh\t-ue", 'e'));
        assert!(shebang_has_short_flag("/bin/sh -x -e", 'e'));
        assert!(shebang_has_short_flag("/usr/bin/env -S bash -e", 'e'));
        assert!(!shebang_has_short_flag("/bin/sh -x-e", 'e'));
        assert!(!shebang_has_short_flag("/bin/sh --posix", 'e'));
        assert!(!shebang_has_short_flag("/bin/she -x", 'e'));
        assert!(!shebang_has_short_flag("/bin/sh-e", 'e'));
    }

    /// `hasExecfail` is a `Parameters` field upstream, computed once from the
    /// root — bash only. `checkSpuriousExec` reads it on every node, so it
    /// must not be recomputed per node.
    #[test]
    fn has_execfail_is_precomputed_and_bash_only() {
        let params = |script: &str| {
            let r = root(script);
            make_parameters(r, PositionMap::new(), None, None)
        };
        assert!(params("#!/bin/bash\nshopt -s execfail; exec foo; bar").has_execfail());
        assert!(!params("#!/bin/bash\nexec foo; bar").has_execfail());
        assert!(!params("#!/bin/dash\nshopt -s execfail; exec foo; bar").has_execfail());
        // And the value the check reads is the field, not a fresh tree walk.
        let p = params("#!/bin/bash\nshopt -s execfail; exec foo; bar");
        assert_eq!(p.has_execfail(), contains_execfail(Dialect::Bash, &p.root));
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod printf_format_tests {
    use super::get_printf_formats;

    #[test]
    fn prop_checkGetPrintfFormats1() {
        assert_eq!(get_printf_formats("%s"), "s");
    }
    #[test]
    fn prop_checkGetPrintfFormats2() {
        assert_eq!(get_printf_formats("%0*s"), "*s");
    }
    #[test]
    fn prop_checkGetPrintfFormats3() {
        assert_eq!(get_printf_formats("%(%s)T"), "T");
    }
    #[test]
    fn prop_checkGetPrintfFormats4() {
        assert_eq!(get_printf_formats("%d%%%(%s)T"), "dT");
    }
    #[test]
    fn prop_checkGetPrintfFormats5() {
        assert_eq!(
            get_printf_formats("%bPassed: %d, %bFailed: %d%b, Skipped: %d, %bErrored: %d%b\\n"),
            "bdbdbdbdb"
        );
    }
    #[test]
    fn prop_checkGetPrintfFormats6() {
        assert_eq!(get_printf_formats("%s%s"), "ss");
    }
    #[test]
    fn prop_checkGetPrintfFormats7() {
        assert_eq!(get_printf_formats("%s\n%s"), "ss");
    }
    #[test]
    fn prop_checkGetPrintfFormats8() {
        assert_eq!(get_printf_formats("%ld"), "d");
    }
    #[test]
    fn prop_checkGetPrintfFormats9() {
        assert_eq!(get_printf_formats("%lld"), "d");
    }
    #[test]
    fn prop_checkGetPrintfFormats10() {
        assert_eq!(get_printf_formats("%Q"), "Q");
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::determine_shell;
    use super::fix_depth;
    use super::get_variables_from_literal;
    use super::is_quote_free;
    use super::is_quote_free_context;
    use super::is_quote_free_element;
    use crate::interface::Shell;
    use crate::shells::dialect::Dialect;

    #[test]
    fn is_quote_free_equals_the_plain_climb() {
        for shell in [crate::interface::Shell::Bash, crate::interface::Shell::Sh] {
            let params =
                crate::test_support::params_for_shell(crate::test_support::QUOTE_CONTEXTS, shell);
            let climb = |t| {
                if is_quote_free_element(&params, t) {
                    return true;
                }
                let mut node = params.parent(t);
                while let Some(a) = node {
                    if let Some(b) = is_quote_free_context(&params, a) {
                        return b;
                    }
                    node = params.parent(a);
                }
                false
            };
            let (mut free, mut bound) = (0, 0);
            // Twice, so that the second round answers from the memo alone.
            for _ in 0..2 {
                for t in params.id_map.values() {
                    let expected = climb(t);
                    assert_eq!(is_quote_free(&params, t), expected, "{t:?}");
                    if expected { free += 1 } else { bound += 1 }
                }
            }
            assert!(free > 20 && bound > 20);
        }
    }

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
    fn fix_depth_is_the_parent_path_length() {
        let params = crate::test_support::params_for(
            "f() { a=$(( (1 + (2)) )) cmd \"${x:-${y:-$(echo $z)}}\"; }\nf | g && h",
        );
        let climb = |id| {
            let mut depth = 1;
            let mut cur = id;
            while let Some(&up) = params.parent_map.get(&cur) {
                depth += 1;
                cur = up;
            }
            depth
        };
        assert!(params.id_map.len() > 30);
        for &id in params.id_map.keys() {
            assert_eq!(fix_depth(&params, id), climb(id));
        }
        assert_eq!(fix_depth(&params, crate::script::tree::Id(i32::MAX)), 1);
    }

    #[test]
    fn bats_run_variable_flow() {
        use super::DataSource;
        use super::DataType;
        use super::StackData;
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

    #[test]
    fn bats_run_unused_assignments() {
        for (script, expected) in [
            ("run --separate-stderr true", false),
            ("#!/usr/bin/env bats\n@test 'foo' { true; }", false),
            ("run=1", true),
            ("run foo bar", false),
            ("#!/usr/bin/env bats\n@test 'foo' { output=$(true); }", true),
        ] {
            let result = crate::check_script(&crate::interface::CheckSpec {
                script: script.to_string(),
                ..crate::interface::CheckSpec::default()
            });
            assert_eq!(
                result.comments.iter().any(|c| c.comment.code == 2034),
                expected,
                "{script}"
            );
        }
    }

    #[test]
    fn bats_run_unassigned_references() {
        for (script, expected) in [
            (
                r#"f() { run true; echo "$status $output ${lines[0]}"; }"#,
                false,
            ),
            (
                "#!/usr/bin/env bats\n@test 'foo' { run_wrapper; echo \"$status $stderr\"; }",
                false,
            ),
            ("f() { run true; echo $stderr; }", true),
            (
                r#"f() { run -1 --separate-stderr false; echo "$stderr ${stderr_lines[0]}"; }"#,
                false,
            ),
            ("echo $stderr", true),
        ] {
            let result = crate::check_script(&crate::interface::CheckSpec {
                script: script.to_string(),
                ..crate::interface::CheckSpec::default()
            });
            assert_eq!(
                result.comments.iter().any(|c| c.comment.code == 2154),
                expected,
                "{script}"
            );
        }
    }

    #[test]
    fn filtered_and_generic_checks_keep_order_after_merge() {
        use super::Checker;
        use super::Out;
        use super::Parameters;
        use super::info;
        use super::run_checker;
        use crate::script::tree::InnerToken;
        use crate::script::tree::Token;
        let params = crate::test_support::params_for("echo first second\n");
        let check = |code| {
            move |_: &Parameters, t: &Token, out: &mut Out| {
                info(out, t.id(), code, "order marker");
            }
        };
        let literal = |kind: &InnerToken| matches!(kind, InnerToken::T_Literal(..));
        let mut checker = Checker::new();
        checker.tree(check(0));
        checker.node(check(1));
        checker.node_for(literal, check(2));
        let mut other = Checker::new();
        other.node(check(3));
        other.node_for(literal, check(4));
        checker.merge(other);

        let mut expected = vec![(params.root.id(), 0)];
        params.root.visit_preorder(&mut |t| {
            expected.push((t.id(), 1));
            if literal(&t.inner) {
                expected.push((t.id(), 2));
            }
            expected.push((t.id(), 3));
            if literal(&t.inner) {
                expected.push((t.id(), 4));
            }
        });
        let actual: Vec<_> = run_checker(&params, &checker)
            .into_iter()
            .map(|comment| (comment.id, comment.comment.code))
            .collect();
        assert_eq!(actual, expected);
    }

    fn determine_shell_test_with(fallback: Option<Shell>, script: &str) -> Shell {
        let root = crate::script::parser::parse_script("script", script)
            .root
            .expect("test script parses");
        determine_shell(fallback, &root)
    }

    fn determine_shell_test(script: &str) -> Shell {
        determine_shell_test_with(None, script)
    }

    // Make sure all shells in supportedShellDialects resolve with shellForExecutable
    #[test]
    fn prop_supportedShellsResolve() {
        assert!(
            ["sh", "bash", "dash", "ksh", "busybox"]
                .iter()
                .all(|name| Dialect::from_name(name).is_some_and(|dialect| !dialect.is_added()))
        );
    }

    #[test]
    fn prop_determineShell0() {
        assert_eq!(determine_shell_test("#!/bin/sh"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell1() {
        assert_eq!(determine_shell_test("#!/usr/bin/env ksh"), Shell::Ksh);
    }

    #[test]
    fn prop_determineShell2() {
        assert_eq!(determine_shell_test(""), Shell::Bash);
    }

    #[test]
    fn prop_determineShell3() {
        assert_eq!(determine_shell_test("#!/bin/sh -e"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell4() {
        assert_eq!(
            determine_shell_test("#!/bin/ksh\n#shellcheck shell=sh\nfoo"),
            Shell::Sh
        );
    }

    #[test]
    fn prop_determineShell5() {
        assert_eq!(determine_shell_test("#shellcheck shell=sh\nfoo"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell6() {
        assert_eq!(determine_shell_test("#! /bin/sh"), Shell::Sh);
    }

    #[test]
    fn prop_determineShell7() {
        assert_eq!(determine_shell_test("#! /bin/ash"), Shell::Dash);
    }

    #[test]
    fn prop_determineShell8() {
        assert_eq!(
            determine_shell_test_with(Some(Shell::Ksh), "#!/bin/sh"),
            Shell::Sh
        );
    }

    #[test]
    fn prop_determineShell9() {
        assert_eq!(determine_shell_test("#!/bin/env -S dash -x"), Shell::Dash);
    }

    #[test]
    fn prop_determineShell10() {
        assert_eq!(
            determine_shell_test("#!/bin/env --split-string= dash -x"),
            Shell::Dash
        );
    }

    #[test]
    fn prop_determineShell11() {
        assert_eq!(determine_shell_test("#!/bin/busybox sh"), Shell::BusyboxSh);
    }

    #[test]
    fn prop_determineShell12() {
        assert_eq!(determine_shell_test("#!/bin/busybox ash"), Shell::BusyboxSh);
    }

    fn determine_dialect_test_with(fallback: Option<Shell>, script: &str) -> Dialect {
        let root = crate::script::parser::parse_script("script", script)
            .root
            .expect("test script parses");
        super::determine_dialect(fallback, &root)
    }

    #[test]
    fn determine_dialect_names_an_added_dialect_and_determine_shell_its_floor() {
        assert_eq!(
            determine_dialect_test_with(None, "#!/bin/zsh"),
            Dialect::Zsh
        );
        assert_eq!(determine_shell_test("#!/bin/zsh"), Shell::Bash);
        assert_eq!(
            determine_dialect_test_with(None, "#shellcheck shell=mksh\nfoo"),
            Dialect::Mksh
        );
        assert_eq!(
            determine_shell_test("#shellcheck shell=mksh\nfoo"),
            Shell::Ksh
        );
        assert_eq!(
            determine_dialect_test_with(None, "#!/bin/zsh\n#shellcheck shell=yash\nfoo"),
            Dialect::Yash
        );
        assert_eq!(determine_dialect_test_with(None, "#!/bin/sh"), Dialect::Sh);
        assert_eq!(
            determine_dialect_test_with(None, "#!/bin/oksh"),
            Dialect::Oksh
        );
        assert_eq!(
            determine_dialect_test_with(Some(Shell::Ksh), ""),
            Dialect::Ksh
        );
        assert_eq!(determine_dialect_test_with(None, ""), Dialect::Bash);
    }

    #[test]
    fn a_quoted_env_interpreter_sets_the_parser_and_analyzer_dialect() {
        for (interpreter, dialect) in [("'zsh'", Dialect::Zsh), ("\"dash\"", Dialect::Dash)] {
            let script = format!("#!/usr/bin/env -S {interpreter}\necho hi\n");
            let parsed = crate::script::parser::parse_script("script", &script);
            assert!(
                parsed.notes.iter().all(|note| note.code != 1008),
                "{script}"
            );
            let root = parsed.root.expect("quoted interpreter script parses");
            assert_eq!(super::named_dialect(&root), Some(dialect), "{script}");
            assert_eq!(super::determine_shell(None, &root), dialect.floor());
        }
    }

    #[test]
    fn parameters_name_the_dialect() {
        let parsed = crate::script::parser::parse_script("script", "#!/bin/yash\necho hi\n");
        let params =
            super::make_parameters(parsed.root.expect("parses"), parsed.positions, None, None);
        assert!(!params.shell_type_specified);
        assert_eq!(params.dialect, Dialect::Yash);
        assert_eq!(params.shell, Shell::Sh);
        let parsed = crate::script::parser::parse_script("script", "echo hi\n");
        let params = super::make_parameters_as(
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
        let params = super::make_parameters(
            parsed.root.expect("parses"),
            parsed.positions,
            Some(Shell::Dash),
            None,
        );
        assert!(params.shell_type_specified);
        assert_eq!(params.dialect, Dialect::Dash);
        assert_eq!(params.shell, Shell::Dash);
    }

    #[test]
    fn prop_getVariablesFromLiteral1() {
        assert_eq!(
            get_variables_from_literal(Dialect::Bash, "$foo${bar//a/b}$BAZ"),
            ["foo", "bar", "BAZ"]
        );
    }
}

/// `shouldIgnoreCode`.
pub(crate) fn should_ignore_code(params: &Parameters, code: i64, t: &Token) -> bool {
    path_iter(params, t).any(|p| is_annotation_ignoring_code(code, p))
}

/// `hasFlag`.
pub(crate) fn has_flag(t: &Token, flag: &str) -> bool {
    get_all_flags(t).iter().any(|(_, f)| f == flag)
}

/// `tokenIsJustCommandOutput` (AnalyzerLib): a word that is entirely the output
/// of a single command substitution.
pub(crate) fn token_is_just_command_output(t: &Token) -> bool {
    // check: exactly one command, and it isn't only a redirection.
    fn check(cmds: &[Token]) -> bool {
        cmds.len() == 1 && !is_only_redirection(&cmds[0])
    }
    if let InnerToken::T_NormalWord(parts) = &*t.inner
        && parts.len() == 1
    {
        match &*parts[0].inner {
            InnerToken::T_DollarExpansion(cmds) | InnerToken::T_Backticked(cmds) => {
                return check(cmds);
            }
            InnerToken::T_DoubleQuoted(inner) if inner.len() == 1 => match &*inner[0].inner {
                InnerToken::T_DollarExpansion(cmds) | InnerToken::T_Backticked(cmds) => {
                    return check(cmds);
                }
                _ => {}
            },
            _ => {}
        }
    }
    false
}
