//! Port of `ShellCheck.CFG` — Control Flow Graph construction from an AST.
//!
//! This is a faithful, dependency-light port of `src/ShellCheck/CFG.hs`. The
//! Haskell original uses `fgl` (`Data.Graph.Inductive`) for the graph and its
//! `Query.Dominators` for post-dominators. Here we hand-roll:
//!
//!   * a labeled directed graph ([`CFGraph`] / [`MutGraph`]) with adjacency,
//!   * a post-dominator algorithm ([`find_post_dominators`]) built from an
//!     iterative (Cooper-Harvey-Kennedy) dominator computation over the
//!     reversed graph — matching fgl's `dom`,
//!   * a topological sort ([`topsort`]) used by `renumber_topologically`.
//!
//! The graph-building monad (`RWS CFContext CFW Int`) is reproduced as the
//! [`Builder`] struct: `next` is the state (next node id), the four `CFW`
//! accumulators are the writer, and [`Ctx`] is the reader, saved/restored
//! around `local`-style scoping.
//!
//! Public entry point: [`build_graph`] (Haskell `buildGraph`).

use crate::ast_lib::commands_for_locals;
use crate::ast_lib::get_literal_string;
use crate::ast_lib::get_literal_string_def;
use crate::ast_lib::is_array_expansion;
use crate::ast_lib::is_closing_file_op;
use crate::ast_lib::oversimplify_concat;
use crate::ast_lib::will_split;
use crate::data::FLAG_DEFINITIONS;
use crate::data::FLAGS_FOR_MAPFILE;
use crate::data::FLAGS_FOR_READ;
use crate::facts::last_commands::LastCommands;
use crate::facts::pseudo_glob::PseudoGlob;
use crate::facts::pseudo_glob::pseudo_glob_is_superset_of;
use crate::facts::pseudo_glob::word_to_exact_pseudo_glob;
use crate::idhash::IdMap;
use crate::idhash::IdSet;
use crate::regex_lib::mk_regex;
use crate::script::tree::AssignmentMode;
use crate::script::tree::CaseClause;
use crate::script::tree::CaseType;
use crate::script::tree::ConditionType;
use crate::script::tree::Id;
use crate::script::tree::IfClause;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;

use crate::script::tree::InnerToken::T_Always;
use crate::script::tree::InnerToken::T_AndIf;
use crate::script::tree::InnerToken::T_Annotation;
use crate::script::tree::InnerToken::T_AnonymousFunction;
use crate::script::tree::InnerToken::T_Arithmetic;
use crate::script::tree::InnerToken::T_Array;
use crate::script::tree::InnerToken::T_Assignment;
use crate::script::tree::InnerToken::T_Backgrounded;
use crate::script::tree::InnerToken::T_Backticked;
use crate::script::tree::InnerToken::T_Banged;
use crate::script::tree::InnerToken::T_BatsTest;
use crate::script::tree::InnerToken::T_BraceExpansion;
use crate::script::tree::InnerToken::T_BraceGroup;
use crate::script::tree::InnerToken::T_CaseExpression;
use crate::script::tree::InnerToken::T_CoProc;
use crate::script::tree::InnerToken::T_CoProcBody;
use crate::script::tree::InnerToken::T_Condition;
use crate::script::tree::InnerToken::T_DollarArithmetic;
use crate::script::tree::InnerToken::T_DollarBraceCommandExpansion;
use crate::script::tree::InnerToken::T_DollarBraced;
use crate::script::tree::InnerToken::T_DollarBracket;
use crate::script::tree::InnerToken::T_DollarDoubleQuoted;
use crate::script::tree::InnerToken::T_DollarExpansion;
use crate::script::tree::InnerToken::T_DoubleQuoted;
use crate::script::tree::InnerToken::T_Extglob;
use crate::script::tree::InnerToken::T_FdRedirect;
use crate::script::tree::InnerToken::T_ForArithmetic;
use crate::script::tree::InnerToken::T_ForIn;
use crate::script::tree::InnerToken::T_Function;
use crate::script::tree::InnerToken::T_HereDoc;
use crate::script::tree::InnerToken::T_HereString;
use crate::script::tree::InnerToken::T_IfExpression;
use crate::script::tree::InnerToken::T_Include;
use crate::script::tree::InnerToken::T_IndexedElement;
use crate::script::tree::InnerToken::T_IoDuplicate;
use crate::script::tree::InnerToken::T_IoFile;
use crate::script::tree::InnerToken::T_KshCoprocess;
use crate::script::tree::InnerToken::T_NormalWord;
use crate::script::tree::InnerToken::T_OrIf;
use crate::script::tree::InnerToken::T_Pipeline;
use crate::script::tree::InnerToken::T_ProcSub;
use crate::script::tree::InnerToken::T_Redirecting;
use crate::script::tree::InnerToken::T_Script;
use crate::script::tree::InnerToken::T_SelectIn;
use crate::script::tree::InnerToken::T_SimpleCommand;
use crate::script::tree::InnerToken::T_SourceCommand;
use crate::script::tree::InnerToken::T_Subshell;
use crate::script::tree::InnerToken::T_UntilExpression;
use crate::script::tree::InnerToken::T_WhileExpression;
use crate::script::tree::InnerToken::TC_And;
use crate::script::tree::InnerToken::TC_Binary;
use crate::script::tree::InnerToken::TC_Empty;
use crate::script::tree::InnerToken::TC_Group;
use crate::script::tree::InnerToken::TC_Nullary;
use crate::script::tree::InnerToken::TC_Or;
use crate::script::tree::InnerToken::TC_Unary;
use reblessive::Stk;
use regex::Regex;

/// Node id in the graph. Haskell `Node = Int`; all ids here are non-negative.
pub type Node = usize;

// Data types (ported 1:1 from CFG.hs)

/// Node labels in a Control Flow Graph (`data CFNode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CFNode {
    /// A no-op node for structural purposes.
    CFStructuralNode,
    /// A no-op for graph inspection purposes.
    CFEntryPoint(String),
    /// Drop the local variables of a Bats test.
    CFDropLocalVariables,
    /// Drop current prefix assignments.
    CFDropPrefixAssignments,
    /// A node with a certain effect on program state.
    CFApplyEffects(Vec<IdTagged<CFEffect>>),
    /// The execution of a command or function by literal string if possible.
    CFExecuteCommand(Option<String>),
    /// Execute a subshell (disjoint subgraph): reason, entry node, exit node.
    CFExecuteSubshell(String, Node, Node),
    /// Execute a function without a name where it stands (disjoint subgraph): entry node, exit node.
    CFExecuteFunction(Node, Node),
    /// Assignment of `$?`.
    CFSetExitCode(Id),
    /// The virtual 'exit' at the natural end of a subshell.
    CFImpliedExit,
    /// An exit statement resolvable at CFG build time.
    CFResolvedExit,
    /// An exit statement only resolvable at DFA time.
    CFUnresolvedExit,
    /// An unreachable node, serving as the unconnected end point of a range.
    CFUnreachable,
    /// Assignment of `$!`.
    CFSetBackgroundPid(Id),
}

/// Edge labels in a Control Flow Graph (`data CFEdge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CFEdge {
    /// An edge followed on an error exit; nothing creates one.
    CFEErrExit,
    /// Regular control flow edge.
    CFEFlow,
    /// An edge that a human might think exists (e.g. backgrounded proc -> parent).
    CFEFalseFlow,
    /// An edge followed on exit.
    CFEExit,
}

/// Actions we track (`data CFEffect`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CFEffect {
    /// Add properties to a variable in an optional scope.
    CFSetProps(Option<Scope>, String, BTreeSet<CFVariableProp>),
    /// Remove properties from a variable in an optional scope.
    CFUnsetProps(Option<Scope>, String, BTreeSet<CFVariableProp>),
    /// Read a variable.
    CFReadVariable(String),
    /// Write a variable in the current scope.
    CFWriteVariable(String, CFValue),
    /// Write a global variable, as `declare -g` does.
    CFWriteGlobal(String, CFValue),
    /// Write a function-local variable.
    CFWriteLocal(String, CFValue),
    /// Give a function-local variable the value of the one that it hides, as `local -I` does.
    CFInheritLocal(String, Inherits),
    /// Say whether each local variable starts with the value of the one that it hides, as
    /// `shopt -s localvar_inherit` does. `None` when the command does not show it.
    CFInheritLocals(Option<bool>),
    /// Write a prefix assignment such as `x=1 cmd`.
    CFWritePrefix(String, CFValue),
    /// Define a function: name, defining token, entry node and exit node.
    CFDefineFunction(String, Id, Node, Node),
    /// Unset a name with plain `unset`.
    CFUndefine(String),
    /// Unset a variable with `unset -v`.
    CFUndefineVariable(String),
    /// Unset a function with `unset -f`.
    CFUndefineFunction(String),
    /// Unset a nameref with `unset -n`.
    CFUndefineNameref(String),
    /// Usage implies that this is an array (e.g. it's expanded with index).
    CFHintArray(String),
    /// Operation implies that the variable will be defined (e.g. `[ -z "$var" ]`).
    CFHintDefined(String),
}

/// When a function-local variable gets the value of the one that it hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inherits {
    /// The declaration has `-I`.
    Always,
    /// The shell option `localvar_inherit` decides.
    ByOption,
}

/// `data IdTagged a = IdTagged Id a`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdTagged<A> {
    /// The token the value belongs to.
    pub id: Id,
    /// The tagged value.
    pub value: A,
}

impl<A> IdTagged<A> {
    /// `IdTagged id value`.
    pub const fn new(id: Id, value: A) -> Self {
        Self { id, value }
    }
}

/// Where a variable's value comes from (`data CFValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CFValue {
    /// The special 'uninitialized' value.
    CFValueUninitialized,
    /// An arbitrary array value.
    CFValueArray,
    /// An arbitrary string value.
    CFValueString,
    /// An arbitrary integer.
    CFValueInteger,
    /// Token `Id` concatenates and assigns the given parts.
    CFValueComputed(Id, Vec<CFStringPart>),
}

/// Simplified computed strings (`data CFStringPart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CFStringPart {
    /// A known literal string value, like `foo`.
    CFStringLiteral(String),
    /// The contents of a variable, like `$foo` (may not be a string).
    CFStringVariable(String),
    /// A value that is unknown but an integer.
    CFStringInteger,
    /// An unknown string value, for things we can't handle.
    CFStringUnknown,
}

/// The properties of a variable (`data CFVariableProp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CFVariableProp {
    /// Exported to the environment.
    CFVPExport,
    /// An indexed array.
    CFVPArray,
    /// An array whose first element a command such as `read` wrote. `$a` is that text then.
    CFVPFirstElement,
    /// An associative array.
    CFVPAssociative,
    /// Declared integer with `declare -i`.
    CFVPInteger,
    /// Declared readonly with `readonly` or `declare -r`.
    CFVPReadonly,
}

/// `data Scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// The global scope.
    GlobalScope,
    /// The scope of the enclosing function.
    LocalScope,
    /// The scope of a prefix assignment such as `x=1 cmd`.
    PrefixScope,
}

/// Options when generating CFG (`data CFGParameters`).
#[derive(Debug, Clone, Default)]
pub struct CFGParameters {
    /// Which pipelines run their last command in the current shell.
    pub cf_last_commands: LastCommands,
    /// Treat 'source'd files as data-flow boundaries: don't inline their
    /// bodies into the CFG. Bounds memory when many inputs source a shared
    /// tree (each includer would otherwise re-analyze the whole tree).
    pub cf_source_as_boundary: bool,
}

/// Compact token-to-node associations, expanded only when requested.
///
/// Building a token creates a contiguous range of original node numbers.
/// Nested ranges share the same remapping table, avoiding one entry for every
/// ancestor of every node. Lookups retain the old sorted, deduplicated sets.
#[derive(Debug, Clone)]
pub struct NodeAssociations {
    entries: IdMap<Id, NodeRanges>,
    remapped_nodes: Vec<Node>,
}

#[derive(Debug, Clone, Default)]
struct NodeRanges {
    ranges: Vec<std::ops::Range<Node>>,
    nodes: OnceCell<BTreeSet<Node>>,
}

impl NodeAssociations {
    fn new(ranges: Vec<(Id, std::ops::Range<Node>)>, remapped_nodes: Vec<Node>) -> Self {
        let mut entries: IdMap<Id, NodeRanges> = IdMap::default();
        for (id, range) in ranges {
            if !range.is_empty() {
                entries.entry(id).or_default().ranges.push(range);
            }
        }
        Self {
            entries,
            remapped_nodes,
        }
    }

    /// All graph nodes created while this token (or a descendant) was built.
    /// Repeated lookups reuse the same sorted set after structural-node collapse.
    #[must_use]
    pub fn get(&self, id: &Id) -> Option<&BTreeSet<Node>> {
        let entry = self.entries.get(id)?;
        Some(entry.nodes.get_or_init(|| {
            entry
                .ranges
                .iter()
                .flat_map(|range| self.remapped_nodes[range.clone()].iter().copied())
                .collect()
        }))
    }

    /// Number of tokens with associated nodes, without expanding any sets.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are no tokens with associated nodes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether a token has associated nodes, without expanding its set.
    #[must_use]
    pub fn contains_key(&self, id: &Id) -> bool {
        self.entries.contains_key(id)
    }
}

#[cfg(test)]
fn assert_associations_match(actual: &NodeAssociations, eager: &[(Id, Node)]) {
    let mut expected: IdMap<Id, BTreeSet<Node>> = IdMap::default();
    for (id, node) in eager {
        expected.entry(*id).or_default().insert(*node);
    }
    assert_eq!(actual.len(), expected.len());
    for (id, nodes) in &expected {
        assert_eq!(actual.get(id), Some(nodes), "association for {id:?}");
    }
}

/// The result of building a CFG (`data CFGResult`).
#[derive(Debug, Clone)]
pub struct CFGResult {
    /// The graph itself.
    pub cf_graph: CFGraph,
    /// Map from Id to nominal start&end node (normal execution without exits).
    pub cf_id_to_range: IdMap<Id, (Node, Node)>,
    /// A set of all nodes belonging to an Id, recursively.
    pub cf_id_to_nodes: NodeAssociations,
    /// Which nodes post-dominate a given node, queried through
    /// [`PostDominators::contains`].
    pub cf_post_dominators: PostDominators,
}

// Graph representation (replaces fgl's Gr / mkGraph / nodes / edges)

/// An immutable labeled directed multigraph. Mirrors `G.Gr CFNode CFEdge` for
/// the parts of the fgl interface the port relies on (`mkGraph`, `nodes`,
/// `edges`, `labNodes`, `labEdges`).
#[derive(Debug, Clone)]
pub struct CFGraph {
    /// Labeled nodes.
    pub nodes: Vec<(Node, CFNode)>,
    /// Labeled edges as `(from, to, label)`.
    pub edges: Vec<(Node, Node, CFEdge)>,
}

impl CFGraph {
    /// `mkGraph nodes edges`.
    #[must_use]
    pub const fn mk_graph(nodes: Vec<(Node, CFNode)>, edges: Vec<(Node, Node, CFEdge)>) -> Self {
        Self { nodes, edges }
    }

    /// Label of a node, if present.
    #[must_use]
    pub fn lab(&self, n: Node) -> Option<&CFNode> {
        self.nodes.iter().find(|(id, _)| *id == n).map(|(_, l)| l)
    }
}

/// A mutable adjacency-list graph used for the graph surgery required by
/// `inlineSubshells` / `safeUpdate` and the dominator computation.
#[derive(Debug, Clone)]
struct MutGraph {
    labels: IdMap<Node, CFNode>,
    // successors: succ[from] = [(to, label)]
    succ: IdMap<Node, Vec<(Node, CFEdge)>>,
    // predecessors: pred[to] = [(from, label)]
    pred: IdMap<Node, Vec<(Node, CFEdge)>>,
}

impl MutGraph {
    fn from(nodes: &[(Node, CFNode)], edges: &[(Node, Node, CFEdge)]) -> Self {
        let mut g = Self {
            labels: IdMap::default(),
            succ: IdMap::default(),
            pred: IdMap::default(),
        };
        for (n, l) in nodes {
            g.labels.insert(*n, l.clone());
            g.succ.entry(*n).or_default();
            g.pred.entry(*n).or_default();
        }
        for (from, to, label) in edges {
            g.succ.entry(*from).or_default().push((*to, *label));
            g.pred.entry(*to).or_default().push((*from, *label));
        }
        g
    }

    /// All node ids, ascending (mirrors `PatriciaTree`'s `nodes`).
    fn node_list(&self) -> Vec<Node> {
        let mut v: Vec<Node> = self.labels.keys().copied().collect();
        v.sort_unstable();
        v
    }

    fn max_node(&self) -> Node {
        self.labels.keys().copied().max().unwrap_or(0)
    }

    /// `context g n` = (incoming, node, label, outgoing) with adjacency in
    /// `(neighbor, label)` form. Returns empty adjacency for a missing node.
    fn context(&self, n: Node) -> Context {
        let incoming = self.pred.get(&n).cloned().unwrap_or_default();
        let outgoing = self.succ.get(&n).cloned().unwrap_or_default();
        let label = self
            .labels
            .get(&n)
            .cloned()
            .unwrap_or(CFNode::CFStructuralNode);
        (incoming, n, label, outgoing)
    }

    /// Remove a node and every edge touching it.
    fn del_node(&mut self, n: Node) {
        if let Some(outs) = self.succ.remove(&n) {
            for (to, _) in outs {
                if let Some(v) = self.pred.get_mut(&to) {
                    v.retain(|(m, _)| *m != n);
                }
            }
        }
        if let Some(ins) = self.pred.remove(&n) {
            for (from, _) in ins {
                if let Some(v) = self.succ.get_mut(&from) {
                    v.retain(|(m, _)| *m != n);
                }
            }
        }
        self.labels.remove(&n);
    }

    /// Insert a node with the given context (assumes it was just deleted).
    fn insert_context(
        &mut self,
        incoming: Vec<(Node, CFEdge)>,
        n: Node,
        label: CFNode,
        outgoing: Vec<(Node, CFEdge)>,
    ) {
        self.labels.insert(n, label);
        self.succ.entry(n).or_default();
        self.pred.entry(n).or_default();
        for (from, l) in incoming {
            self.succ.entry(from).or_default().push((n, l));
            self.pred.entry(n).or_default().push((from, l));
        }
        for (to, l) in outgoing {
            self.succ.entry(n).or_default().push((to, l));
            self.pred.entry(to).or_default().push((n, l));
        }
    }

    /// `ctx & (delNode node graph)` — replace a node's context wholesale.
    fn safe_update(
        &mut self,
        incoming: Vec<(Node, CFEdge)>,
        n: Node,
        label: CFNode,
        outgoing: Vec<(Node, CFEdge)>,
    ) {
        self.del_node(n);
        self.insert_context(incoming, n, label, outgoing);
    }

    /// `grev` — reverse every edge.
    const fn grev(&mut self) {
        std::mem::swap(&mut self.succ, &mut self.pred);
    }
}

// The graph-building "monad" (RWS) as a Builder

/// A `(start, end)` node range. `data Range = Range Node Node`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range(pub Node, pub Node);

const fn node_to_range(n: Node) -> Range {
    Range(n, n)
}

/// fgl's `Adj b`: adjacency as `(neighbor, label)` pairs.
type Adj = Vec<(Node, CFEdge)>;
/// fgl's `Context a b`: `(incoming, node, label, outgoing)`.
type Context = (Adj, Node, CFNode, Adj);

/// `CFW` — the writer output: (nodes, edges, id->range mapping, id->node assoc).
// The name mirrors the Haskell type `CFW`.
#[allow(clippy::upper_case_acronyms)]
type CFW = (
    Vec<(Node, CFNode)>,
    Vec<(Node, Node, CFEdge)>,
    Vec<(Id, (Node, Node))>,
    Vec<(Id, Node)>,
);

/// The reader environment (`data CFContext`).
#[derive(Debug, Clone)]
struct Ctx {
    /// Whether another command depends on whether this one succeeds.
    is_condition: bool,
    /// The commands that make a variable of its own of the innermost function or Bats test.
    commands_for_locals: &'static [&'static str],
    /// Whether a `return` ends something: a function, a Bats test or a sourced file.
    has_return: bool,
    #[cfg(test)]
    token_stack: Vec<Id>,
    exit_target: Option<Node>,
    return_target: Option<Node>,
    /// Where the `always` group of a function starts that an `exit` still runs.
    before_exit: Option<Node>,
}

impl Ctx {
    const fn new() -> Self {
        Self {
            is_condition: false,
            commands_for_locals: &[],
            has_return: false,
            #[cfg(test)]
            token_stack: Vec::new(),
            exit_target: None,
            return_target: None,
            before_exit: None,
        }
    }
}

/// An invariant of the graph or of its dataflow analysis that did not hold:
/// upstream's `error $ pleaseReport` message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalError(pub &'static str);

/// The graph builder: RWS state (`next`) + writer (`nodes`/`edges`/`mapping`/
/// `assoc`) + reader (`ctx`).
struct Builder {
    next: Node,
    nodes: Vec<(Node, CFNode)>,
    edges: Vec<(Node, Node, CFEdge)>,
    mapping: Vec<(Id, (Node, Node))>,
    assoc: Vec<(Id, std::ops::Range<Node>)>,
    #[cfg(test)]
    eager_assoc: Vec<(Id, Node)>,
    ctx: Ctx,
    params: CFGParameters,
    dialect: Dialect,
    /// Whether the script has a shebang, and so is meant to be executed.
    has_shebang: bool,
    /// Where the script goes on after a `return` that failed.
    failures: std::collections::BTreeSet<Node>,
    /// The first internal error, after which the graph is discarded.
    internal_error: Option<InternalError>,
}

fn apply_single(id: Id, effect: CFEffect) -> CFNode {
    CFNode::CFApplyEffects(vec![IdTagged::new(id, effect)])
}

impl Builder {
    const fn new(params: CFGParameters, dialect: Dialect) -> Self {
        Self {
            next: 0,
            nodes: Vec::new(),
            edges: Vec::new(),
            mapping: Vec::new(),
            assoc: Vec::new(),
            #[cfg(test)]
            eager_assoc: Vec::new(),
            ctx: Ctx::new(),
            params,
            dialect,
            has_shebang: false,
            failures: std::collections::BTreeSet::new(),
            internal_error: None,
        }
    }

    fn fail(&mut self, what: &'static str) {
        self.internal_error.get_or_insert(InternalError(what));
    }

    // core primitives (newNode, link, registerNode, ...)

    fn new_node(&mut self, label: CFNode) -> Node {
        let n = self.next;
        self.next += 1;
        self.nodes.push((n, label));
        #[cfg(test)]
        for c in &self.ctx.token_stack {
            self.eager_assoc.push((*c, n));
        }
        n
    }

    fn new_node_range(&mut self, label: CFNode) -> Range {
        node_to_range(self.new_node(label))
    }

    fn is_unreachable(&self, node: Node) -> bool {
        let place = self.nodes.binary_search_by_key(&node, |(node, _)| *node);
        place.is_ok_and(|place| matches!(self.nodes[place].1, CFNode::CFUnreachable))
    }

    /// Whether the shell comes from the start to the end of `range`, whose edges are those from
    /// `first_edge` on.
    fn comes_to(&self, Range(start, end): Range, first_edge: usize) -> bool {
        let mut next: BTreeMap<Node, Vec<Node>> = BTreeMap::new();
        for (from, to, label) in &self.edges[first_edge..] {
            if *label == CFEdge::CFEFlow {
                next.entry(*from).or_default().push(*to);
            }
        }
        let mut seen = BTreeSet::new();
        let mut pending = vec![start];
        while let Some(node) = pending.pop() {
            if self.is_unreachable(node) || !seen.insert(node) {
                continue;
            }
            pending.extend(next.get(&node).into_iter().flatten());
        }
        seen.contains(&end)
    }

    fn new_structural_node(&mut self) -> Range {
        self.new_node_range(CFNode::CFStructuralNode)
    }

    fn none(&mut self) -> Range {
        self.new_structural_node()
    }

    fn link(&mut self, from: Node, to: Node, label: CFEdge) {
        self.edges.push((from, to, label));
    }

    fn register_node(&mut self, id: Id, r: Range) {
        self.mapping.push((id, (r.0, r.1)));
    }

    fn link_range_as(&mut self, label: CFEdge, a: Range, b: Range) -> Range {
        self.link(a.1, b.0, label);
        Range(a.0, b.1)
    }

    fn link_range(&mut self, a: Range, b: Range) -> Range {
        self.link_range_as(CFEdge::CFEFlow, a, b)
    }

    fn link_ranges(&mut self, first: Range, rest: &[Range]) -> Range {
        let mut acc = first;
        for r in rest {
            acc = self.link_range(acc, *r);
        }
        acc
    }

    async fn sequentially(&mut self, stk: &mut Stk, list: &[Token]) -> Range {
        let first = self.new_structural_node();
        let mut ranges = Vec::new();
        for t in list {
            let r = self.build(stk, t).await;
            ranges.push(r);
        }
        self.link_ranges(first, &ranges)
    }

    // scoping helpers (local / under / subshell / withFunctionScope)

    async fn subshell(
        &mut self,
        stk: &mut Stk,
        id: Id,
        reason: &str,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> Range,
    ) -> Range {
        let start = self.new_node(CFNode::CFEntryPoint(format!(
            "Subshell Id {}: {}",
            id.0, reason
        )));
        let end = self.new_node(CFNode::CFStructuralNode);
        let saved_exit = self.ctx.exit_target;
        let saved_ret = self.ctx.return_target;
        self.ctx.exit_target = Some(end);
        self.ctx.return_target = Some(end);
        let saved_always = self.ctx.before_exit.take();
        let middle = f(self, stk).await;
        self.ctx.before_exit = saved_always;
        self.ctx.exit_target = saved_exit;
        self.ctx.return_target = saved_ret;
        let sr = node_to_range(start);
        let er = node_to_range(end);
        self.link_ranges(sr, &[middle, er]);
        self.new_node_range(CFNode::CFExecuteSubshell(reason.to_string(), start, end))
    }

    async fn with_function_scope(
        &mut self,
        stk: &mut Stk,
        commands_for_locals: &'static [&'static str],
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> Range,
    ) -> Range {
        let end = self.new_node(CFNode::CFStructuralNode);
        let saved_ret = self.ctx.return_target;
        let saved_commands = self.ctx.commands_for_locals;
        self.ctx.return_target = Some(end);
        self.ctx.commands_for_locals = commands_for_locals;
        let saved_always = self.ctx.before_exit.take();
        let body = self.with_return(stk, f).await;
        self.ctx.before_exit = saved_always;
        self.ctx.return_target = saved_ret;
        self.ctx.commands_for_locals = saved_commands;
        let er = node_to_range(end);
        self.link_ranges(body, &[er])
    }

    async fn with_return(
        &mut self,
        stk: &mut Stk,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> Range,
    ) -> Range {
        let saved = self.ctx.has_return;
        self.ctx.has_return = true;
        let r = f(self, stk).await;
        self.ctx.has_return = saved;
        r
    }

    async fn as_condition(
        &mut self,
        stk: &mut Stk,
        f: impl AsyncFnOnce(&mut Self, &mut Stk) -> Range,
    ) -> Range {
        let saved = self.ctx.is_condition;
        self.ctx.is_condition = true;
        let r = f(self, stk).await;
        self.ctx.is_condition = saved;
        r
    }

    // buildRoot / build / build'

    async fn build_root(&mut self, stk: &mut Stk, t: &Token) -> Range {
        let first_node = self.next;
        #[cfg(test)]
        self.ctx.token_stack.push(t.id);
        let entry = self.new_node_range(CFNode::CFEntryPoint("MAIN".to_string()));
        let implied_exit = self.new_node(CFNode::CFImpliedExit);
        let end = self.new_node(CFNode::CFStructuralNode);
        let saved_exit = self.ctx.exit_target;
        let saved_ret = self.ctx.return_target;
        self.ctx.exit_target = Some(end);
        self.ctx.return_target = Some(implied_exit);
        let start = self.build(stk, t).await;
        self.ctx.exit_target = saved_exit;
        self.ctx.return_target = saved_ret;
        let range = self.link_ranges(
            entry,
            &[start, node_to_range(implied_exit), node_to_range(end)],
        );
        self.register_node(t.id, range);
        self.assoc.push((t.id, first_node..self.next));
        #[cfg(test)]
        self.ctx.token_stack.pop();
        range
    }

    async fn build(&mut self, stk: &mut Stk, t: &Token) -> Range {
        let first_node = self.next;
        #[cfg(test)]
        self.ctx.token_stack.push(t.id);
        // Every recursion of the builder passes through this call, and
        // `stk.run` moves it onto the heap stack. The text of a word holds no
        // tokens, and `build'` makes a structural node for it without one.
        let range = match &*t.inner {
            InnerToken::T_Literal(_)
            | InnerToken::T_SingleQuoted(_)
            | InnerToken::T_Glob(_)
            | InnerToken::T_DollarSingleQuoted(_)
            | InnerToken::T_ParamSubSpecialChar(_) => self.none(),
            _ => stk.run(|stk| self.build_prime(stk, t)).await,
        };
        self.assoc.push((t.id, first_node..self.next));
        #[cfg(test)]
        self.ctx.token_stack.pop();
        self.register_node(t.id, range);
        range
    }

    async fn build_prime(&mut self, stk: &mut Stk, t: &Token) -> Range {
        if let Some(range) = self.build_arithmetic(stk, t).await {
            return range;
        }
        let id = t.id;
        match &*t.inner {
            T_Annotation { token, .. }
            | TC_Group { token, .. }
            | TC_Nullary { token, .. }
            | TC_Unary { token, .. } => self.build(stk, token).await,
            T_Script { shebang, commands } => {
                if !self.ctx.has_return {
                    self.has_shebang = get_literal_string(shebang).is_some_and(|s| !s.is_empty());
                }
                self.sequentially(stk, commands).await
            }

            T_Array(list)
            | T_BraceExpansion(list)
            | T_DollarDoubleQuoted(list)
            | T_DoubleQuoted(list)
            | T_NormalWord(list)
            | T_Extglob { list, .. }
            | T_DollarBraceCommandExpansion { list, .. } => self.sequentially(stk, list).await,
            T_CoProcBody(t2) | T_DollarBracket(t2) | T_HereString(t2) | T_Include(t2) => {
                self.build(stk, t2).await
            }

            TC_And { typ, lhs, rhs, .. } | TC_Or { typ, lhs, rhs, .. } => {
                self.build_tc_and_or(stk, *typ, lhs, rhs).await
            }
            TC_Binary { lhs, rhs, .. } => self.build_tc_binary(stk, lhs, rhs).await,
            TC_Empty { .. } => self.new_structural_node(),

            T_Arithmetic(token) | T_Banged(token) | T_Condition { token, .. } => {
                let main = self.build(stk, token).await;
                let status = self.new_node_range(CFNode::CFSetExitCode(id));
                self.link_range(main, status)
            }
            T_AndIf { lhs, rhs } => self.build_and_if(stk, lhs, rhs).await,
            T_OrIf { lhs, rhs } => self.build_or_if(stk, lhs, rhs).await,
            T_Assignment { .. } => self.build_assignment(stk, None, t).await,
            T_AnonymousFunction { body, arguments } => {
                self.build_function_without_a_name(stk, t, body, arguments)
                    .await
            }
            T_Always { attempt, always } => self.build_always(stk, attempt, always).await,
            T_Backgrounded(b) | T_KshCoprocess(b) => self.build_background(stk, t, b).await,
            T_Backticked(body) => self.build_expansion(stk, id, "`..` expansion", body).await,
            T_BatsTest { body, .. } => {
                let commands = commands_for_locals(self.dialect, t);
                self.build_bats_test(stk, id, commands, body).await
            }
            T_BraceGroup(body) | T_HereDoc { body, .. } => self.sequentially(stk, body).await,

            T_CaseExpression { word, cases } if cases.is_empty() => self.build(stk, word).await,
            T_CaseExpression { word, cases } => self.build_case(stk, id, word, cases).await,

            T_CoProc { name, body } => self.build_coproc(stk, id, name.as_ref(), body).await,

            T_DollarArithmetic(arith) => self.build(stk, arith).await,
            T_DollarBraced { op, .. } => self.build_dollar_braced(stk, id, op).await,
            T_DollarExpansion(body) => self.build_expansion(stk, id, "$(..) expansion", body).await,

            T_FdRedirect { fd, target } if fd.starts_with('{') => {
                self.build_fd_redirect(stk, id, fd, target).await
            }
            T_FdRedirect { target, .. } => self.build(stk, target).await,

            T_ForArithmetic {
                init,
                cond,
                step,
                body,
            } => self.build_for_arithmetic(stk, init, cond, step, body).await,
            T_ForIn { var, items, body } | T_SelectIn { var, items, body } => {
                self.for_in_helper(stk, id, var, items, body).await
            }

            T_Function { name, body, .. } => {
                let commands = commands_for_locals(self.dialect, t);
                self.build_function(stk, id, name, commands, body).await
            }

            T_IfExpression { clauses, elses } => self.build_if(stk, id, clauses, elses).await,
            T_IndexedElement { indices, value } => {
                self.build_indexed_element(stk, indices, value).await
            }
            T_IoDuplicate { op, .. } => self.build(stk, op).await,
            T_IoFile { op, file } => self.build_io_file(stk, op, file).await,

            T_Pipeline { commands, .. } if commands.len() == 1 => {
                self.build(stk, &commands[0]).await
            }
            T_Pipeline { commands, .. } => self.build_pipeline(stk, id, commands).await,

            T_ProcSub { op, list } => self.build_proc_sub(stk, id, op, list).await,
            T_Redirecting { redirs, cmd } => self.build_redirecting(stk, redirs, cmd).await,

            T_SimpleCommand { assignments, words } => {
                self.build_simple_command(stk, id, assignments, words).await
            }

            T_SourceCommand { includer, included } => {
                self.build_source_command(stk, includer, included).await
            }
            T_Subshell(body) => self.build_subshell(stk, id, body).await,
            T_UntilExpression { condition, body } | T_WhileExpression { condition, body } => {
                self.while_helper(stk, id, condition, body).await
            }

            // Everything else: the Haskell `error` line is stripped in release
            // builds, falling through to `none`.
            _ => self.none(),
        }
    }

    /// `build'` for the arithmetic tokens, or `None` for any other token.
    async fn build_arithmetic(&mut self, stk: &mut Stk, t: &Token) -> Option<Range> {
        use InnerToken::TA_Assignment;
        use InnerToken::TA_Binary;
        use InnerToken::TA_Expansion;
        use InnerToken::TA_Parenthesis;
        use InnerToken::TA_Sequence;
        use InnerToken::TA_Trinary;
        use InnerToken::TA_Unary;
        use InnerToken::TA_Variable;
        let id = t.id;
        Some(match &*t.inner {
            // (( var[x=1] = ... ))
            TA_Assignment { op, lhs, rhs } => match &*lhs.inner {
                TA_Variable { name, indices } => {
                    self.build_ta_assignment(stk, id, op, name, indices, rhs)
                        .await
                }
                // This is likely an invalid assignment like (( 1 = 2 )), but it
                // could be e.g. x=y; (( $x = 3 )); echo $y, so expand both sides
                // without updating anything
                _ => self.sequentially(stk, &[lhs.clone(), rhs.clone()]).await,
            },
            TA_Binary { lhs, rhs, .. } => self.sequentially(stk, &[lhs.clone(), rhs.clone()]).await,
            TA_Expansion(list) | TA_Sequence(list) => self.sequentially(stk, list).await,
            TA_Parenthesis(t2) => self.build(stk, t2).await,
            TA_Trinary { cond, then, els } => self.build_ta_trinary(stk, cond, then, els).await,
            TA_Variable { name, indices } => self.build_ta_variable(stk, id, name, indices).await,
            TA_Unary { op, operand } => match &*operand.inner {
                TA_Variable { name, indices } if op.contains("--") || op.contains("++") => {
                    self.build_ta_unary(stk, id, name, indices).await
                }
                _ => self.build(stk, operand).await,
            },
            _ => return None,
        })
    }

    async fn build_ta_assignment(
        &mut self,
        stk: &mut Stk,
        id: Id,
        op: &str,
        name: &str,
        indices: &[Token],
        rhs: &Token,
    ) -> Range {
        // value first: (( var[x=1] = (x=2) )) runs x=1 last
        let value = self.build(stk, rhs).await;
        let subscript = self.sequentially(stk, indices).await;
        let read = if op == "=" {
            self.none()
        } else {
            // This is += or something
            self.new_node_range(apply_single(id, CFEffect::CFReadVariable(name.to_string())))
        };
        let val = if indices.is_empty() {
            CFValue::CFValueInteger
        } else {
            CFValue::CFValueArray
        };
        let write = self.new_node_range(apply_single(
            id,
            CFEffect::CFWriteVariable(name.to_string(), val),
        ));
        self.link_ranges(value, &[subscript, read, write])
    }

    async fn build_ta_trinary(
        &mut self,
        stk: &mut Stk,
        cond: &Token,
        then: &Token,
        els: &Token,
    ) -> Range {
        let condition = self.build(stk, cond).await;
        let ifthen = self.build(stk, then).await;
        let elsethen = self.build(stk, els).await;
        let end = self.new_structural_node();
        self.link_ranges(condition, &[ifthen, end]);
        self.link_ranges(condition, &[elsethen, end])
    }

    async fn build_ta_variable(
        &mut self,
        stk: &mut Stk,
        id: Id,
        name: &str,
        indices: &[Token],
    ) -> Range {
        let subscript = self.sequentially(stk, indices).await;
        let hint = if indices.is_empty() {
            self.none()
        } else {
            node_to_range(self.new_node(apply_single(id, CFEffect::CFHintArray(name.to_string()))))
        };
        let read = node_to_range(
            self.new_node(apply_single(id, CFEffect::CFReadVariable(name.to_string()))),
        );
        self.link_ranges(subscript, &[hint, read])
    }

    async fn build_ta_unary(
        &mut self,
        stk: &mut Stk,
        id: Id,
        name: &str,
        indices: &[Token],
    ) -> Range {
        let subscript = self.sequentially(stk, indices).await;
        let read =
            self.new_node_range(apply_single(id, CFEffect::CFReadVariable(name.to_string())));
        let val = if indices.is_empty() {
            CFValue::CFValueInteger
        } else {
            CFValue::CFValueArray
        };
        let write = self.new_node_range(apply_single(
            id,
            CFEffect::CFWriteVariable(name.to_string(), val),
        ));
        self.link_ranges(subscript, &[read, write])
    }

    async fn build_tc_and_or(
        &mut self,
        stk: &mut Stk,
        typ: ConditionType,
        lhs: &Token,
        rhs: &Token,
    ) -> Range {
        match typ {
            ConditionType::SingleBracket => {
                self.sequentially(stk, &[lhs.clone(), rhs.clone()]).await
            }
            ConditionType::DoubleBracket => {
                let left = self.build(stk, lhs).await;
                let right = self.build(stk, rhs).await;
                let end = self.new_structural_node();
                self.link_ranges(left, &[right, end]);
                self.link_range(left, end)
            }
        }
    }

    async fn build_tc_binary(&mut self, stk: &mut Stk, lhs: &Token, rhs: &Token) -> Range {
        let left = self.build(stk, lhs).await;
        let right = self.build(stk, rhs).await;
        self.link_range(left, right)
    }

    async fn build_indexed_element(
        &mut self,
        stk: &mut Stk,
        indices: &[Token],
        value: &Token,
    ) -> Range {
        let indices_r = self.sequentially(stk, indices).await;
        let value_r = self.build(stk, value).await;
        self.link_range(indices_r, value_r)
    }

    async fn build_io_file(&mut self, stk: &mut Stk, op: &Token, file: &Token) -> Range {
        let exp = self.build(stk, file).await;
        let doesnt_do_much = self.build(stk, op).await;
        self.link_range(exp, doesnt_do_much)
    }

    async fn build_redirecting(&mut self, stk: &mut Stk, redirs: &[Token], cmd: &Token) -> Range {
        let redir = self.sequentially(stk, redirs).await;
        let body = self.build(stk, cmd).await;
        self.link_range(redir, body)
    }

    async fn build_simple_command(
        &mut self,
        stk: &mut Stk,
        id: Id,
        assignments: &[Token],
        words: &[Token],
    ) -> Range {
        let Some(cmd) = words.first() else {
            let assigns = self.sequentially(stk, assignments).await;
            let status = self.new_node_range(CFNode::CFSetExitCode(id));
            return self.link_range(assigns, status);
        };
        let literal = get_unquoted_literal(cmd);
        self.handle_command(stk, id, assignments, words, literal)
            .await
    }

    /// The commands of `$(..)` or backticks, which `reason` names.
    async fn build_expansion(
        &mut self,
        stk: &mut Stk,
        id: Id,
        reason: &str,
        body: &[Token],
    ) -> Range {
        self.subshell(stk, id, reason, async |b, stk| {
            b.sequentially(stk, body).await
        })
        .await
    }

    async fn build_subshell(&mut self, stk: &mut Stk, id: Id, body: &[Token]) -> Range {
        let main = self
            .subshell(stk, id, "explicit (..) subshell", async |b, stk| {
                b.sequentially(stk, body).await
            })
            .await;
        let status = self.new_node_range(CFNode::CFSetExitCode(id));
        self.link_range(main, status)
    }

    async fn build_and_if(&mut self, stk: &mut Stk, lhs: &Token, rhs: &Token) -> Range {
        let left = self.build(stk, lhs).await;
        if self.failures.contains(&left.1) {
            let unreachable = self.new_node_range(CFNode::CFUnreachable);
            let right = self.build(stk, rhs).await;
            self.link_range(unreachable, right);
            return left;
        }
        self.build_and_or_if(stk, left, rhs).await
    }

    async fn build_or_if(&mut self, stk: &mut Stk, lhs: &Token, rhs: &Token) -> Range {
        let left = self
            .as_condition(stk, async |b, stk| b.build(stk, lhs).await)
            .await;
        if self.failures.contains(&left.1) {
            let right = self.build(stk, rhs).await;
            return self.link_range(left, right);
        }
        self.build_and_or_if(stk, left, rhs).await
    }

    async fn build_and_or_if(&mut self, stk: &mut Stk, left: Range, rhs: &Token) -> Range {
        let right = self.build(stk, rhs).await;
        let end = self.new_structural_node();
        self.link_range(left, right);
        self.link_range(right, end);
        self.link_range(left, end)
    }

    /// `() { ..; } a b` of zsh: the function runs right away with these arguments.
    async fn build_function_without_a_name(
        &mut self,
        stk: &mut Stk,
        t: &Token,
        body: &Token,
        arguments: &[Token],
    ) -> Range {
        let arguments = self.sequentially(stk, arguments).await;
        let commands = commands_for_locals(self.dialect, t);
        let (entry, exit) = self.function_body(stk, "", commands, body).await;
        let call = self.new_node_range(CFNode::CFExecuteFunction(entry, exit));
        self.link_range(arguments, call)
    }

    /// `{ ..; } always { ..; }`: in a function, a `return` or `exit` in the first group runs the
    /// second one before it leaves. Outside of one, neither does.
    async fn build_always(&mut self, stk: &mut Stk, attempt: &Token, always: &Token) -> Range {
        let first_edge = self.edges.len();
        let leaving = self.ctx.has_return.then(|| {
            let [returned, exited] = [(); 2].map(|()| self.new_structural_node());
            let target = self.ctx.return_target.replace(returned.0);
            let outer = self.ctx.before_exit.replace(exited.0);
            (returned, exited, target, outer)
        });
        let attempt = self.build(stk, attempt).await;
        if let Some((.., target, outer)) = leaving {
            self.ctx.return_target = target;
            self.ctx.before_exit = outer;
        }
        let always = self.build(stk, always).await;
        let both = self.link_range(attempt, always);
        if let Some((returned, exited, target, outer)) = leaving {
            let edges = self.edges[first_edge..].iter();
            let [has_return, has_exit] =
                [returned, exited].map(|node| edges.clone().any(|(_, to, _)| *to == node.0));
            if has_return {
                self.link_range(returned, always);
                if let Some(target) = target {
                    self.link(always.1, target, CFEdge::CFEFlow);
                }
            }
            if has_exit {
                self.link_range(exited, always);
                if let Some(outer) = outer {
                    self.link(always.1, outer, CFEdge::CFEFlow);
                }
            }
        }
        if self.comes_to(attempt, first_edge) {
            both
        } else {
            Range(both.0, self.new_node(CFNode::CFUnreachable))
        }
    }

    /// `buildBackground`, for `T_Backgrounded` and `T_KshCoprocess`.
    async fn build_background(&mut self, stk: &mut Stk, t: &Token, body: &Token) -> Range {
        let id = t.id();
        let reason = if matches!(&*t.inner, InnerToken::T_KshCoprocess(_)) {
            "backgrounding '|&'"
        } else {
            "backgrounding '&'"
        };
        let start = self.new_structural_node();
        let fork = self
            .subshell(stk, id, reason, async |b, stk| b.build(stk, body).await)
            .await;
        let pid = self.new_node_range(CFNode::CFSetBackgroundPid(id));
        let status = self.new_node_range(CFNode::CFSetExitCode(id));
        self.link_range(start, fork);
        // Add a join from the fork to warn about variable changes
        self.link_range_as(CFEdge::CFEFalseFlow, fork, pid);
        self.link_ranges(start, &[pid, status])
    }

    async fn build_bats_test(
        &mut self,
        stk: &mut Stk,
        id: Id,
        commands_for_locals: &'static [&'static str],
        body: &Token,
    ) -> Range {
        let status = self.new_node_range(apply_single(
            id,
            CFEffect::CFWriteVariable("status".to_string(), CFValue::CFValueInteger),
        ));
        let output = self.new_node_range(apply_single(
            id,
            CFEffect::CFWriteVariable("output".to_string(), CFValue::CFValueString),
        ));
        let saved_commands =
            std::mem::replace(&mut self.ctx.commands_for_locals, commands_for_locals);
        let main = self
            .with_return(stk, async |b, stk| b.build(stk, body).await)
            .await;
        self.ctx.commands_for_locals = saved_commands;
        let end = self.new_node_range(CFNode::CFDropLocalVariables);
        self.link_ranges(status, &[output, main, end])
    }

    async fn build_coproc(
        &mut self,
        stk: &mut Stk,
        id: Id,
        name: Option<&Token>,
        body: &Token,
    ) -> Range {
        let maybe_name = name.map_or_else(|| Some("COPROC".to_string()), get_literal_string);
        let parent_node = maybe_name.map_or(CFNode::CFStructuralNode, |s| {
            apply_single(id, CFEffect::CFWriteVariable(s, CFValue::CFValueArray))
        });
        let start = self.new_structural_node();
        let parent = self.new_node_range(parent_node);
        let child = self
            .subshell(stk, id, "coproc", async |b, stk| b.build(stk, body).await)
            .await;
        let end = self.new_node_range(CFNode::CFSetExitCode(id));
        self.link_range(start, parent);
        self.link_range(start, child);
        self.link_range(parent, end);
        self.link_range_as(CFEdge::CFEFalseFlow, child, end);
        Range(start.0, end.1)
    }

    async fn build_fd_redirect(
        &mut self,
        stk: &mut Stk,
        id: Id,
        fd: &str,
        target: &Token,
    ) -> Range {
        let name: String = fd[1..].chars().take_while(|c| *c != '}').collect();
        let expression = self.build(stk, target).await;
        let effect = if is_closing_file_op(target) {
            apply_single(id, CFEffect::CFReadVariable(name))
        } else {
            apply_single(id, CFEffect::CFWriteVariable(name, CFValue::CFValueInteger))
        };
        let rw = self.new_node_range(effect);
        self.link_range(expression, rw)
    }

    async fn build_for_arithmetic(
        &mut self,
        stk: &mut Stk,
        init: &Token,
        cond: &Token,
        step: &Token,
        body: &[Token],
    ) -> Range {
        let init_r = self.build(stk, init).await;
        let cond_r = self.build(stk, cond).await;
        let body_r = self.sequentially(stk, body).await;
        let inc_r = self.build(stk, step).await;
        let end = self.new_structural_node();
        self.link_ranges(init_r, &[cond_r, body_r, inc_r]);
        self.link_range(cond_r, end);
        self.link_range(inc_r, cond_r);
        Range(init_r.0, end.1)
    }

    async fn build_function(
        &mut self,
        stk: &mut Stk,
        id: Id,
        name: &str,
        commands_for_locals: &'static [&'static str],
        body: &Token,
    ) -> Range {
        let (entry, exit) = self
            .function_body(stk, name, commands_for_locals, body)
            .await;
        let definition = self.new_node_range(apply_single(
            id,
            CFEffect::CFDefineFunction(name.to_string(), id, entry, exit),
        ));
        let exe = self.new_node_range(CFNode::CFSetExitCode(id));
        self.link_range(definition, exe)
    }

    /// The nodes at the start and the end of a function. Nothing leads to them: a call runs them.
    async fn function_body(
        &mut self,
        stk: &mut Stk,
        name: &str,
        commands_for_locals: &'static [&'static str],
        body: &Token,
    ) -> (Node, Node) {
        let saved_exit = self.ctx.exit_target;
        self.ctx.exit_target = None;
        let entry = self.new_node_range(CFNode::CFEntryPoint(format!("function {name}")));
        let f = self
            .with_function_scope(stk, commands_for_locals, async |b, stk| {
                b.build(stk, body).await
            })
            .await;
        let range = self.link_range(entry, f);
        self.ctx.exit_target = saved_exit;
        (range.0, range.1)
    }

    async fn build_proc_sub(&mut self, stk: &mut Stk, id: Id, op: &str, list: &[Token]) -> Range {
        let start = self.new_structural_node();
        let reason = format!("{op}() process substitution");
        let body = self
            .subshell(stk, id, &reason, async |b, stk| {
                b.sequentially(stk, list).await
            })
            .await;
        let end = self.new_structural_node();
        self.link_range(start, body);
        self.link_range_as(CFEdge::CFEFalseFlow, body, end);
        self.link_range(start, end)
    }

    async fn build_source_command(
        &mut self,
        stk: &mut Stk,
        original_command: &Token,
        inlined_source: &Token,
    ) -> Range {
        let cmd = self.build(stk, original_command).await;
        if self.params.cf_source_as_boundary {
            // Data-flow boundary: do not inline the sourced body into the CFG.
            // Functions/vars it defines become opaque here; the file is
            // analyzed on its own when it is itself an input.
            return cmd;
        }
        // A `return` in the file ends the file. The script goes on.
        let end = self.new_structural_node();
        let saved = self.ctx.return_target.replace(end.0);
        let inline = self
            .with_return(stk, async |b, stk| b.build(stk, inlined_source).await)
            .await;
        self.ctx.return_target = saved;
        self.link_ranges(cmd, &[inline, end])
    }
    // compound builders

    async fn build_dollar_braced(&mut self, stk: &mut Stk, id: Id, op: &Token) -> Range {
        let str = oversimplify_concat(op);
        let modifier = get_braced_modifier(self.dialect, &str);
        let reference = get_braced_reference(self.dialect, &str);
        let indices = get_index_references(self.dialect, &str);
        let offsets = get_offset_references(self.dialect, &str);
        let vals = self.build(stk, op).await;
        let mut others = Vec::new();
        for x in indices.iter().chain(offsets.iter()) {
            let r =
                node_to_range(self.new_node(apply_single(id, CFEffect::CFReadVariable(x.clone()))));
            others.push(r);
        }
        let deps = self.link_ranges(vals, &others);
        let read = node_to_range(self.new_node(apply_single(
            id,
            CFEffect::CFReadVariable(reference.clone()),
        )));
        let total_read = self.link_range(deps, read);
        if modifier.starts_with('=') || modifier.starts_with(":=") {
            let optional_assign = self.new_node_range(apply_single(
                id,
                CFEffect::CFWriteVariable(reference, CFValue::CFValueString),
            ));
            let result = self.new_structural_node();
            self.link_range(optional_assign, result);
            self.link_range(total_read, result)
        } else {
            total_read
        }
    }

    async fn build_if(
        &mut self,
        stk: &mut Stk,
        id: Id,
        clauses: &[IfClause],
        elses: &[Token],
    ) -> Range {
        let start = self.new_structural_node();
        // doBranches: fold over clauses, chaining conds; accumulate action ranges.
        let mut result: Vec<Range> = Vec::new();
        let mut cursor = start;
        for (conds, thens) in clauses {
            let cond = self
                .as_condition(stk, async |b, stk| b.sequentially(stk, conds).await)
                .await;
            let action = self.sequentially(stk, thens).await;
            self.link_range(cursor, cond);
            self.link_range(cond, action);
            result.push(action);
            cursor = cond;
        }
        // final else / implicit exit code
        let rest = if elses.is_empty() {
            self.new_node_range(CFNode::CFSetExitCode(id))
        } else {
            self.sequentially(stk, elses).await
        };
        self.link_range(cursor, rest);
        result.push(rest);
        let end = self.new_structural_node();
        for r in &result {
            self.link_range(*r, end);
        }
        Range(start.0, end.1)
    }

    async fn build_pipeline(&mut self, stk: &mut Stk, id: Id, cmds: &[Token]) -> Range {
        let start = self.new_structural_node();
        let in_the_shell = self.params.cf_last_commands.run_in_the_shell(id);
        let (leading, last) = self.build_pipe(stk, id, in_the_shell, cmds).await;
        let end = self.new_node_range(CFNode::CFSetExitCode(id));
        for c in &leading {
            self.link_range(start, *c);
        }
        for c in &leading {
            self.link_range_as(CFEdge::CFEFalseFlow, *c, end);
        }
        let mut chain = last;
        chain.push(end);
        self.link_ranges(start, &chain)
    }

    async fn build_pipe(
        &mut self,
        stk: &mut Stk,
        id: Id,
        lp: bool,
        cmds: &[Token],
    ) -> (Vec<Range>, Vec<Range>) {
        // Upstream recurses once per command. This loop also builds each
        // subshell before the rest of the pipeline.
        let mut leading = Vec::new();
        let mut cmds = cmds;
        loop {
            if lp && cmds.len() == 1 {
                let last = self.build(stk, &cmds[0]).await;
                return (leading, vec![last]);
            }
            let Some((first, rest)) = cmds.split_first() else {
                return (leading, Vec::new());
            };
            let this = self
                .subshell(stk, id, "pipeline", async |b, stk| {
                    b.build(stk, first).await
                })
                .await;
            leading.push(this);
            cmds = rest;
        }
    }

    async fn build_case(
        &mut self,
        stk: &mut Stk,
        _id: Id,
        word: &Token,
        cases: &[CaseClause],
    ) -> Range {
        let start = self.new_structural_node();
        let end = self.new_structural_node();
        let token = self.build(stk, word).await;
        // Each branch: (condNode, bodyNode, nextCondNode, nextBodyNode)
        let mut branches: Vec<(Range, Range, Range, Range)> = Vec::new();
        for (typ, cond, body) in cases {
            let branch = self.build_branch(stk, end, *typ, cond, body).await;
            branches.push(branch);
        }

        let Some(&(first_cond, _, _, _)) = branches.first() else {
            return Range(start.0, end.1);
        };

        self.link_range(start, token);
        self.link_range(token, first_cond);
        // neighbors = zip branches (tail branches ++ [(end, end, _, _)])
        for i in 0..branches.len() {
            let (_, _, next_cond, next_body) = branches[i];
            let (cond2, body2) = branches
                .get(i + 1)
                .map_or((end, end), |&(c, b, _, _)| (c, b));
            self.link_branch(next_cond, next_body, cond2, body2);
        }

        Range(start.0, end.1)
    }

    async fn build_branch(
        &mut self,
        stk: &mut Stk,
        end: Range,
        typ: CaseType,
        cond: &[Token],
        body: &[Token],
    ) -> (Range, Range, Range, Range) {
        let body_node = self.sequentially(stk, body).await;
        let cond_node = self.build_case_cond(stk, body_node, cond).await;
        let next_cond_node = self.new_structural_node();
        let next_body_node = self.new_structural_node();
        match typ {
            CaseType::CaseBreak => self.link_range(body_node, end),
            CaseType::CaseFallThrough => self.link_range(body_node, next_body_node),
            CaseType::CaseContinue => self.link_range(body_node, next_cond_node),
        };
        self.link_range(cond_node, next_cond_node);
        (cond_node, body_node, next_cond_node, next_body_node)
    }

    // for a | b | c, evaluate each in turn and allow short circuiting
    async fn build_case_cond(&mut self, stk: &mut Stk, body: Range, list: &[Token]) -> Range {
        // `buildCond` recurses on the tail before linking an alternative to
        // the rest, so the links to the rest are added from the back.
        let mut alts: Vec<(Range, bool)> = Vec::new();
        for alt in list {
            let alt_node = self.build(stk, alt).await;
            self.link_range(alt_node, body);
            let is_catch_all = word_to_exact_pseudo_glob(alt)
                .is_some_and(|pg| pseudo_glob_is_superset_of(&pg, &[PseudoGlob::Many]));
            alts.push((alt_node, is_catch_all));
        }
        let mut next_node = self.new_structural_node();
        for &(alt_node, is_catch_all) in alts.iter().rev() {
            if !is_catch_all {
                self.link_range(alt_node, next_node);
            }
            next_node = Range(alt_node.0, next_node.1);
        }
        next_node
    }

    fn link_branch(&mut self, next_cond: Range, next_body: Range, cond2: Range, body2: Range) {
        self.link_range(next_cond, cond2);
        self.link_range(next_body, body2);
    }

    async fn for_in_helper(
        &mut self,
        stk: &mut Stk,
        id: Id,
        name: &str,
        words: &[Token],
        body: &[Token],
    ) -> Range {
        let entry = self.new_structural_node();
        let expansion = self.sequentially(stk, words).await;
        let assignment_choice = self.new_structural_node();
        let assignments: Vec<Range> = if words.is_empty() || words.iter().any(will_split) {
            vec![self.new_node_range(apply_single(
                id,
                CFEffect::CFWriteVariable(name.to_string(), CFValue::CFValueString),
            ))]
        } else {
            words
                .iter()
                .map(|t| {
                    let parts = token_to_parts(self.dialect, t);
                    self.new_node_range(apply_single(
                        id,
                        CFEffect::CFWriteVariable(
                            name.to_string(),
                            CFValue::CFValueComputed(t.id, parts),
                        ),
                    ))
                })
                .collect()
        };
        let body_r = self.sequentially(stk, body).await;
        let exit = self.new_structural_node();
        self.link_ranges(entry, &[expansion, assignment_choice]);
        for a in &assignments {
            self.link_ranges(assignment_choice, &[*a, body_r]);
        }
        self.link_range(body_r, exit);
        self.link_range(expansion, exit);
        self.link_range(body_r, assignment_choice);
        Range(entry.0, exit.1)
    }

    async fn while_helper(
        &mut self,
        stk: &mut Stk,
        id: Id,
        cond: &[Token],
        body: &[Token],
    ) -> Range {
        let cond_range = self
            .as_condition(stk, async |b, stk| b.sequentially(stk, cond).await)
            .await;
        let body_range = self.sequentially(stk, body).await;
        let end = self.new_node_range(CFNode::CFSetExitCode(id));
        self.link_range(cond_range, body_range);
        self.link_range(body_range, cond_range);
        self.link_range(cond_range, end)
    }

    // assignments

    async fn build_assignment(&mut self, stk: &mut Stk, scope: Option<Scope>, t: &Token) -> Range {
        let op = match &*t.inner {
            InnerToken::T_Assignment {
                mode,
                var,
                indices,
                value,
            } => {
                let expand = self.build(stk, value).await;
                let index = self.sequentially(stk, indices).await;
                let read = match mode {
                    AssignmentMode::Append => self
                        .new_node_range(apply_single(t.id, CFEffect::CFReadVariable(var.clone()))),
                    AssignmentMode::Assign => self.none(),
                };
                let value_type = assignment_value(self.dialect, t.id, *mode, var, indices, value);
                let effect = match scope {
                    Some(Scope::PrefixScope) => CFEffect::CFWritePrefix(var.clone(), value_type),
                    Some(Scope::LocalScope) => CFEffect::CFWriteLocal(var.clone(), value_type),
                    Some(Scope::GlobalScope) => CFEffect::CFWriteGlobal(var.clone(), value_type),
                    None => CFEffect::CFWriteVariable(var.clone(), value_type),
                };
                let write = self.new_node_range(apply_single(t.id, effect));
                self.link_ranges(expand, &[index, read, write])
            }
            _ => self.none(),
        };
        self.register_node(t.id, op);
        op
    }

    // command dispatch (handleCommand)

    async fn handle_command(
        &mut self,
        stk: &mut Stk,
        cmd_id: Id,
        vars: &[Token],
        mut words: &[Token],
        mut literal_cmd: Option<String>,
    ) -> Range {
        // `builtin cmd ..` is handled as `cmd ..`, however many times it is
        // repeated.
        while literal_cmd.as_deref() == Some("builtin") && words.len() > 1 {
            literal_cmd = get_literal_string(&words[1]);
            words = &words[1..];
        }
        match literal_cmd.as_deref() {
            Some("exit") => {
                self.regular_expansion(stk, vars, words, async |b, _stk| b.handle_exit())
                    .await
            }
            Some("return") => {
                self.regular_expansion(stk, vars, words, async |b, _stk| b.handle_return(cmd_id))
                    .await
            }
            Some("unset") => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_unset(words)
                })
                .await
            }
            Some(name @ ("declare" | "local" | "typeset" | "readonly")) => {
                self.handle_declare(stk, cmd_id, name, words).await
            }
            Some("shopt") if names_word(words, "localvar_inherit") => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_localvar_inherit(cmd_id, words)
                })
                .await
            }
            Some("printf") => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_printf(words)
                })
                .await
            }
            Some("wait") => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_wait(words)
                })
                .await
            }
            Some("mapfile" | "readarray") => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_mapfile(cmd_id, words)
                })
                .await
            }
            Some("read") => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_read(cmd_id, words)
                })
                .await
            }
            Some(name) if FLAG_DEFINITIONS.contains(&name) => {
                self.regular_expansion_with_status(stk, cmd_id, vars, words, async |b, _stk| {
                    b.handle_define(words)
                })
                .await
            }
            Some("command") => {
                if words.len() <= 1 {
                    self.handle_others(stk, cmd_id, vars, words, literal_cmd)
                        .await
                } else {
                    let lit = get_literal_string(&words[1]);
                    self.handle_others(stk, cmd_id, vars, &words[1..], lit)
                        .await
                }
            }
            _ => {
                self.handle_others(stk, cmd_id, vars, words, literal_cmd)
                    .await
            }
        }
    }

    async fn handle_others(
        &mut self,
        stk: &mut Stk,
        id: Id,
        vars: &[Token],
        args: &[Token],
        cmd: Option<String>,
    ) -> Range {
        self.regular_expansion(stk, vars, args, async |b, _stk| {
            let exe = b.new_node_range(CFNode::CFExecuteCommand(cmd));
            let status = b.new_node_range(CFNode::CFSetExitCode(id));
            b.link_range(exe, status)
        })
        .await
    }

    async fn regular_expansion(
        &mut self,
        stk: &mut Stk,
        vars: &[Token],
        args: &[Token],
        p: impl AsyncFnOnce(&mut Self, &mut Stk) -> Range,
    ) -> Range {
        let args_r = self.sequentially(stk, args).await;
        let mut ranges = Vec::new();
        for v in vars {
            let a = self
                .build_assignment(stk, Some(Scope::PrefixScope), v)
                .await;
            ranges.push(a);
        }
        let exe = p(self, stk).await;
        let fails = self.failures.contains(&exe.1);
        ranges.push(exe);
        if !vars.is_empty() {
            let drop = self.new_node_range(CFNode::CFDropPrefixAssignments);
            if fails {
                self.failures.insert(drop.1);
            }
            ranges.push(drop);
        }
        self.link_ranges(args_r, &ranges)
    }

    async fn regular_expansion_with_status(
        &mut self,
        stk: &mut Stk,
        cmd_id: Id,
        vars: &[Token],
        args: &[Token],
        p: impl AsyncFnOnce(&mut Self, &mut Stk) -> Range,
    ) -> Range {
        let initial = self.regular_expansion(stk, vars, args, p).await;
        let status = self.new_node_range(CFNode::CFSetExitCode(cmd_id));
        self.link_range(initial, status)
    }

    fn handle_exit(&mut self) -> Range {
        let exit = if let Some(target) = self.ctx.exit_target {
            let exit = self.new_node(CFNode::CFResolvedExit);
            self.link(exit, target, CFEdge::CFEExit);
            exit
        } else {
            self.new_node(CFNode::CFUnresolvedExit)
        };
        let end = Range(exit, self.new_node(CFNode::CFUnreachable));
        self.ctx.before_exit.map_or(end, |always| {
            let start = self.new_structural_node();
            self.link(start.0, always, CFEdge::CFEFlow);
            self.link_range(start, end)
        })
    }

    fn handle_return(&mut self, cmd_id: Id) -> Range {
        let Some(target) = self.ctx.return_target else {
            self.fail("missing return target");
            return self.none();
        };
        let ret = self.new_node(CFNode::CFStructuralNode);
        self.link(ret, target, CFEdge::CFEFlow);
        // With nothing to return from, bash gives an error and goes on. The other shells
        // end the script. The same file can also be sourced, so `return || exit` ends it
        // either way. Without a shebang and a second command, sourcing is all it is for.
        let can_fail = self.dialect == Dialect::Bash
            && !self.ctx.has_return
            && (self.has_shebang || self.ctx.is_condition);
        let next = self.new_node(if can_fail {
            CFNode::CFSetExitCode(cmd_id)
        } else {
            CFNode::CFUnreachable
        });
        if can_fail {
            self.link(ret, next, CFEdge::CFEFlow);
            self.failures.insert(next);
        }
        Range(ret, next)
    }

    fn handle_localvar_inherit(&mut self, cmd_id: Id, words: &[Token]) -> Range {
        let has = |flags: &[(String, (Token, Token))], flag: &str| lookup(flag, flags).is_some();
        let value = match get_gnu_opts("supqo", &words[1..]) {
            // The option is none of those of `set -o`, and bash refuses both at once.
            Some(flags) if has(&flags, "o") || has(&flags, "s") == has(&flags, "u") => {
                return self.none();
            }
            Some(flags) => Some(has(&flags, "s")),
            None => None,
        };
        let effect = IdTagged::new(cmd_id, CFEffect::CFInheritLocals(value));
        self.new_node_range(CFNode::CFApplyEffects(vec![effect]))
    }

    fn handle_unset(&mut self, words: &[Token]) -> Range {
        let args = &words[1..];
        // pairs :: [(flagString, token)]
        let pairs: Vec<(String, Token)> = get_gnu_opts("vfn", args).map_or_else(
            || args.iter().map(|c| (String::new(), c.clone())).collect(),
            |flags| {
                flags
                    .into_iter()
                    .map(|(s, (flag, _val))| (s, flag))
                    .collect()
            },
        );
        let names: Vec<&(String, Token)> = pairs.iter().filter(|(s, _)| s.is_empty()).collect();
        let flag_names: Vec<&String> = pairs
            .iter()
            .filter(|(s, _)| !s.is_empty())
            .map(|(s, _)| s)
            .collect();
        let literal_names = names
            .iter()
            .filter_map(|(_, t)| get_literal_string(t).map(|s| (t.clone(), s)));

        let ctor: fn(String) -> CFEffect = if flag_names.iter().any(|s| *s == "n") {
            CFEffect::CFUndefineNameref
        } else if flag_names.iter().any(|s| *s == "v") {
            CFEffect::CFUndefineVariable
        } else if flag_names.iter().any(|s| *s == "f") {
            CFEffect::CFUndefineFunction
        } else {
            CFEffect::CFUndefine
        };
        let effects: Vec<IdTagged<CFEffect>> = literal_names
            .map(|(token, name)| IdTagged::new(token.id, ctor(name)))
            .collect();
        self.new_node_range(CFNode::CFApplyEffects(effects))
    }

    async fn handle_declare(
        &mut self,
        stk: &mut Stk,
        cmd_id: Id,
        command: &str,
        words: &[Token],
    ) -> Range {
        let args = &words[1..];

        let opts: Vec<String> = get_generic_opts(args).into_iter().map(|(s, _)| s).collect();
        let associative = opts.iter().any(|s| s == "A");
        let array = opts.iter().any(|s| s == "a") || associative;
        let integer = opts.iter().any(|s| s == "i");
        let global = opts.iter().any(|s| s == "g");
        let export = opts.iter().any(|s| s == "x");
        let func = opts.iter().any(|s| s == "f" || s == "F");
        // 'readonly' is like 'declare -r', except it doesn't make variables local
        let readonly = opts.iter().any(|s| s == "r") || command == "readonly";

        let mut added_props: BTreeSet<CFVariableProp> = BTreeSet::new();
        if array {
            added_props.insert(CFVariableProp::CFVPArray);
        }
        if integer {
            added_props.insert(CFVariableProp::CFVPInteger);
        }
        if export {
            added_props.insert(CFVariableProp::CFVPExport);
        }
        if associative {
            added_props.insert(CFVariableProp::CFVPAssociative);
        }
        // 'readonly -f' and 'declare -rf' apply to functions, not variables
        if readonly && !func {
            added_props.insert(CFVariableProp::CFVPReadonly);
        }

        // find "ia" from `declare +i +a`
        let unset_options: String = args
            .iter()
            .filter_map(get_literal_string)
            .filter(|s| s.starts_with('+'))
            .flat_map(|s| s.chars().skip(1).collect::<Vec<_>>())
            .collect();
        let mut removed_props: BTreeSet<CFVariableProp> = BTreeSet::new();
        if unset_options.contains('i') {
            removed_props.insert(CFVariableProp::CFVPInteger);
        }
        if unset_options.contains('x') {
            removed_props.insert(CFVariableProp::CFVPExport);
        }

        let (writer, scope): (fn(String, CFValue) -> CFEffect, _) = if global {
            (CFEffect::CFWriteGlobal, Some(Scope::GlobalScope))
        } else if self.ctx.commands_for_locals.contains(&command) {
            (CFEffect::CFWriteLocal, Some(Scope::LocalScope))
        } else {
            (CFEffect::CFWriteVariable, None)
        };

        let inherits = if opts.iter().any(|s| s == "I") || self.dialect.keeps_the_value_of_a_local()
        {
            Some(Inherits::Always)
        } else {
            (self.dialect == Dialect::Bash).then_some(Inherits::ByOption)
        };
        // mconcat of per-arg (evaluated, assignments, added, removed)
        let mut effects = DeclareEffects::default();
        for a in args {
            if let Some(inherits) = inherits
                && scope == Some(Scope::LocalScope)
                && let Some(name) = declared_name(self.dialect, a)
            {
                let effect = CFEffect::CFInheritLocal(name, inherits);
                effects.assignments.push(IdTagged::new(a.id, effect));
            }
            to_effects(
                self.dialect,
                &mut effects,
                a,
                writer,
                scope,
                &added_props,
                &removed_props,
            );
        }
        let DeclareEffects {
            evaluated,
            assignments,
            added,
            removed,
        } = effects;

        let before = self.sequentially(stk, &evaluated).await;
        // One node each, since `declare a=(1) a=2` changes the variable twice.
        let mut assignments_r = self.new_structural_node();
        for assignment in assignments {
            let next = self.new_node_range(CFNode::CFApplyEffects(vec![assignment]));
            assignments_r = self.link_range(assignments_r, next);
        }
        let added_r = if added.is_empty() {
            self.new_structural_node()
        } else {
            self.new_node_range(CFNode::CFApplyEffects(added))
        };
        let removed_r = if removed.is_empty() {
            self.new_structural_node()
        } else {
            self.new_node_range(CFNode::CFApplyEffects(removed))
        };
        let result = self.new_node_range(CFNode::CFSetExitCode(cmd_id));
        self.link_ranges(before, &[assignments_r, added_r, removed_r, result])
    }

    fn handle_printf(&mut self, words: &[Token]) -> Range {
        let args = &words[1..];
        let find_var = (|| {
            let flags = get_bsd_opts("v:", args)?;
            let (_flag, arg) = lookup("v", &flags)?;
            let name = get_literal_string(&arg)?;
            Some(IdTagged::new(
                arg.id,
                CFEffect::CFWriteVariable(name, CFValue::CFValueString),
            ))
        })();
        self.new_node_range(CFNode::CFApplyEffects(find_var.into_iter().collect()))
    }

    fn handle_wait(&mut self, words: &[Token]) -> Range {
        let args = &words[1..];
        let flags = get_generic_opts(args);
        let find_var = (|| {
            let (_flag, arg) = lookup("p", &flags)?;
            let name = get_literal_string(&arg)?;
            Some(IdTagged::new(
                arg.id,
                CFEffect::CFWriteVariable(name, CFValue::CFValueInteger),
            ))
        })();
        self.new_node_range(CFNode::CFApplyEffects(find_var.into_iter().collect()))
    }

    fn handle_mapfile(&mut self, cmd_id: Id, words: &[Token]) -> Range {
        let args = &words[1..];
        let get_from_arg = || -> Option<(Id, String)> {
            let flags = get_gnu_opts(FLAGS_FOR_MAPFILE, args)?;
            let (_, arg) = lookup("", &flags)?;
            let name = get_literal_string(&arg)?;
            Some((arg.id, name))
        };
        let get_from_fallback = || -> Option<(Id, String)> {
            args.iter().rev().find_map(|c| {
                let name = get_literal_string(c)?;
                if is_variable_name(self.dialect, &name) {
                    Some((c.id, name))
                } else {
                    None
                }
            })
        };
        let (id, name) = get_from_arg()
            .or_else(get_from_fallback)
            .unwrap_or_else(|| (cmd_id, "MAPFILE".to_string()));
        let effect = IdTagged::new(id, CFEffect::CFWriteVariable(name, CFValue::CFValueArray));
        self.new_node_range(CFNode::CFApplyEffects(vec![effect]))
    }

    fn handle_read(&mut self, cmd_id: Id, words: &[Token]) -> Range {
        let args = &words[1..];

        // Trailing run of literal args (or REPLY). Shared fallback, used both
        // when getGnuOpts fails to parse and when `-a`'s value is not a valid
        // array literal. Matches AnalyzerLib's getLiteralOfDataType, which
        // rejects `-`-prefixed values so control falls back to the trailing
        // literals (e.g. `read -ar foo`: getGnuOpts binds `-a`'s value to the
        // bundled token `-ar`, which is not a real name, so `foo` is recorded
        // via this fallback instead of a bogus `-ar` array write).
        let fallback = |args: &[Token]| -> Vec<IdTagged<CFEffect>> {
            let mut names: Vec<(Id, String)> = Vec::new();
            for c in args.iter().rev() {
                match get_literal_string(c) {
                    Some(s) => names.push((c.id, s)),
                    None => break,
                }
            }
            names.reverse();
            let names_or_default = if names.is_empty() {
                vec![(cmd_id, "REPLY".to_string())]
            } else {
                names
            };
            let has_dash_a = get_generic_opts(args).iter().any(|(s, _)| s == "a");
            let value = if has_dash_a {
                CFValue::CFValueArray
            } else {
                CFValue::CFValueString
            };
            names_or_default
                .into_iter()
                .map(|(id, name)| IdTagged::new(id, CFEffect::CFWriteVariable(name, value.clone())))
                .collect()
        };

        // `-a NAME` names a valid array literal. None when there is no `-a`, or
        // its value is not a literal, or the literal is `-`-prefixed (a bundled
        // flag such as `-ar`, not a real variable name).
        let with_array = |flags: &[(String, (Token, Token))]| -> Option<Vec<IdTagged<CFEffect>>> {
            let (_, token) = lookup("a", flags)?;
            let name = get_literal_string(&token)?;
            if name.starts_with('-') {
                return None;
            }
            Some(vec![IdTagged::new(
                token.id,
                CFEffect::CFWriteVariable(name, CFValue::CFValueArray),
            )])
        };
        let with_fields = |flags: &[(String, (Token, Token))]| -> Vec<IdTagged<CFEffect>> {
            flags
                .iter()
                .filter_map(|(s, (t, _))| {
                    if !s.is_empty() {
                        return None;
                    }
                    let name = get_literal_string(t)?;
                    Some(IdTagged::new(
                        t.id,
                        CFEffect::CFWriteVariable(name, CFValue::CFValueString),
                    ))
                })
                .collect()
        };

        let main: Vec<IdTagged<CFEffect>> = get_gnu_opts(FLAGS_FOR_READ, args).map_or_else(
            || fallback(args),
            |flags| {
                if lookup("a", &flags).is_some() {
                    // `-a` present: use its array name, else fall back to the
                    // trailing literal run (the `-a` value wasn't a real name).
                    with_array(&flags).unwrap_or_else(|| fallback(args))
                } else {
                    with_fields(&flags)
                }
            },
        );
        self.new_node_range(CFNode::CFApplyEffects(main))
    }

    fn handle_define(&mut self, words: &[Token]) -> Range {
        let args = &words[1..];
        let find_var = (|| {
            let name = args.get(1)?;
            let str = get_literal_string(name)?;
            if !is_variable_name(self.dialect, &str) {
                return None;
            }
            Some(IdTagged::new(
                name.id,
                CFEffect::CFWriteVariable(str, CFValue::CFValueString),
            ))
        })();
        self.new_node_range(CFNode::CFApplyEffects(find_var.into_iter().collect()))
    }
}

/// The concatenated per-argument outputs of `handleDeclare`'s `toEffects`.
#[derive(Default)]
struct DeclareEffects {
    evaluated: Vec<Token>,
    assignments: Vec<IdTagged<CFEffect>>,
    added: Vec<IdTagged<CFEffect>>,
    removed: Vec<IdTagged<CFEffect>>,
}

/// Whether one of the arguments of a command is this word.
fn names_word(words: &[Token], word: &str) -> bool {
    let mut arguments = words.iter().skip(1);
    arguments.any(|t| get_literal_string(t).as_deref() == Some(word))
}

/// The variable that an argument of `declare` names.
fn declared_name(dialect: Dialect, argument: &Token) -> Option<String> {
    if let InnerToken::T_Assignment { var, .. } = &*argument.inner {
        return Some(var.clone());
    }
    let text = get_literal_string_def("\0", argument);
    let name = var_assign_match(dialect, &text).unwrap_or(text);
    is_variable_name(dialect, &name).then_some(name)
}

/// `toEffects` from `handleDeclare`, appending one argument's effects to `out`.
fn to_effects(
    dialect: Dialect,
    out: &mut DeclareEffects,
    a: &Token,
    w: fn(String, CFValue) -> CFEffect,
    sc: Option<Scope>,
    added_props: &BTreeSet<CFVariableProp>,
    removed_props: &BTreeSet<CFVariableProp>,
) {
    if let InnerToken::T_Assignment {
        mode,
        var,
        indices,
        value,
    } = &*a.inner
    {
        out.evaluated.extend(indices.iter().cloned());
        out.evaluated.push(value.clone());
        let written = assignment_value(dialect, a.id, *mode, var, indices, value);
        out.assignments
            .push(IdTagged::new(a.id, w(var.clone(), written)));
        if !added_props.is_empty() {
            out.added.push(IdTagged::new(
                a.id,
                CFEffect::CFSetProps(sc, var.clone(), added_props.clone()),
            ));
        }
        if !removed_props.is_empty() {
            // NB: CFG.hs passes addedProps here (guarded by removedProps).
            out.removed.push(IdTagged::new(
                a.id,
                CFEffect::CFUnsetProps(sc, var.clone(), added_props.clone()),
            ));
        }
    } else {
        let literal = get_literal_string_def("\0", a);
        let is_known = !literal.contains('\0');
        let m = var_assign_match(dialect, &literal);
        let name = m.clone().unwrap_or_else(|| literal.clone());
        out.evaluated.push(a.clone());
        if !is_variable_name(dialect, &name) {
            // (pre, [], [], [])
        } else if m.is_some() && is_known {
            let after_eq: String = {
                let rest: String = literal.chars().skip_while(|c| *c != '=').collect();
                rest.chars().skip(1).collect()
            };
            out.assignments.push(IdTagged::new(
                a.id,
                w(
                    name.clone(),
                    CFValue::CFValueComputed(a.id, vec![CFStringPart::CFStringLiteral(after_eq)]),
                ),
            ));
            out.added.push(IdTagged::new(
                a.id,
                CFEffect::CFSetProps(sc, name.clone(), added_props.clone()),
            ));
            out.removed.push(IdTagged::new(
                a.id,
                CFEffect::CFUnsetProps(sc, name, removed_props.clone()),
            ));
        } else if m.is_some() {
            out.assignments
                .push(IdTagged::new(a.id, w(name.clone(), CFValue::CFValueString)));
            out.added.push(IdTagged::new(
                a.id,
                CFEffect::CFSetProps(sc, name.clone(), added_props.clone()),
            ));
            out.removed.push(IdTagged::new(
                a.id,
                CFEffect::CFUnsetProps(sc, name, removed_props.clone()),
            ));
        } else {
            // e.g. declare -i x
            out.added.push(IdTagged::new(
                a.id,
                CFEffect::CFSetProps(sc, name.clone(), added_props.clone()),
            ));
            out.removed.push(IdTagged::new(
                a.id,
                CFEffect::CFUnsetProps(sc, name, removed_props.clone()),
            ));
        }
    }
}

// buildGraph

/// `buildGraph :: CFGParameters -> Token -> CFGResult`, for a bash script.
///
/// # Errors
///
/// When an invariant of the graph does not hold, where upstream dies.
pub fn build_graph(params: CFGParameters, root: &Token) -> Result<CFGResult, InternalError> {
    build_graph_as(params, Dialect::Bash, root)
}

/// [`build_graph`] with the dialect that says which names are those of a variable.
///
/// # Errors
///
/// As [`build_graph`].
pub fn build_graph_as(
    params: CFGParameters,
    dialect: Dialect,
    root: &Token,
) -> Result<CFGResult, InternalError> {
    let mut builder = Builder::new(params, dialect);
    // The builder recurses as deep as the script nests. It runs on a heap
    // stack, where that depth costs memory.
    let mut stack = reblessive::Stack::new();
    let root_range = stack.enter(|stk| builder.build_root(stk, root)).finish();
    if let Some(e) = builder.internal_error {
        return Err(e);
    }
    let node_count = builder.next;
    // The eager reference is retained in tests to verify every association
    // against the original ancestor-stack algorithm after graph collapse.
    #[cfg(test)]
    let eager_assoc = builder.eager_assoc;
    #[cfg(not(test))]
    let eager_assoc = Vec::new();
    let base: CFW = (builder.nodes, builder.edges, builder.mapping, eager_assoc);

    // renumberTopologically is commented out in CFG.hs; keep the same.
    let ((nodes, edges, mapping, association), recursive_remapping) =
        collapse_structural_nodes(base);

    let id_to_range: IdMap<Id, (Node, Node)> = {
        let mut m = IdMap::default();
        for (id, r) in &mapping {
            m.insert(*id, *r); // last write wins, like Data.Map.fromList
        }
        m
    };

    let only_real_edges: Vec<(Node, Node, CFEdge)> = edges
        .iter()
        .copied()
        .filter(|(_, _, e)| matches!(e, CFEdge::CFEFlow | CFEdge::CFEExit))
        .collect();

    let main_exit = remap_helper(&recursive_remapping, root_range.1);

    let id_to_nodes = NodeAssociations::new(
        builder.assoc,
        (0..node_count)
            .map(|n| remap_helper(&recursive_remapping, n))
            .collect(),
    );
    #[cfg(test)]
    assert_associations_match(&id_to_nodes, &association);
    #[cfg(not(test))]
    let _ = association;

    let post_dominators = find_post_dominators(main_exit, &nodes, &only_real_edges);

    Ok(CFGResult {
        cf_graph: CFGraph::mk_graph(nodes, edges),
        cf_id_to_range: id_to_range,
        cf_id_to_nodes: id_to_nodes,
        cf_post_dominators: post_dominators,
    })
}

// Graph transforms on CFW (renumber / removeUnnecessaryStructuralNodes)

fn remap_helper(m: &IdMap<Node, Node>, n: Node) -> Node {
    *m.get(&n).unwrap_or(&n)
}

fn remap_effect(m: &IdMap<Node, Node>, e: &IdTagged<CFEffect>) -> IdTagged<CFEffect> {
    match &e.value {
        CFEffect::CFDefineFunction(name, fid, start, end) => IdTagged::new(
            e.id,
            CFEffect::CFDefineFunction(
                name.clone(),
                *fid,
                remap_helper(m, *start),
                remap_helper(m, *end),
            ),
        ),
        _ => e.clone(),
    }
}

fn remap_node(m: &IdMap<Node, Node>, (node, label): &(Node, CFNode)) -> (Node, CFNode) {
    let new_label = match label {
        CFNode::CFApplyEffects(effects) => {
            CFNode::CFApplyEffects(effects.iter().map(|e| remap_effect(m, e)).collect())
        }
        CFNode::CFExecuteSubshell(s, a, b) => {
            CFNode::CFExecuteSubshell(s.clone(), remap_helper(m, *a), remap_helper(m, *b))
        }
        CFNode::CFExecuteFunction(a, b) => {
            CFNode::CFExecuteFunction(remap_helper(m, *a), remap_helper(m, *b))
        }
        other => other.clone(),
    };
    (remap_helper(m, *node), new_label)
}

fn remap_edge(
    m: &IdMap<Node, Node>,
    (from, to, label): &(Node, Node, CFEdge),
) -> (Node, Node, CFEdge) {
    (remap_helper(m, *from), remap_helper(m, *to), *label)
}

fn remap_graph(remap: &IdMap<Node, Node>, g: CFW) -> CFW {
    let (nodes, edges, mapping, assoc) = g;
    (
        nodes.iter().map(|n| remap_node(remap, n)).collect(),
        edges.iter().map(|e| remap_edge(remap, e)).collect(),
        mapping
            .iter()
            .map(|(id, (a, b))| (*id, (remap_helper(remap, *a), remap_helper(remap, *b))))
            .collect(),
        assoc
            .iter()
            .map(|(id, n)| (*id, remap_helper(remap, *n)))
            .collect(),
    )
}

/// Renumber the graph so there are no gaps in node numbers.
#[must_use]
pub fn renumber_graph(g: CFW) -> CFW {
    let mut ids: Vec<Node> = g.0.iter().map(|(n, _)| *n).collect();
    ids.sort_unstable();
    let renumbering: IdMap<Node, Node> = ids.into_iter().enumerate().map(|(i, n)| (n, i)).collect();
    remap_graph(&renumbering, g)
}

/// Renumber the graph in topological order.
#[must_use]
pub fn renumber_topologically(g: CFW) -> CFW {
    let order = topsort(&g.0, &g.1);
    let renumbering: IdMap<Node, Node> =
        order.into_iter().enumerate().map(|(i, n)| (n, i)).collect();
    remap_graph(&renumbering, g)
}

/// Collapse structural nodes that just form long chains like x->x->x.
#[must_use]
pub fn remove_unnecessary_structural_nodes(g: CFW) -> CFW {
    collapse_structural_nodes(g).0
}

/// `removeUnnecessaryStructuralNodes`, also returning its `recursiveRemapping`.
fn collapse_structural_nodes(g: CFW) -> (CFW, IdMap<Node, Node>) {
    let (nodes, edges, mapping, association) = g;

    let is_regular_edge = |e: &(Node, Node, CFEdge)| matches!(e.2, CFEdge::CFEFlow);
    let regular_edges: Vec<(Node, Node, CFEdge)> =
        edges.iter().copied().filter(is_regular_edge).collect();

    let mut in_degree: IdMap<Node, usize> = IdMap::default();
    let mut out_degree: IdMap<Node, usize> = IdMap::default();
    for (from, to, _) in &regular_edges {
        *in_degree.entry(*to).or_insert(0) += 1;
        *out_degree.entry(*from).or_insert(0) += 1;
    }
    let is_linear = |node: Node| {
        *in_degree.get(&node).unwrap_or(&0) == 1 && *out_degree.get(&node).unwrap_or(&0) == 1
    };

    let structural_nodes: IdSet<Node> = nodes
        .iter()
        .filter(|(_, l)| *l == CFNode::CFStructuralNode)
        .map(|(n, _)| *n)
        .collect();
    let candidate_nodes: IdSet<Node> = structural_nodes
        .iter()
        .copied()
        .filter(|n| is_linear(*n))
        .collect();

    // edgesToCollapse = Set of regular edges with both endpoints candidates.
    let mut edges_to_collapse: Vec<(Node, Node, CFEdge)> = regular_edges
        .iter()
        .copied()
        .filter(|(a, b, _)| candidate_nodes.contains(a) && candidate_nodes.contains(b))
        .collect();
    // Emulate S.fromList: dedup + sorted order.
    edges_to_collapse.sort_by_key(|x| (x.0, x.1, x.2));
    edges_to_collapse.dedup();
    let edges_to_collapse_set: IdSet<(Node, Node, CFEdge)> =
        edges_to_collapse.iter().copied().collect();

    // remapping = fromList (map (\(a,b,_) -> (a,b)) edgesToCollapse).
    // Every candidate has out-degree 1, so each key appears once.
    let mut remapping: IdMap<Node, Node> = IdMap::default();
    for (a, b, _) in &edges_to_collapse {
        remapping.insert(*a, *b);
    }

    // `recursiveLookup` follows the remapping to a node that it does not
    // move. Each chain is walked once: every node on a walked path resolves
    // to the same end. A cycle of collapsible nodes, on which upstream would
    // loop, resolves to the node where the walk meets itself.
    let mut resolved: IdMap<Node, Node> = IdMap::default();
    let mut keys: Vec<Node> = remapping.keys().copied().collect();
    keys.sort_unstable();
    for c in keys {
        let mut path: Vec<Node> = Vec::new();
        let mut on_path: IdSet<Node> = IdSet::default();
        let mut node = c;
        let end = loop {
            if let Some(&done) = resolved.get(&node) {
                break done;
            }
            let Some(&next) = remapping.get(&node) else {
                break node;
            };
            if !on_path.insert(node) {
                break node;
            }
            path.push(node);
            node = next;
        };
        for n in path {
            resolved.insert(n, end);
        }
    }
    let recursive_remapping: IdMap<Node, Node> =
        remapping.keys().map(|c| (*c, resolved[c])).collect();

    let filtered_nodes: Vec<(Node, CFNode)> = nodes
        .into_iter()
        .filter(|(n, _)| !recursive_remapping.contains_key(n))
        .collect();
    let filtered_edges: Vec<(Node, Node, CFEdge)> = edges
        .into_iter()
        .filter(|e| !edges_to_collapse_set.contains(e))
        .collect();

    let graph = remap_graph(
        &recursive_remapping,
        (filtered_nodes, filtered_edges, mapping, association),
    );
    (graph, recursive_remapping)
}

// topsort (replaces fgl's topsort)

/// Topological sort matching fgl's `topsort = reverse . postflatten . dff`:
/// DFS forest over nodes in ascending id order, successors in edge order,
/// reverse of the postorder.
#[must_use]
pub fn topsort(nodes: &[(Node, CFNode)], edges: &[(Node, Node, CFEdge)]) -> Vec<Node> {
    let mut succ: IdMap<Node, Vec<Node>> = IdMap::default();
    for (n, _) in nodes {
        succ.entry(*n).or_default();
    }
    for (from, to, _) in edges {
        succ.entry(*from).or_default().push(*to);
    }
    let mut ids: Vec<Node> = nodes.iter().map(|(n, _)| *n).collect();
    ids.sort_unstable();

    let mut visited: IdSet<Node> = IdSet::default();
    let mut postorder: Vec<Node> = Vec::new();

    // iterative DFS producing postorder
    for &root in &ids {
        if visited.contains(&root) {
            continue;
        }
        // stack of (node, child index)
        let mut stack: Vec<(Node, usize)> = vec![(root, 0)];
        visited.insert(root);
        while let Some((node, idx)) = stack.pop() {
            let children = succ.get(&node).cloned().unwrap_or_default();
            if idx < children.len() {
                stack.push((node, idx + 1));
                let c = children[idx];
                if visited.insert(c) {
                    stack.push((c, 0));
                }
            } else {
                postorder.push(node);
            }
        }
    }
    postorder.reverse();
    postorder
}

// Post-dominators (replaces fgl's dom + inlineSubshells)

fn find_terminal_nodes(g: &MutGraph) -> Vec<Node> {
    let mut out = Vec::new();
    for n in g.node_list() {
        match g.labels.get(&n) {
            Some(CFNode::CFUnresolvedExit) => out.push(n),
            Some(CFNode::CFApplyEffects(effects)) => {
                for e in effects {
                    if let CFEffect::CFDefineFunction(_, _, _start, end) = &e.value {
                        out.push(*end);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Change all subshell invocations to instead link directly to their contents, and those of
/// functions without a name.
// The working tuple mirrors the shape used in CFG.hs inlineSubshells.
#[allow(clippy::type_complexity)]
fn inline_subshells(g: &mut MutGraph) {
    // Collect subshells with their (original) incoming/outgoing.
    let mut subs: Vec<(
        Node,
        CFNode,
        Node,
        Node,
        Vec<(Node, CFEdge)>,
        Vec<(Node, CFEdge)>,
    )> = Vec::new();
    for n in g.node_list() {
        if let Some(
            CFNode::CFExecuteSubshell(_, start, end) | CFNode::CFExecuteFunction(start, end),
        ) = g.labels.get(&n).cloned()
        {
            let (incoming, _, label, outgoing) = g.context(n);
            // `ufold` hands `find` the context of a graph that has already had
            // every earlier node taken out of it -- `matchAny` decomposes in
            // ascending node order -- so an edge to or from a lower-numbered
            // node is not in the context at all, and the relink below does not
            // put it back. That is what makes a subshell's predecessors stop
            // reaching the exit once it is inlined, and it is the whole reason
            // `$?` after an `if` whose other branch expands a command
            // substitution post-dominates the condition.
            let incoming = incoming.into_iter().filter(|(p, _)| *p >= n).collect();
            let outgoing = outgoing.into_iter().filter(|(s, _)| *s >= n).collect();
            subs.push((n, label, start, end, incoming, outgoing));
        }
    }
    for (node, label, start, end, incoming, outgoing) in subs {
        // endToNexts safeUpdate first, then subshellToStart.
        let (end_incoming, _, end_label, _) = g.context(end);
        g.safe_update(end_incoming, end, end_label, outgoing);
        g.safe_update(incoming, node, label, vec![(start, CFEdge::CFEFlow)]);
    }
}

/// `findPostDominators mainexit graph` -> array (indexed by node) of the list
/// of post-dominators of each node.
fn find_post_dominators(
    mainexit: Node,
    nodes: &[(Node, CFNode)],
    only_real_edges: &[(Node, Node, CFEdge)],
) -> PostDominators {
    let base = MutGraph::from(nodes, only_real_edges);
    let max_node = base.max_node();

    let mut inlined = base.clone();
    inline_subshells(&mut inlined);

    let terminals = find_terminal_nodes(&inlined);

    // context from the ORIGINAL (only-real-edges) graph, plus terminal edges.
    let (mut incoming, _, label, outgoing) = base.context(mainexit);
    for c in &terminals {
        incoming.push((*c, CFEdge::CFEFlow));
    }
    inlined.safe_update(incoming, mainexit, label, outgoing);

    // reverse and compute dominators from mainexit.
    inlined.grev();
    let (idom, mut has_chain) = dom(&inlined, mainexit);

    // `listArray (0, maxNode)`: nodes past the end of the array have no entry,
    // and an entry that was never written stays the empty list.
    has_chain.truncate(max_node + 1);
    has_chain.resize(max_node + 1, false);
    PostDominators { idom, has_chain }
}

/// The post-dominator relation, as `findPostDominators` produces it.
///
/// Upstream's is `Array Node [Node]`, holding for each node the chain
/// `[n, idom n, .., root]`. Haskell only ever forces the chains
/// `doesPostDominate` asks about, and its `elem` stops at the first hit;
/// building all of them eagerly is quadratic, because in a script that is one
/// long command sequence every chain is as long as the script. So the port
/// keeps the immediate-dominator tree those chains are spelled out from and
/// walks it per query — the same answer, for the work the original does.
#[derive(Debug, Clone, Default)]
pub struct PostDominators {
    /// `idom[n]`: `n`'s immediate post-dominator, for every node reachable
    /// from the exit; the root's is itself. `None` means unreachable.
    idom: Vec<Option<Node>>,
    /// Whether the array had a chain at `n` at all — `n` both labelled in the
    /// graph and reachable. `false` is upstream's empty list.
    has_chain: Vec<bool>,
}

impl PostDominators {
    /// `target `elem` (postDominators ! base)`: is `target` on `base`'s
    /// post-dominator chain? False for a `base` past the end of the array or
    /// with an empty entry, exactly as indexing it and finding `[]` was.
    #[must_use]
    pub fn contains(&self, base: Node, target: Node) -> bool {
        if !self.has_chain.get(base).copied().unwrap_or(false) {
            return false;
        }
        let mut cur = base;
        loop {
            if cur == target {
                return true;
            }
            // Every node on a chain is reachable, so it has an immediate
            // dominator; the root's is itself, which ends the chain.
            let Some(next) = self.idom.get(cur).copied().flatten() else {
                return false;
            };
            if next == cur {
                return false;
            }
            cur = next;
        }
    }

    /// The length of the array upstream indexes, for the bounds assertions.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.has_chain.len()
    }

    /// Whether the array upstream indexes is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.has_chain.is_empty()
    }
}

/// Dominators from `root`, following successor edges.
///
/// Returns `(idom, has_chain)`: `idom[n]` is `n`'s immediate dominator for
/// every node reachable from `root` (the root's is itself), and `has_chain[n]`
/// says whether fgl's `dom` would have produced an entry for `n` at all — the
/// node is both in the graph and reachable. The dominator chain fgl spells out,
/// `[n, idom n, .., root]`, is those two read together; see [`PostDominators`]
/// for why the port stops at the tree instead of materializing every chain.
///
/// Node ids index both vectors directly. They are small and dense (the builder
/// hands them out from a counter), and the chain walk below is the hot loop of
/// the whole CFG phase, where a hash per step showed up as half the run.
fn dom(g: &MutGraph, root: Node) -> (Vec<Option<Node>>, Vec<bool>) {
    let all_nodes = g.node_list();
    // Wide enough for every node id the walk can touch: edge endpoints need
    // not carry a label, so `node_list` alone is not a bound.
    let cap = 1 + [
        g.labels.keys().copied().max(),
        g.succ.keys().copied().max(),
        g.pred.keys().copied().max(),
        g.succ.values().flatten().map(|(n, _)| *n).max(),
        g.pred.values().flatten().map(|(n, _)| *n).max(),
        Some(root),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(0);

    // DFS from root over successors, produce postorder (reachable set).
    let mut visited: IdSet<Node> = IdSet::default();
    let mut postorder: Vec<Node> = Vec::new();
    if g.labels.contains_key(&root) {
        let mut stack: Vec<(Node, usize)> = vec![(root, 0)];
        visited.insert(root);
        while let Some((node, idx)) = stack.pop() {
            let children: Vec<Node> = g
                .succ
                .get(&node)
                .map_or_default(|v| v.iter().map(|(to, _)| *to).collect());
            if idx < children.len() {
                stack.push((node, idx + 1));
                let c = children[idx];
                if visited.insert(c) {
                    stack.push((c, 0));
                }
            } else {
                postorder.push(node);
            }
        }
    }

    // Reverse postorder; assign numbers (root first).
    let mut rpo = postorder.clone();
    rpo.reverse();
    let mut number: Vec<Option<usize>> = vec![None; cap];
    for (i, n) in rpo.iter().enumerate() {
        number[*n] = Some(i);
    }

    // Cooper-Harvey-Kennedy iterative dominators.
    let mut idom: Vec<Option<Node>> = vec![None; cap];
    idom[root] = Some(root);

    let intersect = |mut a: Node, mut b: Node, idom: &[Option<Node>], number: &[Option<usize>]| {
        while a != b {
            while number[a] > number[b] {
                a = idom[a]?;
            }
            while number[b] > number[a] {
                b = idom[b]?;
            }
        }
        Some(a)
    };

    let mut changed = true;
    while changed {
        changed = false;
        for &n in &rpo {
            if n == root {
                continue;
            }
            let preds: Vec<Node> = g
                .pred
                .get(&n)
                .map_or_default(|v| v.iter().map(|(from, _)| *from).collect());
            let mut new_idom: Option<Node> = None;
            for &p in &preds {
                if number[p].is_none() {
                    continue; // unreachable pred
                }
                if idom[p].is_some() {
                    new_idom = new_idom.map_or(Some(p), |cur| intersect(p, cur, &idom, &number));
                }
            }
            if let Some(ni) = new_idom
                && idom[n] != Some(ni)
            {
                idom[n] = Some(ni);
                changed = true;
            }
        }
    }

    // Build result: dominator chain for each node reachable from `root`.
    //
    // fgl's `dom` returns entries ONLY for reachable nodes (its `rest`/`-1`
    // fallback is dead: `fromNode` only ever holds reachable nodes, so the
    // unreachable list is always empty). Callers treat an omitted node as
    // having no post-dominators — `findPostDominators` leaves it at the
    // initialized `[]`. We must NOT assign unreachable nodes the full node
    // set: that would make every node "post-dominate" an unreachable node,
    // e.g. spuriously flagging the recursive calls inside a backgrounded,
    // self-referential function body (`:(){ :|:& };:`) as SC2218.
    let mut has_chain: Vec<bool> = vec![false; cap];
    for &n in &all_nodes {
        if number[n].is_some() {
            has_chain[n] = true;
        }
    }
    (idom, has_chain)
}

// ASTLib helpers ported locally (CFG.hs relies on these)

/// `isVariableStartChar`, and each letter outside ASCII that the parser takes in a name for the
/// dialect.
pub(crate) fn is_variable_start_char(dialect: Dialect, c: char) -> bool {
    c == '_'
        || c.is_ascii_alphabetic()
        || !c.is_ascii()
            && dialect.takes_letters_outside_ascii_in_names()
            && dialect.is_letter_outside_ascii(c)
}
pub(crate) fn is_variable_char(dialect: Dialect, c: char) -> bool {
    is_variable_start_char(dialect, c) || c.is_ascii_digit()
}
pub(crate) fn is_special_variable_char(c: char) -> bool {
    "*@#?-$!".contains(c)
}

/// `isVariableName`.
pub(crate) fn is_variable_name(dialect: Dialect, s: &str) -> bool {
    let mut it = s.chars();
    it.next().is_some_and(|x| {
        is_variable_start_char(dialect, x) && it.all(|c| is_variable_char(dialect, c))
    })
}

/// `getUnquotedLiteral`.
pub(crate) fn get_unquoted_literal(t: &Token) -> Option<String> {
    match &*t.inner {
        InnerToken::T_NormalWord(list) => {
            let mut out = String::new();
            for p in list {
                match &*p.inner {
                    InnerToken::T_Literal(s) => out.push_str(s),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// `getBracedReference`.
#[must_use]
pub fn get_braced_reference(dialect: Dialect, s: &str) -> String {
    let no_prefix = s.strip_prefix(['!', '#']).unwrap_or(s);
    let take_name = |cs: &str| -> Option<String> {
        let end = cs
            .find(|c| !is_variable_char(dialect, c))
            .unwrap_or(cs.len());
        (end > 0).then(|| cs[..end].to_string())
    };
    let get_special = |cs: &str| -> Option<String> {
        cs.chars()
            .next()
            .filter(|&c| is_special_variable_char(c))
            .map(String::from)
    };
    // nameExpansion ('!':next:rest): e.g. ${!foo*}
    let name_expansion = || -> Option<String> {
        let mut rest = s.strip_prefix('!')?.chars();
        let next = rest.next()?;
        if !is_variable_char(dialect, next) {
            return None;
        }
        let first = rest.find(|c| !is_variable_char(dialect, *c))?;
        "*?@".contains(first).then(String::new)
    };

    name_expansion()
        .or_else(|| take_name(no_prefix))
        .or_else(|| get_special(no_prefix))
        .or_else(|| get_special(s))
        .unwrap_or_else(|| s.to_string())
}

/// `getBracedModifier`.
#[must_use]
pub fn get_braced_modifier(dialect: Dialect, s: &str) -> String {
    let var = get_braced_reference(dialect, s);
    // dropModifier: candidates in list-monad order.
    s.strip_prefix(['#', '!'])
        .into_iter()
        .chain(std::iter::once(s))
        .find_map(|a| a.strip_prefix(var.as_str()))
        .unwrap_or_default()
        .to_string()
}

/// What follows the index in `text`, where it starts with one. An index can hold brackets in pairs.
#[must_use]
pub fn after_an_index(text: &str) -> &str {
    let mut depth = 0;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            '\\' => {
                chars.next();
            }
            _ => {}
        }
        if depth == 0 {
            return if c == ']' { &text[at + 1..] } else { text };
        }
    }
    text
}

/// The matches of `[_a-zA-Z][_a-zA-Z0-9]*`, with the letters of the dialect.
fn variable_names_in(dialect: Dialect, mut text: &str) -> Vec<String> {
    let mut names = Vec::new();
    while let Some(start) = text.find(|c| is_variable_start_char(dialect, c)) {
        text = &text[start..];
        let end = text
            .find(|c| !is_variable_char(dialect, c))
            .unwrap_or(text.len());
        names.push(text[..end].to_string());
        text = &text[end..];
    }
    names
}

/// `getIndexReferences`.
pub(crate) fn get_index_references(dialect: Dialect, s: &str) -> Vec<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| mk_regex(r"(\[.*\])"));
    re.captures(s)
        .and_then(|c| c.get(1))
        .map_or_else(Vec::new, |m| variable_names_in(dialect, m.as_str()))
}

/// `getOffsetReferences`.
pub(crate) fn get_offset_references(dialect: Dialect, mods: &str) -> Vec<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| mk_regex(r"^(\[.+\])? *:([^-=?+].*)"));
    re.captures(mods)
        .and_then(|c| c.get(2))
        .map_or_else(Vec::new, |m| variable_names_in(dialect, m.as_str()))
}

/// `variableAssignRegex` match: group 1 of `^([_a-zA-Z][_a-zA-Z0-9]*)=`, with the letters of the
/// dialect. The `^` matches at each line.
fn var_assign_match(dialect: Dialect, s: &str) -> Option<String> {
    s.split('\n')
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| is_variable_name(dialect, name))
        .map(|(name, _)| name.to_string())
}

/// `isUnmodifiedParameterExpansion`.
pub(crate) fn is_unmodified_parameter_expansion(dialect: Dialect, t: &Token) -> bool {
    match &*t.inner {
        InnerToken::T_DollarBraced { braced: false, .. } => true,
        InnerToken::T_DollarBraced { op, .. } => {
            let str = oversimplify_concat(op);
            get_braced_reference(dialect, &str) == str
        }
        _ => false,
    }
}

/// `tokenToParts`.
fn token_to_parts(dialect: Dialect, t: &Token) -> Vec<CFStringPart> {
    use InnerToken::T_DollarArithmetic;
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DollarBracket;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_Literal;
    use InnerToken::T_NormalWord;
    use InnerToken::T_SingleQuoted;
    let mut out = Vec::new();
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        out.push(match &*t.inner {
            T_NormalWord(list) | T_DoubleQuoted(list) => {
                pending.extend(list.iter().rev());
                continue;
            }
            T_SingleQuoted(str) | T_Literal(str) => CFStringPart::CFStringLiteral(str.clone()),
            T_DollarArithmetic(_) | T_DollarBracket(_) => CFStringPart::CFStringInteger,
            T_DollarBraced { op, .. } if is_unmodified_parameter_expansion(dialect, t) => {
                CFStringPart::CFStringVariable(get_braced_reference(
                    dialect,
                    &oversimplify_concat(op),
                ))
            }
            _ => get_literal_string(t)
                .map_or(CFStringPart::CFStringUnknown, CFStringPart::CFStringLiteral),
        });
    }
    out
}

/// `valueType` from buildAssignment.
fn assignment_value(
    dialect: Dialect,
    id: Id,
    mode: AssignmentMode,
    var: &str,
    indices: &[Token],
    value: &Token,
) -> CFValue {
    if !indices.is_empty() {
        return CFValue::CFValueArray;
    }
    match &*value.inner {
        InnerToken::T_NormalWord(_) | InnerToken::T_Literal(_) => {
            let mut parts = Vec::new();
            if mode == AssignmentMode::Append {
                parts.push(CFStringPart::CFStringVariable(var.to_string()));
            }
            parts.extend(token_to_parts(dialect, value));
            CFValue::CFValueComputed(id, parts)
        }
        InnerToken::T_Array(_) => CFValue::CFValueArray,
        _ => CFValue::CFValueString,
    }
}

pub(crate) fn will_become_multiple_args(t: &Token) -> bool {
    use InnerToken::T_BraceExpansion;
    use InnerToken::T_Extglob;
    use InnerToken::T_Glob;
    use InnerToken::T_NormalWord;
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        if will_concat_in_assignment(t) {
            return true;
        }
        match &*t.inner {
            T_Extglob { .. } | T_Glob(_) | T_BraceExpansion(_) => return true,
            T_NormalWord(l) => pending.extend(l),
            _ => {}
        }
    }
    false
}

pub(crate) fn will_concat_in_assignment(t: &Token) -> bool {
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            T_DollarBraced { .. } if is_array_expansion(t) => return true,
            T_DoubleQuoted(parts) | T_NormalWord(parts) => pending.extend(parts),
            _ => {}
        }
    }
    false
}

// getOpts family

fn lookup(key: &str, flags: &[(String, (Token, Token))]) -> Option<(Token, Token)> {
    flags.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

pub(crate) fn get_gnu_opts(spec: &str, args: &[Token]) -> Option<Vec<(String, (Token, Token))>> {
    get_opts(true, false, spec, &[], args)
}
pub(crate) fn get_bsd_opts(spec: &str, args: &[Token]) -> Option<Vec<(String, (Token, Token))>> {
    get_opts(false, false, spec, &[], args)
}

fn build_flag_map(spec: &str, longopts: &[(String, bool)]) -> HashMap<String, bool> {
    let mut m: HashMap<String, bool> = HashMap::new();
    m.insert(String::new(), false);
    let chars: Vec<char> = spec.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if i + 1 < chars.len() && chars[i + 1] == ':' {
            m.insert(c.to_string(), true);
            i += 2;
        } else {
            m.insert(c.to_string(), false);
            i += 1;
        }
    }
    for (name, takes) in longopts {
        m.insert(name.clone(), *takes);
    }
    m
}

pub(crate) fn get_opts(
    gnu: bool,
    arbitrary_long_opts: bool,
    spec: &str,
    longopts: &[(String, bool)],
    args: &[Token],
) -> Option<Vec<(String, (Token, Token))>> {
    fn list_to_args(list: &[Token]) -> Vec<(String, (Token, Token))> {
        list.iter()
            .map(|x| (String::new(), (x.clone(), x.clone())))
            .collect()
    }

    // `process` and `shortToOpts` call each other once per argument and per
    // clustered flag, and each call prepends what it read. This loop reads the
    // arguments in order and appends instead. It returns `Nothing` wherever
    // either function would.
    let flag_map = build_flag_map(spec, longopts);
    let mut out = Vec::new();
    let mut args = args;
    loop {
        // process
        let Some((token, rest)) = args.split_first() else {
            return Some(out);
        };
        let s = get_literal_string_def("\0", token);
        if s == "--" {
            out.extend(list_to_args(rest));
            return Some(out);
        }
        if let Some(word) = s.strip_prefix("--") {
            // span (/= '=')
            let (name, arg) = word
                .find('=')
                .map_or((word, ""), |idx| (&word[..idx], &word[idx..]));
            let needs_arg = if arbitrary_long_opts {
                *flag_map.get(name).unwrap_or(&false)
            } else {
                *flag_map.get(name)?
            };
            if needs_arg && arg.is_empty() {
                let (argtok, rest2) = rest.split_first()?;
                out.push((name.to_string(), (token.clone(), argtok.clone())));
                args = rest2;
            } else {
                out.push((name.to_string(), (token.clone(), token.clone())));
                args = rest;
            }
        } else if let Some(opts) = s.strip_prefix('-') {
            // `'-':opts -> shortToOpts opts token rest` (also covers bare "-").
            let opts: Vec<char> = opts.chars().collect();
            args = rest;
            for (k, c) in opts.iter().enumerate() {
                let needs_arg = *flag_map.get(&c.to_string())?;
                if needs_arg && k + 1 == opts.len() {
                    let (next, rest2) = args.split_first()?;
                    out.push((c.to_string(), (token.clone(), next.clone())));
                    args = rest2;
                    break;
                }
                out.push((c.to_string(), (token.clone(), token.clone())));
                if needs_arg {
                    break;
                }
            }
        } else if gnu {
            out.push((String::new(), (token.clone(), token.clone())));
            args = rest;
        } else {
            out.extend(list_to_args(args));
            return Some(out);
        }
    }
}

/// `getGenericOpts`.
///
/// Upstream recurses once per argument, prepending what each one read; this
/// loop appends the same pairs in the same order.
pub(crate) fn get_generic_opts(args: &[Token]) -> Vec<(String, (Token, Token))> {
    let flag = |c: &char, token: &Token| (c.to_string(), (token.clone(), token.clone()));
    let mut out = Vec::new();
    let mut args = args;
    while let Some((token, rest)) = args.split_first() {
        let s = get_literal_string_def("\0", token);
        if s == "--" {
            out.extend(rest.iter().map(|c| (String::new(), (c.clone(), c.clone()))));
            break;
        }
        if let Some(word) = s.strip_prefix("--") {
            let name: String = word
                .chars()
                .take_while(|c| *c != '\0' && *c != '=')
                .collect();
            out.push((name, (token.clone(), token.clone())));
            args = rest;
            continue;
        }
        let Some(optstring) = s.strip_prefix('-') else {
            out.push((String::new(), (token.clone(), token.clone())));
            args = rest;
            continue;
        };
        // Only if not "--" (handled) — a bare "-" gives empty opts.
        let opt_chars: Vec<char> = optstring.chars().take_while(|c| *c != '\0').collect();
        match rest.first() {
            Some(next) if get_literal_string_def("\0", next).starts_with('-') => {
                out.extend(opt_chars.iter().map(|c| flag(c, token)));
                args = rest;
            }
            Some(next) => {
                if let Some((last, initial)) = opt_chars.split_last() {
                    out.extend(initial.iter().map(|c| flag(c, token)));
                    out.push((last.to_string(), (token.clone(), next.clone())));
                }
                args = &rest[1..];
            }
            None => {
                out.extend(opt_chars.iter().map(|c| flag(c, token)));
                break;
            }
        }
    }
    out
}

// Tests (ported from CFG.hs prop_*)

pub(crate) fn may_become_multiple_args(t: &Token) -> bool {
    will_become_multiple_args(t) || mbma_f(false, t)
}

pub(crate) fn mbma_f(quoted: bool, t: &Token) -> bool {
    use InnerToken::T_DollarBraced;
    use InnerToken::T_DoubleQuoted;
    use InnerToken::T_NormalWord;
    let mut pending = vec![(quoted, t)];
    while let Some((quoted, t)) = pending.pop() {
        match &*t.inner {
            T_DollarBraced { op, .. } if !quoted || oversimplify_concat(op).starts_with('!') => {
                return true;
            }
            T_DoubleQuoted(parts) => pending.extend(parts.iter().map(|x| (true, x))),
            T_NormalWord(parts) => pending.extend(parts.iter().map(|x| (quoted, x))),
            _ => {}
        }
    }
    false
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    fn s() -> CFNode {
        CFNode::CFStructuralNode
    }

    /// `PostDominators` answers what indexing upstream's `Array Node [Node]`
    /// and running `elem` over the chain answered: membership anywhere on
    /// `[n, idom n, .., root]`, and `False` for a node past the end of the
    /// array or whose entry was the empty list.
    #[test]
    fn post_dominator_chain_membership() {
        // 3 -> 2 -> 1 -> 0(root); node 4 is unreachable, node 5 out of range.
        let pd = PostDominators {
            idom: vec![Some(0), Some(0), Some(1), Some(2), None],
            has_chain: vec![true, true, true, true, false],
        };
        // Every node post-dominates itself.
        for n in 0..4 {
            assert!(pd.contains(n, n), "{n} should be on its own chain");
        }
        // The whole chain upward, and nothing downward.
        assert!(pd.contains(3, 2));
        assert!(pd.contains(3, 1));
        assert!(pd.contains(3, 0));
        assert!(!pd.contains(0, 3));
        assert!(!pd.contains(1, 2));
        // Empty entry and out-of-range base are both "no".
        assert!(!pd.contains(4, 4));
        assert!(!pd.contains(5, 0));
        assert_eq!(pd.len(), 5);
        assert!(!pd.is_empty());
    }

    /// A long straight-line script is one long post-dominator chain: the exit
    /// post-dominates the first command, and the first command does not
    /// post-dominate the exit.
    #[test]
    fn post_dominators_span_a_long_command_sequence() {
        let src = "echo a\n".repeat(200);
        let root = crate::script::parser::parse_script("test.sh", &src)
            .root
            .expect("parses");
        let result = build_graph(CFGParameters::default(), &root).expect("the graph builds");
        let (main_start, main_exit) = result.cf_id_to_range[&root.id];
        assert!(result.cf_post_dominators.contains(main_start, main_exit));
        assert!(!result.cf_post_dominators.contains(main_exit, main_start));
    }

    #[test]
    fn associations_are_lazy_and_union_remapped_overlapping_ranges() {
        let associations = NodeAssociations::new(
            vec![(Id(1), 1..4), (Id(1), 0..2), (Id(2), 4..6), (Id(3), 2..2)],
            vec![0, 1, 1, 3, 3, 5],
        );
        assert_eq!(associations.len(), 2);
        assert!(!associations.is_empty());
        assert!(!associations.contains_key(&Id(3)));
        assert!(
            associations
                .entries
                .values()
                .all(|e| e.nodes.get().is_none())
        );
        let first = associations.get(&Id(1)).unwrap();
        assert_eq!(first, &BTreeSet::from([0, 1, 3]));
        assert!(std::ptr::eq(first, associations.get(&Id(1)).unwrap()));
        assert!(associations.entries[&Id(2)].nodes.get().is_none());
        assert_eq!(associations.get(&Id(2)), Some(&BTreeSet::from([3, 5])));
        assert_eq!(associations.get(&Id(99)), None);
    }

    #[test]
    fn nested_graph_association_storage_grows_with_tokens_and_nodes() {
        for depth in [20, 40] {
            let script = format!(
                "{}:\n{}",
                "if true; then\n".repeat(depth),
                "fi\n".repeat(depth)
            );
            let root = crate::script::parser::parse_script("nested.sh", &script)
                .root
                .unwrap();
            // build_graph's test-only reference compares every lazy set with
            // the original eager algorithm, including collapsed nodes.
            let graph = build_graph(CFGParameters::default(), &root).unwrap();
            let ranges: usize = graph
                .cf_id_to_nodes
                .entries
                .values()
                .map(|e| e.ranges.len())
                .sum();
            assert!(ranges < 10 * depth + 20);
            assert!(graph.cf_id_to_nodes.remapped_nodes.len() < 25 * depth + 30);
        }
    }

    #[test]
    fn prop_testRenumbering() {
        let before: CFW = (
            vec![(1, s()), (3, s()), (4, s()), (8, s())],
            vec![
                (1, 3, CFEdge::CFEFlow),
                (3, 4, CFEdge::CFEFlow),
                (4, 8, CFEdge::CFEFlow),
            ],
            vec![(Id(0), (3, 4))],
            vec![(Id(1), 3), (Id(2), 4)],
        );
        let after: CFW = (
            vec![(0, s()), (1, s()), (2, s()), (3, s())],
            vec![
                (0, 1, CFEdge::CFEFlow),
                (1, 2, CFEdge::CFEFlow),
                (2, 3, CFEdge::CFEFlow),
            ],
            vec![(Id(0), (1, 2))],
            vec![(Id(1), 1), (Id(2), 2)],
        );
        assert_eq!(after, renumber_graph(before));
    }

    #[test]
    fn prop_testRenumberTopologically() {
        let before: CFW = (
            vec![(4, s()), (2, s()), (3, s())],
            vec![(4, 2, CFEdge::CFEFlow), (2, 3, CFEdge::CFEFlow)],
            vec![(Id(0), (4, 2))],
            vec![],
        );
        let after: CFW = (
            vec![(0, s()), (1, s()), (2, s())],
            vec![(0, 1, CFEdge::CFEFlow), (1, 2, CFEdge::CFEFlow)],
            vec![(Id(0), (0, 1))],
            vec![],
        );
        assert_eq!(after, renumber_topologically(before));
    }

    #[test]
    fn prop_testRemoveStructural() {
        let before: CFW = (
            vec![(1, s()), (2, s()), (3, s()), (4, s())],
            vec![
                (1, 2, CFEdge::CFEFlow),
                (2, 3, CFEdge::CFEFlow),
                (3, 4, CFEdge::CFEFlow),
            ],
            vec![(Id(0), (2, 3))],
            vec![(Id(0), 3)],
        );
        let after: CFW = (
            vec![(1, s()), (3, s()), (4, s())],
            vec![(1, 3, CFEdge::CFEFlow), (3, 4, CFEdge::CFEFlow)],
            vec![(Id(0), (3, 3))],
            vec![(Id(0), 3)],
        );
        assert_eq!(after, remove_unnecessary_structural_nodes(before));
    }

    #[test]
    fn a_return_with_no_target_is_an_internal_error() {
        let mut builder = Builder::new(CFGParameters::default(), Dialect::Bash);
        builder.handle_return(Id(0));
        assert_eq!(
            builder.internal_error,
            Some(InternalError("missing return target"))
        );
    }

    #[test]
    fn cfg_smoke_build_graph() {
        // A small end-to-end build to ensure construction + post-dominators run.
        let out = crate::script::parser::parse_script("test.sh", "x=1\necho \"$x\"\n");
        let root = out.root.expect("parse produced a root");
        let params = CFGParameters::default();
        let result = build_graph(params, &root).expect("the graph builds");
        // The root's range must exist and its exit must be post-dominated by itself.
        let (_, main_exit) = result.cf_id_to_range[&root.id];
        assert!(main_exit < result.cf_post_dominators.len());
        assert!(result.cf_post_dominators.contains(main_exit, main_exit));
        assert_ne!(result.cf_graph.nodes, Vec::new());
    }

    #[test]
    fn cfg_smoke_complex_constructs() {
        // Exercise the full range of builders end-to-end without panicking.
        let scripts = [
            "f() { local x=1; echo \"$x\"; return 0; }\nf\n",
            "for i in a b c; do echo \"$i\"; done\n",
            "while read -r line; do echo \"$line\"; done\n",
            "case $x in foo) echo a;; *) exit 1;; esac\n",
            "( echo sub ) | grep x || true\n",
            "declare -i -x y=5; declare -A m; unset -v y\n",
            concat!("x=$(echo hi) && echo \"${", "x:-default}\" &\n"),
            "if [ -z \"$x\" ]; then echo empty; elif true; then echo mid; else echo full; fi\n",
            "mapfile -t arr < file; printf -v out '%s' done\n",
        ];
        let params = CFGParameters {
            cf_last_commands: LastCommands::all(),
            ..CFGParameters::default()
        };
        for src in scripts {
            let out = crate::script::parser::parse_script("test.sh", src);
            if let Some(root) = out.root {
                let result = build_graph(params.clone(), &root).expect("the graph builds");
                // Post-dominator array is well-formed and covers the exit node.
                let (_, main_exit) = result.cf_id_to_range[&root.id];
                assert!(main_exit < result.cf_post_dominators.len());
                assert!(result.cf_post_dominators.contains(main_exit, main_exit));
            }
        }
    }
}
