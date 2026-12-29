//! Port of `ShellCheck.CFGAnalysis` — Data Flow Analysis on a Control Flow Graph.
//!
//! This is a faithful, dependency-light port of `src/ShellCheck/CFGAnalysis.hs`.
//! The Haskell original runs the whole thing in `ST` with manually-passed
//! `STRef`s inside a `Ctx`. Here the `Ctx` is a plain mutable struct whose
//! methods take `&mut self`; the function/subshell stack lives in `Ctx::stack`,
//! and save/restore of the current input/output/node reproduces the fresh
//! `STRef`s that `withNewStackFrame` creates.
//!
//! Public entry point: [`analyze_control_flow`] (Haskell `analyzeControlFlow`).
#![allow(dead_code)]

use crate::idhash::IdMap;
use crate::shells::feature::Feature;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashSet;
use std::rc::Rc;

use im_rc::OrdMap;
use im_rc::OrdSet;
use im_rc::ordmap::DiffItem;
use reblessive::Stk;

use crate::facts::control_flow::CFEdge;
use crate::facts::control_flow::CFEffect;
use crate::facts::control_flow::CFGParameters;
use crate::facts::control_flow::CFGraph;
use crate::facts::control_flow::CFNode;
use crate::facts::control_flow::CFStringPart;
use crate::facts::control_flow::CFValue;
use crate::facts::control_flow::CFVariableProp;
use crate::facts::control_flow::IdTagged;
use crate::facts::control_flow::Inherits;
use crate::facts::control_flow::InternalError;
use crate::facts::control_flow::Node;
use crate::facts::control_flow::Scope;
use crate::facts::control_flow::build_graph_as;
use crate::facts::variables::ALL_HIDDEN;
use crate::script::tree::Id;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;
use crate::shells::known_variables::SPECIAL_INTEGER_VARIABLES;
use crate::shells::known_variables::variables_without_spaces;

// The number of iterations for DFA to stabilize
const ITERATION_COUNT: i64 = 1_000_000;
// Disable caching if there's this many iterations left (guards oscillation).
const FALLBACK_THRESHOLD: i64 = 10_000;
// The number of cache entries to keep per node
const CACHE_ENTRIES: usize = 10;

// Externally-exposed lattice values

/// Whether or not the value needs quoting (has spaces/globs), or we don't know.
///
/// Declaration order is the Haskell `Ord` order and must not change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpaceStatus {
    /// The value is empty.
    SpaceStatusEmpty,
    /// The value has no spaces or globs.
    SpaceStatusClean,
    /// The value may have spaces or globs.
    SpaceStatusDirty,
}

/// Whether or not the value is an integer, or we don't know.
///
/// Declaration order is the Haskell `Ord` order and must not change
/// (`variableMayBeAssignedInteger` relies on `>= NumericalStatusMaybe`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NumericalStatus {
    /// Nothing is known about the value.
    NumericalStatusUnknown,
    /// The value is empty.
    NumericalStatusEmpty,
    /// The value may be an integer.
    NumericalStatusMaybe,
    /// The value is an integer.
    NumericalStatusDefinitely,
}

/// The text of a value, as far as the analysis needs it: whether two texts are
/// the same. It holds the length and a polynomial hash instead of the text.
///
/// So two different texts can compare as equal, though hardly by accident: see
/// `BASES`.
///
/// `x="$x$x"` doubles the text each time. Upstream has a lazy list there and
/// builds it only when it compares two texts. Here the text of forty such lines
/// would fill the memory, while appending two of these takes the same time for
/// any length.
///
/// The empty text is the smallest one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LiteralText {
    /// The length in bytes, or `u64::MAX` for anything longer.
    len: u64,
    /// The hash for each of the bases.
    hash: [u64; 2],
    /// Each base to the power of the length: what an append multiplies the
    /// hash of the text before it with.
    power: [u64; 2],
}

impl LiteralText {
    /// The hashes are numbers modulo this prime.
    const PRIME: u64 = (1 << 61) - 1;
    /// Two arbitrary numbers below the prime. For bases drawn at random, two
    /// texts of the same length have the same hash for both with a chance of
    /// about `(length / PRIME)^2`. These are fixed, so that is an estimate for
    /// texts that nobody chose to collide, and no guarantee.
    const BASES: [u64; 2] = [0x0d1b_54a3_2d19_2ed0, 0x135_7aea_2e62_a9c5];

    const EMPTY: Self = Self {
        len: 0,
        hash: [0; 2],
        power: [1; 2],
    };

    fn new(text: &str) -> Self {
        let mut out = Self::EMPTY;
        for byte in text.bytes() {
            out = out.append(Self {
                len: 1,
                hash: [u64::from(byte); 2],
                power: Self::BASES,
            });
        }
        out
    }

    fn append(self, next: Self) -> Self {
        let mut out = Self {
            len: self.len.saturating_add(next.len),
            ..Self::EMPTY
        };
        for i in 0..Self::BASES.len() {
            out.hash[i] =
                (Self::multiply(self.hash[i], next.power[i]) + next.hash[i]) % Self::PRIME;
            out.power[i] = Self::multiply(self.power[i], next.power[i]);
        }
        out
    }

    /// `a * b` modulo the prime.
    fn multiply(a: u64, b: u64) -> u64 {
        // 2^61 is 1 modulo the prime, so the bits from 61 on count as ones.
        let product = u128::from(a) * u128::from(b);
        let folded = (product & u128::from(Self::PRIME)) + (product >> 61);
        u64::try_from(folded).unwrap_or(0) % Self::PRIME
    }
}

/// The set of possible sets of properties for this variable.
pub type VariableProperties = BTreeSet<BTreeSet<CFVariableProp>>;

/// The information about the value of a single variable.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VariableValue {
    /// For debugging only; censored to `None` in externally exposed states.
    pub literal_value: Option<LiteralText>,
    /// Whether the value needs quoting.
    pub space_status: SpaceStatus,
    /// Whether the value is an integer.
    pub numerical_status: NumericalStatus,
}

/// The tokens that can have given a variable its value, as `n=x` or `for n in x`.
///
/// `None` stands for anything that the script doesn't show. Without any, the variable is unset, or
/// declared without a value.
///
/// A variable that stands for another one (`declare -n n=x`) has the tokens that gave it the name of
/// that one. What sets the other one through it isn't among them.
pub type Sources = BTreeSet<Option<Id>>;

/// Where the value of a variable can come from, for the function or the subshell that has it. That
/// doesn't say what the callers gave the variable, so that they can all use one analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    /// One of the [`Sources`].
    Source(Option<Id>),
    /// Those that the variable had in this scope where the function or the subshell started.
    AtEntry(Scope),
}

type Origins = Rc<BTreeSet<Origin>>;

thread_local! {
    static NO_ORIGINS: Origins = Origins::default();
    static UNKNOWN_ORIGINS: Origins = Rc::new(BTreeSet::from([Origin::Source(None)]));
    static AT_ENTRY: [Origins; 3] = [Scope::GlobalScope, Scope::LocalScope, Scope::PrefixScope]
        .map(|scope| Rc::new(BTreeSet::from([Origin::AtEntry(scope)])));
}

fn no_origins() -> Origins {
    NO_ORIGINS.with(Rc::clone)
}
fn unknown_origins() -> Origins {
    UNKNOWN_ORIGINS.with(Rc::clone)
}
fn at_entry(scope: Scope) -> Origins {
    let [global, local, prefix] = AT_ENTRY.with(Clone::clone);
    match scope {
        Scope::GlobalScope => global,
        Scope::LocalScope => local,
        Scope::PrefixScope => prefix,
    }
}
/// The scopes whose variable at the start they are about.
fn scopes_at_entry(origins: &Origins) -> impl Iterator<Item = Scope> {
    origins.iter().filter_map(|origin| match origin {
        Origin::AtEntry(scope) => Some(*scope),
        Origin::Source(_) => None,
    })
}
fn merge_origins(a: &Origins, b: &Origins) -> Origins {
    if Rc::ptr_eq(a, b) || b.is_subset(a) {
        Rc::clone(a)
    } else if a.is_subset(b) {
        Rc::clone(b)
    } else {
        Rc::new(&**a | &**b)
    }
}

/// A variable's value and properties (`data VariableState`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct VariableState {
    /// The variable's value.
    pub variable_value: VariableValue,
    /// The variable's possible property sets.
    pub variable_properties: VariableProperties,
    /// Where the value comes from.
    pub(crate) origins: Origins,
}

/// One analysis of a function or a subshell.
type Frame = usize;

/// The states in which the frames start: for each one, the frame that calls it and the node that does.
/// Without a frame, that is the shell that runs the script.
type Callers = BTreeMap<(Frame, Option<Frame>, Node), InternalState>;

/// The frames that a state is from.
#[derive(Debug, Default)]
struct Frames {
    frames: Vec<Frame>,
    callers: Rc<Callers>,
}

impl Frames {
    /// The sources of a variable with these origins in these frames.
    fn sources(&self, name: &str, origins: &Origins) -> Sources {
        let mut sources = Sources::new();
        let mut done = BTreeSet::new();
        let mut pending = Vec::new();
        let mut add = |origins: &Origins, frames: &[Frame], pending: &mut Vec<_>| {
            for origin in origins.iter() {
                match origin {
                    Origin::Source(source) => {
                        sources.insert(*source);
                    }
                    Origin::AtEntry(_) if frames.is_empty() => {
                        sources.insert(None);
                    }
                    Origin::AtEntry(scope) => {
                        let starts = frames.iter().map(|frame| (*frame, *scope));
                        pending.extend(starts.filter(|start| done.insert(*start)));
                    }
                }
            }
        };
        add(origins, &self.frames, &mut pending);
        while let Some((frame, scope)) = pending.pop() {
            let calls = self
                .callers
                .range((frame, None, 0)..=(frame, Some(Frame::MAX), Node::MAX));
            for ((_, caller, _), state) in calls {
                let origins = variable_in(state, scope, name)
                    .map_or_else(|| at_entry(scope), |state| Rc::clone(&state.origins));
                add(&origins, caller.as_slice(), &mut pending);
            }
        }
        sources
    }
}

impl VariableState {
    /// The state for a frame that finds it where another one has it.
    fn at_entry(mut self, scope: Scope) -> Self {
        self.origins = at_entry(scope);
        self
    }
}

/// The program state we expose externally.
///
/// Haskell builds a flat `variablesInScope` map per node (`internalToExternal`);
/// here the three scope maps are shared with the analysis states (cloning them
/// is O(1)) and a lookup resolves them by scope precedence, prefix over local
/// over global, which is what `M.unions [prefix, local, global]` does. The
/// literal value is censored when it is read out, as `internalToExternal` does.
///
/// Each scope map may carry a second layer: the dependency base of the
/// invocation the node was analysed in (`addDeps`). A node reached by one
/// invocation only does not materialise `patchState base s`; its scope maps
/// are `s`'s over the base's, resolved at lookup, so a lookup answers what the
/// patched state would.
#[derive(Debug, Clone)]
pub struct ProgramState {
    global_values: ScopeValues,
    local_values: ScopeValues,
    /// `None` where there are none, as at most nodes.
    caller_values: Option<Rc<ScopeValues>>,
    prefix_values: Option<Rc<ScopeValues>>,
    /// The variables that the calls of a function see in different scopes, as one that is local in
    /// one caller and global for another. Each has the merge of what the calls see.
    seen_in_different_scopes: OrdMap<Rc<str>, Rc<VariableState>>,
    frames: Rc<Frames>,
    /// The tokens whose exit code `$?` may hold. The set is persistent.
    /// Snapshots share structure, and a change to one snapshot leaves the
    /// others unchanged.
    pub exit_codes: OrdSet<Id>,
    /// Whether any execution path reaches this state.
    pub state_is_reachable: bool,
}

/// One scope's variables: a map, optionally over a base map it was patched
/// onto (`vmPatch base top`, i.e. `M.union top base`, resolved at lookup).
#[derive(Debug, Clone)]
struct ScopeValues {
    top: VMap<VariableState>,
    base: Option<VMap<VariableState>>,
}

impl ScopeValues {
    fn flat(map: &VMap<VariableState>) -> Self {
        Self {
            top: map.clone(),
            base: None,
        }
    }

    /// `vmPatch base diff` without building the union: the same cases as
    /// [`vm_patch`], with its last one (the left-biased union) left as two
    /// layers.
    fn patched(base: &VMap<VariableState>, diff: &VMap<VariableState>) -> Self {
        if base.version == 0 {
            return Self::flat(diff);
        }
        if diff.version == 0 {
            return Self::flat(base);
        }
        if vm_is_quick_equal(base, diff) {
            return Self::flat(diff);
        }
        Self {
            top: diff.clone(),
            base: Some(base.clone()),
        }
    }

    /// `None` without variables.
    fn shared(self) -> Option<Rc<Self>> {
        let is_empty = |map: &VMap<VariableState>| map.storage.is_empty();
        let has_none = is_empty(&self.top) && self.base.as_ref().is_none_or(is_empty);
        (!has_none).then(|| Rc::new(self))
    }

    fn lookup(&self, name: &str) -> Option<&VariableState> {
        self.top
            .lookup(name)
            .or_else(|| self.base.as_ref().and_then(|b| b.lookup(name)))
    }

    /// The entries, base layer first, so that inserting them in order into a
    /// map leaves the top layer's value for a key in both.
    fn entries(&self) -> impl Iterator<Item = (&Rc<str>, &Rc<VariableState>)> {
        self.base.iter().flat_map(VMap::iter).chain(self.top.iter())
    }
}

impl ProgramState {
    /// The state of a variable (prefix, then local, then global scope), with
    /// the literal value left in; use [`variable_value`](Self::variable_value)
    /// to read the censored value.
    fn variable_state(&self, name: &str) -> Option<&VariableState> {
        self.seen_in_different_scopes
            .get(name)
            .map(Rc::as_ref)
            .or_else(|| self.prefix_values.as_ref()?.lookup(name))
            .or_else(|| self.local_values.lookup(name))
            .or_else(|| self.caller_values.as_ref()?.lookup(name))
            .or_else(|| self.global_values.lookup(name))
    }

    /// All variables in scope, flattened. O(variables): for tests and
    /// debugging, the checks look variables up by name.
    #[must_use]
    pub fn variables_in_scope(&self) -> BTreeMap<String, VariableState> {
        let mut flat: BTreeMap<String, VariableState> = BTreeMap::new();
        let scopes = [Some(&self.global_values), self.caller_values.as_deref()]
            .into_iter()
            .chain([Some(&self.local_values), self.prefix_values.as_deref()]);
        for scope in scopes.flatten() {
            for (k, v) in scope.entries() {
                flat.insert(k.to_string(), (**v).clone());
            }
        }
        for (k, v) in &self.seen_in_different_scopes {
            flat.insert(k.to_string(), (**v).clone());
        }
        for v in flat.values_mut() {
            v.variable_value.literal_value = None;
        }
        flat
    }
    /// The value of a variable in scope, with its literal value censored.
    #[must_use]
    pub fn variable_value(&self, name: &str) -> Option<VariableValue> {
        self.variable_state(name).map(|s| {
            // Censor the literal value to avoid introducing dependencies on it.
            let mut v = s.variable_value.clone();
            v.literal_value = None;
            v
        })
    }
    /// The space status of a variable in scope.
    #[must_use]
    pub fn space_status(&self, name: &str) -> Option<SpaceStatus> {
        self.variable_state(name)
            .map(|s| s.variable_value.space_status)
    }
    /// The numerical status of a variable in scope.
    #[must_use]
    pub fn numerical_status(&self, name: &str) -> Option<NumericalStatus> {
        self.variable_state(name)
            .map(|s| s.variable_value.numerical_status)
    }
    /// The possible property sets of a variable in scope.
    #[must_use]
    pub fn variable_properties(&self, name: &str) -> Option<&VariableProperties> {
        self.variable_state(name).map(|s| &s.variable_properties)
    }
    /// Whether the state has the variable. That of a function lacks those that the function doesn't use.
    pub(crate) fn knows(&self, name: &str) -> bool {
        self.variable_state(name).is_some()
    }
    /// Where the value of a variable comes from.
    pub(crate) fn sources(&self, name: &str) -> Sources {
        self.variable_state(name).map_or_else(
            || Sources::from([None]),
            |state| self.frames.sources(name, &state.origins),
        )
    }
    /// Whether any execution path gives the variable this property.
    fn may_have(&self, name: &str, property: CFVariableProp) -> bool {
        self.variable_state(name).is_some_and(|state| {
            let mut sets = state.variable_properties.iter();
            sets.any(|properties| properties.contains(&property))
        })
    }
    /// See if any execution path makes the variable another name of one, as `declare -n` does.
    pub(crate) fn may_be_a_reference(&self, name: &str) -> bool {
        self.may_have(name, CFVariableProp::CFVPReference)
    }
    /// Whether every execution path makes the variable another name of one.
    pub(crate) fn is_a_reference(&self, name: &str) -> bool {
        let reference = CFVariableProp::CFVPReference;
        self.variable_state(name).is_some_and(|state| {
            let mut sets = state.variable_properties.iter();
            sets.all(|properties| properties.contains(&reference))
        })
    }
    /// See if any execution path makes the variable an array with keys, as `declare -A` does.
    pub(crate) fn may_be_associative(&self, name: &str) -> bool {
        self.may_have(name, CFVariableProp::CFVPAssociative)
    }
    /// See if any execution path makes the variable an array.
    pub(crate) fn may_be_an_array(&self, name: &str) -> bool {
        self.may_have(name, CFVariableProp::CFVPArray)
    }
    /// `stateIsReachable`.
    #[must_use]
    pub const fn state_is_reachable(&self) -> bool {
        self.state_is_reachable
    }
    /// `exitCodes`.
    #[must_use]
    pub const fn exit_codes(&self) -> &OrdSet<Id> {
        &self.exit_codes
    }

    /// Whether `$var` may leave out elements of an array that the script did not mean to.
    #[must_use]
    pub fn variable_may_need_an_index(&self, var: &str) -> bool {
        self.variable_state(var).is_some_and(|state| {
            state.variable_properties.iter().any(|props| {
                props.contains(&CFVariableProp::CFVPArray)
                    && !props.contains(&CFVariableProp::CFVPFirstElement)
            })
        })
    }

    /// See if any execution path declares the variable an integer (`declare -i`).
    #[must_use]
    pub fn variable_may_be_declared_integer(&self, var: &str) -> Option<bool> {
        let value = self.variable_state(var)?;
        Some(
            value
                .variable_properties
                .iter()
                .any(|s| s.contains(&CFVariableProp::CFVPInteger)),
        )
    }

    /// See if every execution path declares the variable readonly (readonly,
    /// declare -r).
    #[must_use]
    pub fn variable_must_be_declared_readonly(&self, var: &str) -> Option<bool> {
        let value = self.variable_state(var)?;
        Some(
            value
                .variable_properties
                .iter()
                .all(|s| s.contains(&CFVariableProp::CFVPReadonly)),
        )
    }

    /// See if any execution path suggests the variable may contain an integer.
    #[must_use]
    pub fn variable_may_be_assigned_integer(&self, var: &str) -> Option<bool> {
        let value = self.variable_state(var)?;
        Some(value.variable_value.numerical_status >= NumericalStatus::NumericalStatusMaybe)
    }
}

/// The result of the data flow analysis.
#[derive(Debug, Clone)]
pub struct CFGAnalysis {
    /// The control flow graph.
    pub graph: CFGraph,
    /// Each token's nominal start and end node.
    pub token_to_range: IdMap<Id, (Node, Node)>,
    /// All nodes belonging to each token, recursively.
    pub token_to_nodes: crate::facts::control_flow::NodeAssociations,
    /// The post-dominator relation.
    pub post_dominators: crate::facts::control_flow::PostDominators,
    /// The incoming and outgoing state of each node.
    pub node_to_data: IdMap<Node, (ProgramState, ProgramState)>,
    /// The arrays that an assignment at a node writes text to.
    text_in_arrays: IdMap<Node, BTreeSet<String>>,
}

/// The names of the variables that the shell reads while it runs `tokens`.
pub(crate) fn variables_read_by<'a>(
    params: &'a crate::facts::context::Parameters,
    tokens: &[&Token],
) -> std::collections::HashSet<&'a str> {
    let analysis = params.cfg_analysis.as_ref();
    analysis.map_or_default(|analysis| analysis.variables_read_by(tokens))
}

impl CFGAnalysis {
    /// The names of the variables that the shell reads while it runs `tokens`.
    fn variables_read_by(&self, tokens: &[&Token]) -> std::collections::HashSet<&str> {
        let nodes = tokens
            .iter()
            .filter_map(|t| self.token_to_nodes.get(&t.id()))
            .flatten();
        let effects = nodes.filter_map(|&node| match self.graph.lab(node) {
            Some(CFNode::CFApplyEffects(effects)) => Some(effects),
            _ => None,
        });
        effects
            .flatten()
            .filter_map(|effect| match &effect.value {
                CFEffect::CFReadVariable(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Conveniently get the state before a token id.
    #[must_use]
    pub fn get_incoming_state(&self, id: Id) -> Option<ProgramState> {
        let (start, _end) = self.token_to_range.get(&id)?;
        self.node_to_data.get(start).map(|x| x.0.clone())
    }

    /// Conveniently get the state after a token id.
    #[must_use]
    pub fn get_outgoing_state(&self, id: Id) -> Option<ProgramState> {
        let (_start, end) = self.token_to_range.get(&id)?;
        self.node_to_data.get(end).map(|x| x.1.clone())
    }

    /// Whether the assignment of text at `node` writes to an array.
    #[must_use]
    pub fn writes_text_to_an_array(&self, node: Node, name: &str) -> bool {
        self.text_in_arrays
            .get(&node)
            .is_some_and(|names| names.contains(name))
    }

    /// Whether `$name` at `node` may need an index. See
    /// [`ProgramState::variable_may_need_an_index`].
    #[must_use]
    pub fn may_need_an_index(&self, node: Node, name: &str) -> bool {
        self.node_to_data
            .get(&node)
            .is_some_and(|(before, _)| before.variable_may_need_an_index(name))
    }

    /// Whether `target` always unconditionally runs after `base`.
    #[must_use]
    pub fn does_post_dominate(&self, target: Id, base: Id) -> bool {
        (|| {
            let (_, base_end) = self.token_to_range.get(&base)?;
            let (target_start, _) = self.token_to_range.get(&target)?;
            Some(self.post_dominators.contains(*base_end, *target_start))
        })()
        .unwrap_or(false)
    }
}

// Internal lattice/state types

/// A function definition, or lack thereof.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum FunctionDefinition {
    FunctionUnknown,
    /// name, entry, exit
    FunctionDefinition(String, Node, Node),
}

/// The set of places a command name can point.
type FunctionValue = BTreeSet<FunctionDefinition>;

fn unknown_function_value() -> FunctionValue {
    let mut s = BTreeSet::new();
    s.insert(FunctionDefinition::FunctionUnknown);
    s
}

/// Dependencies on values, used to key the DFA cache.
// Variant names mirror the Haskell constructors DepState / DepProperties / ...
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum StateDependency {
    DepState(Scope, String, VariableState),
    DepProperties(Scope, String, VariableProperties),
    DepFunction(String, FunctionValue),
    DepIsRecursive(Node, bool),
    DepExitCodes(OrdSet<Id>),
}

/// The dependencies of a frame. A lookup makes each frame that it passes depend
/// on the same result, and those frames share it.
type Dependencies = BTreeSet<Rc<StateDependency>>;

/// A `Map` that keeps an integer version to quickly determine if it changed.
/// * Version -1 means unknown (presumably changed)
/// * Version 0 means empty
/// * Version N means equal to any other map with version N.
///
/// The storage is a persistent ordered map (`Data.Map` in the original) with
/// reference-counted values: copying a state shares its maps, an insert copies
/// one path of the tree, and the values (with their nested property sets) are
/// shared between every state that holds them.
struct VMap<V> {
    version: i64,
    storage: OrdMap<Rc<str>, Rc<V>>,
}

impl<V> Clone for VMap<V> {
    fn clone(&self) -> Self {
        Self {
            version: self.version,
            storage: self.storage.clone(),
        }
    }
}

impl<V> std::fmt::Debug for VMap<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VMap(v{}, {} entries)", self.version, self.storage.len())
    }
}

/// Value types whose empty maps share one allocation: `OrdMap::new` allocates
/// a node of its own, and there are an empty map or two in every state.
trait EmptyStorage: Sized {
    fn empty_storage() -> OrdMap<Rc<str>, Rc<Self>>;
}

macro_rules! shared_empty_storage {
    ($v:ty) => {
        impl EmptyStorage for $v {
            fn empty_storage() -> OrdMap<Rc<str>, Rc<Self>> {
                thread_local! {
                    static EMPTY: OrdMap<Rc<str>, Rc<$v>> = OrdMap::new();
                }
                EMPTY.with(|e| e.clone())
            }
        }
    };
}
shared_empty_storage!(VariableState);
shared_empty_storage!(FunctionValue);

impl<V: EmptyStorage> VMap<V> {
    fn empty() -> Self {
        Self {
            version: 0,
            storage: V::empty_storage(),
        }
    }
}

impl<V> VMap<V> {
    fn lookup(&self, k: &str) -> Option<&V> {
        self.storage.get(k).map(|v| &**v)
    }
    fn iter(&self) -> impl Iterator<Item = (&Rc<str>, &Rc<V>)> {
        self.storage.iter()
    }
    fn insert(&self, k: &str, v: V) -> Self {
        Self {
            version: -1,
            storage: self.storage.update(Rc::from(k), Rc::new(v)),
        }
    }
    /// A map built in one pass (`M.fromList`).
    fn from_entries(entries: impl IntoIterator<Item = (Rc<str>, Rc<V>)>) -> Self {
        Self {
            version: -1,
            storage: entries.into_iter().collect(),
        }
    }
}

const fn vm_is_quick_equal<V>(a: &VMap<V>, b: &VMap<V>) -> bool {
    a.version >= 0 && b.version >= 0 && a.version == b.version
}
fn vm_eq<V: Eq>(a: &VMap<V>, b: &VMap<V>) -> bool {
    // The slow path compares the trees, skipping every subtree they share.
    vm_is_quick_equal(a, b) || a.storage.ptr_eq(&b.storage) || a.storage == b.storage
}

/// `M.union pref other`: the union of two maps, preferring `pref`'s value for
/// keys in both. Costs O(m log n) for the smaller map's m entries.
/// (`OrdMap::union` is not usable: it keeps the other map's value when the
/// other map is the larger.)
///
/// Of two maps of about the same size one often comes from the other, such as
/// the functions before and after a call. Their diff skips what they share.
fn union_left<K: Ord + Clone, V: Clone + PartialEq>(
    pref: &OrdMap<K, V>,
    other: &OrdMap<K, V>,
) -> OrdMap<K, V> {
    if pref.len() / 2 <= other.len() && other.len() / 2 <= pref.len() {
        let mut out = pref.clone();
        for item in pref.diff(other) {
            if let DiffItem::Add(k, v) = item {
                out.insert(k.clone(), v.clone());
            }
        }
        out
    } else if pref.len() <= other.len() {
        let mut out = other.clone();
        for (k, v) in pref {
            out.insert(k.clone(), v.clone());
        }
        out
    } else {
        let mut out = pref.clone();
        for (k, v) in other {
            if !pref.contains_key(k) {
                out.insert(k.clone(), v.clone());
            }
        }
        out
    }
}

/// The current state of data flow at a point in the program, possibly a diff.
#[derive(Debug, Clone)]
struct InternalState {
    version: i64,
    s_global_values: VMap<VariableState>,
    /// The variables that this function made local itself.
    s_local_values: VMap<VariableState>,
    /// The local variables of the functions that called this one, where it wrote to them.
    s_caller_values: VMap<VariableState>,
    s_prefix_values: VMap<VariableState>,
    s_function_targets: VMap<FunctionValue>,
    s_exit_codes: Option<OrdSet<Id>>,
    s_is_reachable: Option<bool>,
}

fn new_internal_state() -> InternalState {
    InternalState {
        version: 0,
        s_global_values: VMap::empty(),
        s_local_values: VMap::empty(),
        s_caller_values: VMap::empty(),
        s_prefix_values: VMap::empty(),
        s_function_targets: VMap::empty(),
        s_exit_codes: None,
        s_is_reachable: None,
    }
}

const fn modified(mut s: InternalState) -> InternalState {
    s.version = -1;
    s
}

fn unreachable_state() -> InternalState {
    let mut s = new_internal_state();
    s.s_is_reachable = Some(false);
    modified(s)
}

const fn state_is_quick_equal(a: &InternalState, b: &InternalState) -> bool {
    a.version >= 0 && b.version >= 0 && a.version == b.version
}

fn state_is_slow_equal(a: &InternalState, b: &InternalState) -> bool {
    vm_eq(&a.s_global_values, &b.s_global_values)
        && vm_eq(&a.s_local_values, &b.s_local_values)
        && vm_eq(&a.s_caller_values, &b.s_caller_values)
        && vm_eq(&a.s_prefix_values, &b.s_prefix_values)
        && vm_eq(&a.s_function_targets, &b.s_function_targets)
        && a.s_is_reachable == b.s_is_reachable
}

/// What is in one of the maps only, or has another value in the other one.
fn differences<'a, V: Eq>(
    a: &'a VMap<V>,
    b: &'a VMap<V>,
) -> impl Iterator<Item = DiffItem<'a, Rc<str>, Rc<V>>> {
    let is_one_map = a.storage.ptr_eq(&b.storage);
    let differences = (!is_one_map).then(|| a.storage.diff(&b.storage));
    differences.into_iter().flatten()
}

/// Whether the states are copies of one state.
fn state_is_shared(a: &InternalState, b: &InternalState) -> bool {
    fn shared<V>(a: &VMap<V>, b: &VMap<V>) -> bool {
        a.version == b.version && a.storage.ptr_eq(&b.storage)
    }
    let exit_codes = match (&a.s_exit_codes, &b.s_exit_codes) {
        (Some(x), Some(y)) => x.ptr_eq(y),
        (x, y) => x.is_none() && y.is_none(),
    };
    exit_codes
        && a.version == b.version
        && a.s_is_reachable == b.s_is_reachable
        && shared(&a.s_global_values, &b.s_global_values)
        && shared(&a.s_local_values, &b.s_local_values)
        && shared(&a.s_caller_values, &b.s_caller_values)
        && shared(&a.s_prefix_values, &b.s_prefix_values)
        && shared(&a.s_function_targets, &b.s_function_targets)
}

fn state_eq(a: &InternalState, b: &InternalState) -> bool {
    state_is_quick_equal(a, b) || state_is_slow_equal(a, b)
}

// Value abstractions

const fn unknown_variable_value() -> VariableValue {
    VariableValue {
        literal_value: None,
        space_status: SpaceStatus::SpaceStatusDirty,
        numerical_status: NumericalStatus::NumericalStatusUnknown,
    }
}
const fn empty_variable_value() -> VariableValue {
    VariableValue {
        literal_value: Some(LiteralText::EMPTY),
        space_status: SpaceStatus::SpaceStatusEmpty,
        numerical_status: NumericalStatus::NumericalStatusEmpty,
    }
}
const fn unknown_integer_value() -> VariableValue {
    VariableValue {
        literal_value: None,
        space_status: SpaceStatus::SpaceStatusClean,
        numerical_status: NumericalStatus::NumericalStatusDefinitely,
    }
}
fn default_properties() -> VariableProperties {
    let mut s = BTreeSet::new();
    s.insert(BTreeSet::new());
    s
}
fn unknown_variable_state() -> VariableState {
    VariableState {
        variable_value: unknown_variable_value(),
        variable_properties: default_properties(),
        origins: unknown_origins(),
    }
}
fn unset_variable_state() -> VariableState {
    VariableState {
        variable_value: empty_variable_value(),
        variable_properties: default_properties(),
        origins: no_origins(),
    }
}

/// The name under which the global state holds the shell option `localvar_inherit`, so that a
/// subshell, a call and a branch treat it as a variable. No variable can have this name.
const LOCALVAR_INHERIT: &str = "shopt localvar_inherit";

/// The state of a shell option, which `None` leaves open.
fn option_state(value: Option<bool>) -> VariableState {
    let literal = |on: bool| LiteralText::new(if on { "on" } else { "off" });
    VariableState {
        variable_value: VariableValue {
            literal_value: value.map(literal),
            ..unknown_variable_value()
        },
        variable_properties: default_properties(),
        origins: no_origins(),
    }
}

fn add_properties(props: &BTreeSet<CFVariableProp>, state: &VariableState) -> VariableState {
    // After `declare -n r`, `r` stands for no variable, unless it had a name in it.
    let becomes_a_reference =
        props.contains(&CFVariableProp::CFVPReference) && state.origins == unknown_origins();
    let origins = if becomes_a_reference {
        no_origins()
    } else {
        Rc::clone(&state.origins)
    };
    let new_props = state
        .variable_properties
        .iter()
        .map(|s| s.union(props).copied().collect())
        .collect();
    VariableState {
        variable_value: state.variable_value.clone(),
        variable_properties: new_props,
        origins,
    }
}
fn remove_properties(props: &BTreeSet<CFVariableProp>, state: &VariableState) -> VariableState {
    let new_props = state
        .variable_properties
        .iter()
        .map(|s| s.difference(props).copied().collect())
        .collect();
    VariableState {
        variable_value: state.variable_value.clone(),
        variable_properties: new_props,
        origins: Rc::clone(&state.origins),
    }
}

/// What a local variable gets from the one with this state that it hides. Of a variable that stands for
/// another one, that is the name of the other one, as a text.
fn inherited(hidden: &VariableState) -> VariableState {
    let reference = BTreeSet::from([CFVariableProp::CFVPReference]);
    let is_reference = |props: &BTreeSet<_>| props.is_superset(&reference);
    let mut state = remove_properties(&reference, hidden);
    let props = &hidden.variable_properties;
    if props.iter().any(is_reference) {
        let name = VariableValue {
            literal_value: None,
            space_status: SpaceStatus::SpaceStatusClean,
            numerical_status: NumericalStatus::NumericalStatusUnknown,
        };
        state.variable_value = if props.iter().all(is_reference) {
            name
        } else {
            merge_variable_value(&state.variable_value, &name)
        };
    }
    state
}

const fn merge_space_status(a: SpaceStatus, b: SpaceStatus) -> SpaceStatus {
    use SpaceStatus::SpaceStatusClean;
    use SpaceStatus::SpaceStatusDirty;
    use SpaceStatus::SpaceStatusEmpty;
    match (a, b) {
        (SpaceStatusEmpty, y) => y,
        (x, SpaceStatusEmpty) => x,
        (SpaceStatusClean, SpaceStatusClean) => SpaceStatusClean,
        _ => SpaceStatusDirty,
    }
}
const fn merge_numerical_status(a: NumericalStatus, b: NumericalStatus) -> NumericalStatus {
    use NumericalStatus::NumericalStatusDefinitely;
    use NumericalStatus::NumericalStatusEmpty;
    use NumericalStatus::NumericalStatusMaybe;
    use NumericalStatus::NumericalStatusUnknown;
    match (a, b) {
        (NumericalStatusDefinitely, NumericalStatusDefinitely) => NumericalStatusDefinitely,
        (NumericalStatusDefinitely | NumericalStatusMaybe, _)
        | (_, NumericalStatusDefinitely | NumericalStatusMaybe) => NumericalStatusMaybe,
        (NumericalStatusEmpty, NumericalStatusEmpty) => NumericalStatusEmpty,
        _ => NumericalStatusUnknown,
    }
}
fn merge_variable_value(a: &VariableValue, b: &VariableValue) -> VariableValue {
    VariableValue {
        literal_value: if a.literal_value == b.literal_value {
            a.literal_value
        } else {
            None
        },
        space_status: merge_space_status(a.space_status, b.space_status),
        numerical_status: merge_numerical_status(a.numerical_status, b.numerical_status),
    }
}
fn merge_variable_state(a: &VariableState, b: &VariableState) -> VariableState {
    VariableState {
        variable_value: merge_variable_value(&a.variable_value, &b.variable_value),
        variable_properties: a
            .variable_properties
            .union(&b.variable_properties)
            .cloned()
            .collect(),
        origins: merge_origins(&a.origins, &b.origins),
    }
}

/// [`merge_variable_state`], which shares a side that already is the result.
fn merge_shared_variable_state(a: &Rc<VariableState>, b: &Rc<VariableState>) -> Rc<VariableState> {
    if Rc::ptr_eq(a, b) {
        return Rc::clone(a);
    }
    let value = merge_variable_value(&a.variable_value, &b.variable_value);
    let holds = |x: &VariableState, y: &VariableState| {
        x.variable_value == value
            && y.variable_properties.is_subset(&x.variable_properties)
            && y.origins.is_subset(&x.origins)
    };
    if holds(a, b) {
        Rc::clone(a)
    } else if holds(b, a) {
        Rc::clone(b)
    } else {
        Rc::new(merge_variable_state(a, b))
    }
}

const fn append_numerical_status(a: NumericalStatus, b: NumericalStatus) -> NumericalStatus {
    use NumericalStatus::NumericalStatusDefinitely;
    use NumericalStatus::NumericalStatusEmpty;
    use NumericalStatus::NumericalStatusMaybe;
    use NumericalStatus::NumericalStatusUnknown;
    match (a, b) {
        (NumericalStatusEmpty, x) | (x, NumericalStatusEmpty) => x,
        (NumericalStatusDefinitely, NumericalStatusDefinitely) => NumericalStatusDefinitely,
        (NumericalStatusUnknown, _) | (_, NumericalStatusUnknown) => NumericalStatusUnknown,
        _ => NumericalStatusMaybe,
    }
}
fn append_variable_value(a: &VariableValue, b: &VariableValue) -> VariableValue {
    VariableValue {
        literal_value: a
            .literal_value
            .zip(b.literal_value)
            .map(|(x, y)| x.append(y)),
        space_status: merge_space_status(a.space_status, b.space_status),
        numerical_status: append_numerical_status(a.numerical_status, b.numerical_status),
    }
}

fn literal_to_space_status(s: &str) -> SpaceStatus {
    if s.is_empty() {
        SpaceStatus::SpaceStatusEmpty
    } else if s.chars().all(|c| !" \t\n*?[".contains(c)) {
        SpaceStatus::SpaceStatusClean
    } else {
        SpaceStatus::SpaceStatusDirty
    }
}
fn literal_to_numerical_status(s: &str) -> NumericalStatus {
    if s.is_empty() {
        return NumericalStatus::NumericalStatusEmpty;
    }
    let rest = s.strip_prefix('-').unwrap_or(s);
    if rest.chars().all(|c| c.is_ascii_digit()) {
        NumericalStatus::NumericalStatusDefinitely
    } else {
        NumericalStatus::NumericalStatusUnknown
    }
}
fn literal_to_variable_value(s: &str) -> VariableValue {
    VariableValue {
        literal_value: Some(LiteralText::new(s)),
        space_status: literal_to_space_status(s),
        numerical_status: literal_to_numerical_status(s),
    }
}

// state field mutators (all set version = -1 via `modified`)

fn insert_global(name: &str, val: VariableState, state: &InternalState) -> InternalState {
    let mut s = state.clone();
    s.s_global_values = s.s_global_values.insert(name, val);
    modified(s)
}
fn insert_local(name: &str, val: VariableState, state: &InternalState) -> InternalState {
    let mut s = state.clone();
    s.s_local_values = s.s_local_values.insert(name, val);
    modified(s)
}
fn insert_caller(name: &str, val: VariableState, state: &InternalState) -> InternalState {
    let mut s = state.clone();
    s.s_caller_values = s.s_caller_values.insert(name, val);
    modified(s)
}
fn insert_prefix(name: &str, val: VariableState, state: &InternalState) -> InternalState {
    let mut s = state.clone();
    s.s_prefix_values = s.s_prefix_values.insert(name, val);
    modified(s)
}
fn insert_function(name: &str, val: FunctionValue, state: &InternalState) -> InternalState {
    let mut s = state.clone();
    s.s_function_targets = s.s_function_targets.insert(name, val);
    modified(s)
}
/// Exit-code sets are persistent. A union inserts the smaller set into the
/// larger one and shares the rest. A chain of merges that each add one exit
/// code therefore costs logarithmic time per merge. When a merge adds no
/// exit code, the function returns an operand unchanged.
fn union_exit_codes(a: &OrdSet<Id>, b: &OrdSet<Id>) -> OrdSet<Id> {
    if a.ptr_eq(b) || b.is_subset(a) {
        a.clone()
    } else if a.is_subset(b) {
        b.clone()
    } else {
        a.clone().union(b.clone())
    }
}

fn set_exit_codes(set: OrdSet<Id>, state: &InternalState) -> InternalState {
    let mut s = state.clone();
    s.s_exit_codes = Some(set);
    modified(s)
}
fn set_exit_code(id: Id, state: &InternalState) -> InternalState {
    set_exit_codes(OrdSet::unit(id), state)
}

/// The variable with this name in this scope. What a function finds in the scope of a caller is a
/// local variable too.
fn variable_in<'s>(
    state: &'s InternalState,
    scope: Scope,
    name: &str,
) -> Option<&'s VariableState> {
    match scope {
        Scope::GlobalScope => state.s_global_values.lookup(name),
        Scope::LocalScope => {
            let own = state.s_local_values.lookup(name);
            own.or_else(|| state.s_caller_values.lookup(name))
        }
        Scope::PrefixScope => state.s_prefix_values.lookup(name),
    }
}

fn get_variable_with_scope<'s>(
    s: &'s InternalState,
    name: &str,
) -> Option<(&'s VariableState, Scope)> {
    if let Some(v) = s.s_prefix_values.lookup(name) {
        return Some((v, Scope::PrefixScope));
    }
    let local = s.s_local_values.lookup(name);
    if let Some(v) = local.or_else(|| s.s_caller_values.lookup(name)) {
        return Some((v, Scope::LocalScope));
    }
    let v = s.s_global_values.lookup(name)?;
    Some((v, Scope::GlobalScope))
}

// patch / vmPatch

fn vm_patch<V: Eq>(base: &VMap<V>, diff: &VMap<V>) -> VMap<V> {
    if base.version == 0 {
        return diff.clone();
    }
    if diff.version == 0 {
        return base.clone();
    }
    if vm_is_quick_equal(base, diff) {
        return diff.clone();
    }
    // `M.union diff base`, as the diff's values win.
    VMap {
        version: -1,
        storage: union_left(&diff.storage, &base.storage),
    }
}

fn patch_state(base: &InternalState, diff: &InternalState) -> InternalState {
    if diff.version == 0 {
        return base.clone();
    }
    if base.version == 0 {
        return diff.clone();
    }
    if state_is_quick_equal(base, diff) {
        return diff.clone();
    }
    InternalState {
        version: -1,
        s_global_values: vm_patch(&base.s_global_values, &diff.s_global_values),
        s_local_values: vm_patch(&base.s_local_values, &diff.s_local_values),
        s_caller_values: vm_patch(&base.s_caller_values, &diff.s_caller_values),
        s_prefix_values: vm_patch(&base.s_prefix_values, &diff.s_prefix_values),
        s_function_targets: vm_patch(&base.s_function_targets, &diff.s_function_targets),
        s_exit_codes: diff
            .s_exit_codes
            .clone()
            .or_else(|| base.s_exit_codes.clone()),
        s_is_reachable: diff.s_is_reachable.or(base.s_is_reachable),
    }
}

// Environment state (createEnvironmentState) + variable data

fn create_environment_state(dialect: Dialect) -> InternalState {
    let mut state = new_internal_state();

    let spaceless = VariableState {
        variable_value: VariableValue {
            literal_value: None,
            space_status: SpaceStatus::SpaceStatusClean,
            numerical_status: NumericalStatus::NumericalStatusUnknown,
        },
        variable_properties: default_properties(),
        origins: unknown_origins(),
    };
    let integer = VariableState {
        variable_value: unknown_integer_value(),
        variable_properties: default_properties(),
        origins: unknown_origins(),
    };

    // One pass instead of an insert (and a copy of the map) per variable.
    // Later lists win, as the successive inserts did.
    let unknown = Rc::new(unknown_variable_state());
    let spaceless = Rc::new(spaceless);
    let integer = Rc::new(integer);
    let mut entries: BTreeMap<&str, &Rc<VariableState>> = BTreeMap::new();
    for name in ALL_HIDDEN.variables_of(dialect) {
        entries.insert(name, &unknown);
    }
    for name in variables_without_spaces() {
        entries.insert(name, &spaceless);
    }
    for name in SPECIAL_INTEGER_VARIABLES {
        entries.insert(name, &integer);
    }
    let array = BTreeSet::from([CFVariableProp::CFVPArray]);
    let arrays: Vec<(&str, Rc<VariableState>)> = dialect
        .arrays_that_need_an_index()
        .map(|name| {
            let state = entries.get(name).copied().unwrap_or(&unknown);
            (name, Rc::new(add_properties(&array, state)))
        })
        .collect();
    entries.extend(arrays.iter().map(|(name, state)| (*name, state)));
    state.s_global_values = VMap::from_entries(
        entries
            .into_iter()
            .chain([(LOCALVAR_INHERIT, &Rc::new(option_state(Some(false))))])
            .map(|(k, v)| (Rc::from(k), Rc::clone(v))),
    );
    state = modified(state);
    state
}

// The DFA context

/// Whenever a function (or subshell) is invoked, an entry is pushed.
#[derive(Debug, Clone)]
struct StackEntry {
    frame: Frame,
    entry_point: Node,
    is_function_call: bool,
    /// `callSite` of this frame, then those of every frame below it.
    calls: CallSites,
    dependencies: Dependencies,
    stack_state: InternalState,
}

/// One call site in a [`CallSites`] list.
#[derive(Debug)]
struct CallSite {
    node: Node,
    outer: CallSites,
}

/// The call sites of the open frames, innermost first. This is the tail of
/// the upstream invocation path `entry : current : map callSite stack`.
/// Frames share their tails, and recording an invocation costs one handle.
/// The ordering equals that of the plain list.
#[derive(Debug, Clone, Default)]
struct CallSites(Option<Rc<CallSite>>);

impl CallSites {
    fn push(&self, node: Node) -> Self {
        Self(Some(Rc::new(CallSite {
            node,
            outer: self.clone(),
        })))
    }
}

impl Ord for CallSites {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::Equal;
        use std::cmp::Ordering::Greater;
        use std::cmp::Ordering::Less;
        let (mut a, mut b) = (self.0.as_deref(), other.0.as_deref());
        loop {
            match (a, b) {
                (None, None) => return Equal,
                (None, Some(_)) => return Less,
                (Some(_), None) => return Greater,
                (Some(x), Some(y)) => {
                    if std::ptr::eq(x, y) {
                        return Equal;
                    }
                    match x.node.cmp(&y.node) {
                        Equal => (a, b) = (x.outer.0.as_deref(), y.outer.0.as_deref()),
                        unequal => return unequal,
                    }
                }
            }
        }
    }
}

impl PartialOrd for CallSites {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for CallSites {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for CallSites {}

/// Drops the list one call site at a time. The list is as long as the
/// deepest nesting.
impl Drop for CallSite {
    fn drop(&mut self) {
        let mut next = self.outer.0.take();
        while let Some(site) = next {
            next = Rc::try_unwrap(site)
                .ok()
                .and_then(|mut site| site.outer.0.take());
        }
    }
}

/// A call of a function, or the start of a subshell, with what the analysis found.
struct Invocation {
    frame: Frame,
    dependencies: Rc<Dependencies>,
    states: StateMap,
}

/// The nodes in the order in which the analysis visits them: each one after those that lead to it, apart
/// from the way back in a loop, and what comes after a loop after the loop. In another order, what is
/// behind a branch or a loop is visited again and again.
#[derive(Default)]
struct VisitOrder {
    nodes: Vec<Node>,
    places: IdMap<Node, usize>,
}

impl VisitOrder {
    fn of(
        graph: &CFGraph,
        incoming: &IdMap<Node, Vec<Node>>,
        outgoing: &IdMap<Node, Vec<Node>>,
    ) -> Self {
        let is_a_start = |node: &Node| !incoming.contains_key(node);
        let all = || graph.nodes.iter().map(|(node, _)| *node);
        let starts = all().filter(is_a_start).chain(all());
        let mut order = Self::default();
        let mut seen = HashSet::new();
        for start in starts {
            if !seen.insert(start) {
                continue;
            }
            // Each node with those behind it that are still to come. A node gets its place, from the
            // end, once all of those have one. The way out of a loop has a higher number than the way in.
            let behind = |node: Node| {
                let mut behind = outgoing.get(&node).cloned().unwrap_or_default();
                behind.sort_unstable();
                behind
            };
            let mut open = vec![(start, behind(start))];
            while let Some((node, to_come)) = open.last_mut() {
                match to_come.pop() {
                    Some(next) if seen.insert(next) => open.push((next, behind(next))),
                    Some(_) => {}
                    None => {
                        order.nodes.push(*node);
                        open.pop();
                    }
                }
            }
        }
        order.nodes.reverse();
        let places = order.nodes.iter().enumerate();
        order.places = places.map(|(place, node)| (*node, place)).collect();
        order
    }
}

/// The state before a node and the state after it.
type NodeStates = (InternalState, InternalState);
type StateMap = BTreeMap<Node, NodeStates>;

/// What a function or a subshell does to the state of the one that calls it.
struct FrameResult {
    frame: Frame,
    /// What it depends on. Any caller with the same can use the result.
    dependencies: Rc<Dependencies>,
    state: InternalState,
    /// The variables in the state, each with the scope that it is written to, that can still have what
    /// they had at the start.
    at_entry: Vec<(Scope, Rc<str>)>,
}

impl FrameResult {
    fn of_a_function(frame: Frame, dependencies: Rc<Dependencies>, state: InternalState) -> Self {
        let written = [
            (Scope::GlobalScope, &state.s_global_values),
            (Scope::LocalScope, &state.s_caller_values),
        ];
        let at_entry = written.iter().flat_map(|(scope, variables)| {
            let variables = variables.iter();
            let unchanged =
                variables.filter(|(_, state)| scopes_at_entry(&state.origins).next().is_some());
            unchanged.map(|(name, _)| (*scope, Rc::clone(name)))
        });
        Self {
            at_entry: at_entry.collect(),
            frame,
            dependencies,
            state,
        }
    }

    /// Nothing that a subshell does to a variable is there after it.
    const fn of_a_subshell(
        frame: Frame,
        dependencies: Rc<Dependencies>,
        state: InternalState,
    ) -> Self {
        Self {
            frame,
            dependencies,
            state,
            at_entry: Vec::new(),
        }
    }

    /// The state for a caller with the state `before`.
    fn for_caller(&self, before: &InternalState) -> InternalState {
        let mut after = self.state.clone();
        for (scope, name) in &self.at_entry {
            let Some(written) = variable_in(&self.state, *scope, name) else {
                continue;
            };
            let mut origins = BTreeSet::new();
            for origin in written.origins.iter() {
                let of_the_caller = match origin {
                    Origin::AtEntry(scope) => variable_in(before, *scope, name),
                    Origin::Source(_) => None,
                };
                match of_the_caller {
                    Some(state) => origins.extend(state.origins.iter()),
                    None => {
                        origins.insert(*origin);
                    }
                }
            }
            if origins == *written.origins {
                continue;
            }
            let state = VariableState {
                origins: Rc::new(origins),
                ..written.clone()
            };
            after = match scope {
                Scope::GlobalScope => insert_global(name, state, &after),
                Scope::LocalScope | Scope::PrefixScope => insert_caller(name, state, &after),
            };
        }
        after
    }
}

/// The last merge of the states that flow into a node, for the nodes where many
/// meet.
///
/// The end of a `case` comes before the branches in the order of the nodes. It
/// is processed after each branch, with the states of the branches before it
/// and a new one. Only the new one is merged into the last result. The merge is
/// the least upper bound, so it may come in any order, with one exception: see
/// [`InputMerges::any_order`].
#[derive(Default)]
struct InputMerges(IdMap<Node, (Vec<InternalState>, InternalState)>);

impl InputMerges {
    /// With fewer states than this a merge from the start costs less than the
    /// comparison and the copies.
    const MANY: usize = 8;

    /// Whether the merge of `inputs` in this order takes in all of each state.
    /// `merge_state` returns the first of two states with the same version, and
    /// after a subshell those can have other exit codes. The merge of two states
    /// with different versions has none, so only the first two inputs decide.
    ///
    /// Two orders of the same states give the same result where this holds for
    /// both of them. It says nothing about an order that it was not asked about.
    const fn any_order(inputs: &[&InternalState]) -> bool {
        !matches!(inputs, [a, b, ..] if state_is_quick_equal(a, b))
    }

    const fn can_go_on(inputs: &[&InternalState]) -> bool {
        inputs.len() >= Self::MANY && Self::any_order(inputs)
    }

    /// The last merge for the node and the `inputs` that are not in it, if all
    /// the states in it are among them.
    fn last<'a>(
        &self,
        node: Node,
        inputs: &[&'a InternalState],
    ) -> Option<(InternalState, Vec<&'a InternalState>)> {
        let (merged, result) = self.0.get(&node).filter(|_| Self::can_go_on(inputs))?;
        let mut merged = merged.iter().peekable();
        let mut new = Vec::new();
        for input in inputs {
            if merged.next_if(|m| state_is_shared(m, input)).is_none() {
                new.push(*input);
            }
        }
        merged.next().is_none().then(|| (result.clone(), new))
    }

    fn record(&mut self, node: Node, inputs: &[&InternalState], result: &InternalState) {
        if Self::can_go_on(inputs) {
            let inputs = inputs.iter().copied().cloned().collect();
            self.0.insert(node, (inputs, result.clone()));
        } else {
            self.0.remove(&node);
        }
    }
}

/// Which environment fallback reader to use for a single-map merge.
#[derive(Clone, Copy)]
enum VReader {
    Global,
    Variable,
}

struct Ctx<'g> {
    node: Node,
    input: InternalState,
    output: InternalState,
    stack: Vec<StackEntry>,
    counter: i64,
    cache: IdMap<Node, Vec<Rc<FrameResult>>>,
    enable_cache: bool,
    // Invocation paths determine the order of state merges, as in Haskell's
    // Data.Map. Randomized iteration must not decide state/version ordering.
    invocations: BTreeMap<(Node, Node, CallSites), Invocation>,
    callers: Callers,
    /// The number of frames so far.
    frames: Frame,
    // Graph adjacency, derived from CFGraph.
    labels: IdMap<Node, &'g CFNode>,
    pred_flow: IdMap<Node, Vec<Node>>,
    succ_all: IdMap<Node, Vec<Node>>,
    order: VisitOrder,
    /// Whether `a=5` leaves no array of `a`.
    replaces_arrays: bool,
    /// The arrays that an assignment at a node writes text to.
    text_in_arrays: IdMap<Node, BTreeSet<String>>,
    /// The first internal error, after which the analysis is discarded.
    internal_error: Option<InternalError>,
}

impl<'g> Ctx<'g> {
    fn new(graph: &'g CFGraph, dialect: Dialect) -> Self {
        let mut labels = IdMap::default();
        for (n, l) in &graph.nodes {
            labels.insert(*n, l);
        }
        let mut pred_flow: IdMap<Node, Vec<Node>> = IdMap::default();
        let mut succ_all: IdMap<Node, Vec<Node>> = IdMap::default();
        for (from, to, e) in &graph.edges {
            succ_all.entry(*from).or_default().push(*to);
            if *e == CFEdge::CFEFlow {
                pred_flow.entry(*to).or_default().push(*from);
            }
        }
        Self {
            order: VisitOrder::of(graph, &pred_flow, &succ_all),
            node: 0,
            input: new_internal_state(),
            output: new_internal_state(),
            stack: Vec::new(),
            counter: 1,
            cache: IdMap::default(),
            enable_cache: true,
            invocations: BTreeMap::new(),
            callers: Callers::new(),
            frames: 0,
            labels,
            pred_flow,
            succ_all,
            replaces_arrays: dialect.has(Feature::StringReplacesAnArray),
            text_in_arrays: IdMap::default(),
            internal_error: None,
        }
    }

    fn fail(&mut self, what: &'static str) {
        self.internal_error.get_or_insert(InternalError(what));
    }

    const fn next_version(&mut self) -> i64 {
        let n = self.counter;
        self.counter += 1;
        n
    }

    const fn version_map<V: Clone>(&mut self, mut m: VMap<V>) -> VMap<V> {
        if m.version < 0 {
            m.version = self.next_version();
        }
        m
    }

    fn version_state(&mut self, mut state: InternalState) -> InternalState {
        if state.version >= 0 {
            return state;
        }
        let self_v = self.next_version();
        state.version = self_v;
        state.s_global_values = self.version_map(state.s_global_values);
        state.s_local_values = self.version_map(state.s_local_values);
        state.s_caller_values = self.version_map(state.s_caller_values);
        state.s_function_targets = self.version_map(state.s_function_targets);
        state
    }

    // stack lookups (lookupStack' / peekStack)

    fn lookup_stack<V, G, D>(&mut self, function_only: bool, get: G, make_dep: D, def: V) -> V
    where
        V: Clone,
        G: Fn(&InternalState) -> Option<V>,
        D: Fn(&V) -> StateDependency,
    {
        self.lookup_variable(function_only, get, std::convert::identity, make_dep, def)
    }

    /// [`Self::lookup_stack`], where `at_entry` makes what a frame sees of what another one has.
    fn lookup_variable<V, G, D>(
        &mut self,
        function_only: bool,
        get: G,
        at_entry: impl Fn(V) -> V,
        make_dep: D,
        def: V,
    ) -> V
    where
        V: Clone,
        G: Fn(&InternalState) -> Option<V>,
        D: Fn(&V) -> StateDependency,
    {
        if let Some(v) = get(&self.input) {
            return v;
        }
        let mut idxs: Vec<usize> = Vec::new();
        let mut result = def;
        // The Haskell stack has the newest frame at the head; our Vec pushes the
        // newest frame at the end, so walk it in reverse (newest first).
        for i in (0..self.stack.len()).rev() {
            if function_only && self.stack[i].is_function_call {
                break;
            }
            idxs.push(i);
            if let Some(v) = get(&self.stack[i].stack_state) {
                result = at_entry(v);
                break;
            }
        }
        if !idxs.is_empty() {
            let dependency = Rc::new(make_dep(&result));
            for i in idxs {
                self.stack[i].dependencies.insert(Rc::clone(&dependency));
            }
        }
        result
    }

    fn read_variable_with_scope(&mut self, name: &str) -> (VariableState, Scope) {
        let key = name.to_string();
        let global = Scope::GlobalScope;
        self.lookup_variable(
            false,
            |s| get_variable_with_scope(s, &key).map(|(val, sc)| (val.clone(), sc)),
            |(state, scope)| (state.at_entry(scope), scope),
            |v: &(VariableState, Scope)| StateDependency::DepState(v.1, key.clone(), v.0.clone()),
            (unknown_variable_state().at_entry(global), global),
        )
    }
    fn read_variable_properties_with_scope(&mut self, name: &str) -> (VariableProperties, Scope) {
        let key = name.to_string();
        self.lookup_stack(
            false,
            |s| {
                get_variable_with_scope(s, &key)
                    .map(|(val, sc)| (val.variable_properties.clone(), sc))
            },
            |v: &(VariableProperties, Scope)| {
                StateDependency::DepProperties(v.1, key.clone(), v.0.clone())
            },
            (default_properties(), Scope::GlobalScope),
        )
    }
    fn read_variable(&mut self, name: &str) -> VariableState {
        self.read_variable_with_scope(name).0
    }
    fn read_variable_scope(&mut self, name: &str) -> Scope {
        self.read_variable_properties_with_scope(name).1
    }
    fn read_global(&mut self, name: &str) -> VariableState {
        let key = name.to_string();
        self.lookup_variable(
            false,
            |s| s.s_global_values.lookup(&key).cloned(),
            |state| state.at_entry(Scope::GlobalScope),
            |v: &VariableState| {
                StateDependency::DepState(Scope::GlobalScope, key.clone(), v.clone())
            },
            unknown_variable_state().at_entry(Scope::GlobalScope),
        )
    }
    fn read_global_properties(&mut self, name: &str) -> VariableProperties {
        let key = name.to_string();
        self.lookup_stack(
            false,
            |s| {
                s.s_global_values
                    .lookup(&key)
                    .map(|vs| vs.variable_properties.clone())
            },
            |v: &VariableProperties| {
                StateDependency::DepProperties(Scope::GlobalScope, key.clone(), v.clone())
            },
            default_properties(),
        )
    }
    fn read_local(&mut self, name: &str) -> VariableState {
        let key = name.to_string();
        self.lookup_variable(
            true,
            |s| s.s_local_values.lookup(&key).cloned(),
            |state| state.at_entry(Scope::LocalScope),
            |v: &VariableState| {
                StateDependency::DepState(Scope::LocalScope, key.clone(), v.clone())
            },
            unset_variable_state(),
        )
    }
    fn read_local_properties(&mut self, name: &str) -> VariableProperties {
        let key = name.to_string();
        self.lookup_stack(
            true,
            |s| {
                s.s_local_values.lookup(&key).map_or_else(
                    || {
                        s.s_prefix_values
                            .lookup(&key)
                            .map(|vs| (vs.variable_properties.clone(), Scope::PrefixScope))
                    },
                    |vs| Some((vs.variable_properties.clone(), Scope::LocalScope)),
                )
            },
            |v: &(VariableProperties, Scope)| {
                StateDependency::DepProperties(v.1, key.clone(), v.0.clone())
            },
            (default_properties(), Scope::LocalScope),
        )
        .0
    }
    fn read_function(&mut self, name: &str) -> FunctionValue {
        let key = name.to_string();
        self.lookup_stack(
            false,
            |s| s.s_function_targets.lookup(&key).cloned(),
            |v: &FunctionValue| StateDependency::DepFunction(key.clone(), v.clone()),
            unknown_function_value(),
        )
    }
    fn read_exit_codes(&mut self) -> OrdSet<Id> {
        self.lookup_stack(
            false,
            |s| s.s_exit_codes.clone(),
            |v: &OrdSet<Id>| StateDependency::DepExitCodes(v.clone()),
            OrdSet::new(),
        )
    }

    // peek (no dependency)

    fn peek_var_with_scope(&self, name: &str) -> Option<(&VariableState, Scope)> {
        let frames = self.stack.iter().rev().map(|frame| &frame.stack_state);
        let mut states = std::iter::once(&self.input).chain(frames);
        states.find_map(|state| get_variable_with_scope(state, name))
    }
    /// Whether `is_it` holds for the state of a variable in this scope.
    fn holds_for_variable(
        &self,
        name: &str,
        scope: Scope,
        is_it: impl Fn(&VariableState) -> bool,
    ) -> bool {
        match (self.peek_var_with_scope(name), scope) {
            (Some((state, found)), _) => found == scope && is_it(state),
            (None, Scope::GlobalScope) => is_it(&unknown_variable_state()),
            (None, Scope::LocalScope) => is_it(&unset_variable_state()),
            (None, Scope::PrefixScope) => false,
        }
    }
    /// The state that a frame finds with `below` frames under it, or this one with all of them. The
    /// origins are sources only.
    fn state_with_sources(&self, below: usize, scope: Scope, name: &str) -> VariableState {
        let mut found = None;
        let mut origins = BTreeSet::new();
        let mut pending = vec![(below, scope)];
        while let Some((below, scope)) = pending.pop() {
            let states = self.stack.iter().map(|frame| &frame.stack_state);
            let states = states.chain([&self.input]).enumerate().take(below + 1);
            let mut states = states.collect::<Vec<_>>().into_iter().rev();
            let at = states.find_map(|(at, state)| Some((at, variable_in(state, scope, name)?)));
            let Some((at, state)) = at else {
                let is_open = scope == Scope::GlobalScope;
                origins.extend(is_open.then_some(Origin::Source(None)));
                continue;
            };
            found.get_or_insert(state);
            origins.extend(
                state
                    .origins
                    .iter()
                    .filter(|of| matches!(of, Origin::Source(_))),
            );
            if let Some(below) = at.checked_sub(1) {
                pending.extend(scopes_at_entry(&state.origins).map(|scope| (below, scope)));
            } else if scopes_at_entry(&state.origins).next().is_some() {
                origins.insert(Origin::Source(None));
            }
        }
        let state = found.cloned().unwrap_or_else(|| match scope {
            Scope::GlobalScope => unknown_variable_state(),
            Scope::LocalScope | Scope::PrefixScope => unset_variable_state(),
        });
        VariableState {
            origins: Rc::new(origins),
            ..state
        }
    }
    /// The sources that are all of `origins` for a variable of this frame. What the frame does then
    /// depends on them.
    fn read_sources(&mut self, name: &str, origins: &Origins) -> Origins {
        let mut sources: BTreeSet<_> = origins.iter().copied().collect();
        sources.retain(|origin| matches!(origin, Origin::Source(_)));
        let mut pending: Vec<_> = scopes_at_entry(origins)
            .map(|scope| (self.stack.len(), scope))
            .collect();
        for (frames, scope) in pending.clone() {
            let below = frames.checked_sub(1);
            let state = below.map(|below| self.state_with_sources(below, scope, name));
            let of_the_state = state.map_or_else(unknown_origins, |state| state.origins);
            sources.extend(of_the_state.iter());
        }
        while let Some((frames, scope)) = pending.pop() {
            let Some(at) = frames.checked_sub(1) else {
                continue;
            };
            let state = self.state_with_sources(at, scope, name);
            let dependency = StateDependency::DepState(scope, name.to_string(), state);
            let frame = &mut self.stack[at];
            frame.dependencies.insert(Rc::new(dependency));
            let origins = variable_in(&frame.stack_state, scope, name)
                .map_or_else(|| at_entry(scope), |state| Rc::clone(&state.origins));
            pending.extend(scopes_at_entry(&origins).map(|scope| (at, scope)));
        }
        Rc::new(sources)
    }
    fn peek_func(&self, name: &str) -> FunctionValue {
        if let Some(v) = self.input.s_function_targets.lookup(name) {
            return v.clone();
        }
        for s in self.stack.iter().rev() {
            if let Some(v) = s.stack_state.s_function_targets.lookup(name) {
                return v.clone();
            }
        }
        unknown_function_value()
    }
    fn peek_exit_codes(&self) -> OrdSet<Id> {
        if let Some(v) = &self.input.s_exit_codes {
            return v.clone();
        }
        for s in self.stack.iter().rev() {
            if let Some(v) = &s.stack_state.s_exit_codes {
                return v.clone();
            }
        }
        OrdSet::new()
    }

    // writes

    fn write_global(&mut self, name: &str, val: VariableState) {
        self.output = insert_global(name, val, &self.output);
    }
    fn write_local(&mut self, name: &str, val: VariableState) {
        self.output = insert_local(name, val, &self.output);
    }
    /// Writes the local variable that a function finds: its own, or that of one that called it.
    fn write_nearest_local(&mut self, name: &str, val: VariableState) {
        if self.is_local_of_a_caller(name) {
            self.output = insert_caller(name, val, &self.output);
        } else {
            self.write_local(name, val);
        }
    }
    fn is_local_of_a_caller(&self, name: &str) -> bool {
        let is_own = |state: &InternalState| state.s_local_values.lookup(name).is_some();
        if is_own(&self.output) {
            return false;
        }
        for frame in self.stack.iter().rev() {
            if frame.is_function_call {
                return true;
            }
            if is_own(&frame.stack_state) {
                return false;
            }
        }
        false
    }
    fn write_prefix(&mut self, name: &str, val: VariableState) {
        self.output = insert_prefix(name, val, &self.output);
    }
    fn write_function(&mut self, name: &str, val: FunctionDefinition) {
        let mut set = BTreeSet::new();
        set.insert(val);
        self.output = insert_function(name, set, &self.output);
    }
    fn write_variable(&mut self, name: &str, val: VariableState) {
        match self.read_variable_scope(name) {
            Scope::GlobalScope => self.write_global(name, val),
            // Prefixed variables actually become local variables.
            Scope::LocalScope | Scope::PrefixScope => self.write_nearest_local(name, val),
        }
    }
    /// The state of a variable with these properties after `writer` wrote it.
    fn written_state(
        &mut self,
        name: &str,
        value: &CFValue,
        props: &VariableProperties,
        writer: Id,
    ) -> VariableState {
        let state = VariableState {
            variable_value: self.cf_value_to_variable_value(value),
            variable_properties: props.clone(),
            origins: self.origins_after(name, props, writer),
        };
        let array = CFVariableProp::CFVPArray;
        let first_element = CFVariableProp::CFVPFirstElement;
        let may_be_an_array = props.iter().any(|props| props.contains(&array));
        if matches!(value, CFValue::CFValueComputed(..)) && may_be_an_array {
            let names = self.text_in_arrays.entry(self.node).or_default();
            names.insert(name.to_string());
        }
        match value {
            CFValue::CFValueUninitialized => state,
            CFValue::CFValueArray => {
                let without_an_element =
                    remove_properties(&BTreeSet::from([first_element]), &state);
                add_properties(&BTreeSet::from([array]), &without_an_element)
            }
            // Only an array has the property of a first element.
            _ if !may_be_an_array => state,
            _ if self.replaces_arrays => {
                remove_properties(&BTreeSet::from([array, first_element]), &state)
            }
            CFValue::CFValueString | CFValue::CFValueInteger => {
                let with_first_element = |props: &BTreeSet<CFVariableProp>| {
                    let mut props = props.clone();
                    if props.contains(&array) {
                        props.insert(first_element);
                    }
                    props
                };
                VariableState {
                    variable_properties: props.iter().map(with_first_element).collect(),
                    ..state
                }
            }
            CFValue::CFValueComputed(..) => state,
        }
    }
    /// Where the value of a variable with these properties comes from after `writer` wrote it. For
    /// one that stands for another variable, that is the variable that gets the value.
    fn origins_after(&mut self, name: &str, props: &VariableProperties, writer: Id) -> Origins {
        let written = Rc::new(BTreeSet::from([Origin::Source(Some(writer))]));
        let is_reference = |props: &BTreeSet<_>| props.contains(&CFVariableProp::CFVPReference);
        if !props.iter().any(is_reference) {
            return written;
        }
        let origins = self.read_variable(name).origins;
        let sources = self.read_sources(name, &origins);
        if sources.is_empty() {
            written
        } else if props.iter().all(is_reference) {
            sources
        } else {
            merge_origins(&sources, &written)
        }
    }
    fn update_variable_value(&mut self, name: &str, value: &CFValue, writer: Id) {
        let (props, scope) = self.read_variable_properties_with_scope(name);
        let vs = self.written_state(name, value, &props, writer);
        match scope {
            Scope::GlobalScope => self.write_global(name, vs),
            Scope::LocalScope | Scope::PrefixScope => self.write_nearest_local(name, vs),
        }
    }
    /// Writes a variable that has no text yet. Where that isn't known, it can have either value.
    fn write_default(&mut self, name: &str, value: &CFValue, writer: Id) {
        let before = self.read_variable(name);
        let VariableValue {
            literal_value,
            numerical_status,
            ..
        } = before.variable_value;
        let has_a_text = literal_value.is_some_and(|text| text != LiteralText::EMPTY)
            || numerical_status == NumericalStatus::NumericalStatusDefinitely;
        // An array with a text in one element can have none in another.
        if !has_a_text || *value == CFValue::CFValueArray {
            let after = self.written_state(name, value, &before.variable_properties, writer);
            self.write_variable(name, merge_variable_state(&before, &after));
        }
    }
    fn update_global_value(&mut self, name: &str, value: &CFValue, writer: Id) {
        let props = self.read_global_properties(name);
        let state = self.written_state(name, value, &props, writer);
        self.write_global(name, state);
    }
    fn update_local_value(&mut self, name: &str, value: &CFValue, writer: Id) {
        let props = self.read_local_properties(name);
        let state = self.written_state(name, value, &props, writer);
        self.write_local(name, state);
    }
    fn update_prefix_value(&mut self, name: &str, value: &CFValue, writer: Id) {
        let variable_value = self.cf_value_to_variable_value(value);
        self.write_prefix(
            name,
            VariableState {
                variable_value,
                variable_properties: default_properties(),
                origins: Rc::new(BTreeSet::from([Origin::Source(Some(writer))])),
            },
        );
    }
    fn inherit_local(&mut self, name: &str, inherits: Inherits) {
        let inherits = match inherits {
            Inherits::Always => Some(true),
            Inherits::ByOption => {
                let option = self.read_global(LOCALVAR_INHERIT).variable_value;
                option
                    .literal_value
                    .map(|value| value == LiteralText::new("on"))
            }
        };
        if inherits == Some(false) {
            return;
        }
        let own = self.lookup_variable(
            true,
            |s| s.s_local_values.lookup(name).cloned().map(Some),
            |state| state.map(|state| state.at_entry(Scope::LocalScope)),
            |v| {
                let state = v.clone().unwrap_or_else(unset_variable_state);
                StateDependency::DepState(Scope::LocalScope, name.to_string(), state)
            },
            None,
        );
        if own.is_none() {
            let hidden = inherited(&self.read_variable(name));
            let start = if inherits.is_some() {
                hidden
            } else {
                merge_variable_state(&hidden, &unset_variable_state())
            };
            self.write_local(name, start);
        }
    }
    /// `unset` of a variable that stands for another one is about that other one.
    fn undefine_variable(&mut self, name: &str) {
        let reference = BTreeSet::from([CFVariableProp::CFVPReference]);
        let props = self.read_variable_properties_with_scope(name).0;
        let unset = if props.iter().any(|props| props.is_superset(&reference)) {
            VariableState {
                variable_properties: BTreeSet::from([reference]),
                origins: self.read_variable(name).origins,
                ..unset_variable_state()
            }
        } else {
            unset_variable_state()
        };
        self.write_variable(name, unset);
    }
    /// Lets a variable that stands for another one stand for none until it gets a name.
    fn forget_target(&mut self, scope: Option<Scope>, name: &str) {
        let props = match scope {
            None => self.read_variable_properties_with_scope(name).0,
            Some(Scope::GlobalScope) => self.read_global_properties(name),
            Some(Scope::LocalScope | Scope::PrefixScope) => self.read_local_properties(name),
        };
        let reference = CFVariableProp::CFVPReference;
        if !props.iter().any(|props| props.contains(&reference)) {
            return;
        }
        let state = VariableState {
            variable_properties: props,
            ..unset_variable_state()
        };
        match scope {
            None => self.write_variable(name, state),
            Some(Scope::GlobalScope) => self.write_global(name, state),
            Some(Scope::LocalScope | Scope::PrefixScope) => self.write_local(name, state),
        }
    }
    fn with_properties(
        &mut self,
        name: &str,
        mut state: VariableState,
        props: &BTreeSet<CFVariableProp>,
    ) -> VariableState {
        if props.contains(&CFVariableProp::CFVPReference) {
            state.origins = self.read_sources(name, &state.origins);
        }
        add_properties(props, &state)
    }
    fn undefine_function(&mut self, name: &str) {
        self.write_function(name, FunctionDefinition::FunctionUnknown);
    }
}

impl<'g> Ctx<'g> {
    // value abstraction

    fn cf_value_to_variable_value(&mut self, val: &CFValue) -> VariableValue {
        match val {
            CFValue::CFValueArray | CFValue::CFValueString => unknown_variable_value(),
            CFValue::CFValueComputed(_, parts) => {
                let mut acc = empty_variable_value();
                for part in parts {
                    let next = self.compute_value(part);
                    acc = append_variable_value(&acc, &next);
                }
                acc
            }
            CFValue::CFValueInteger => unknown_integer_value(),
            CFValue::CFValueUninitialized => empty_variable_value(),
        }
    }

    fn compute_value(&mut self, part: &CFStringPart) -> VariableValue {
        match part {
            CFStringPart::CFStringLiteral(str) => literal_to_variable_value(str),
            CFStringPart::CFStringInteger => unknown_integer_value(),
            CFStringPart::CFStringUnknown => unknown_variable_value(),
            CFStringPart::CFStringVariable(name) => {
                let state = self.read_variable(name);
                let all_int = state
                    .variable_properties
                    .iter()
                    .all(|s| s.contains(&CFVariableProp::CFVPInteger));
                if all_int {
                    unknown_integer_value()
                } else {
                    state.variable_value
                }
            }
        }
    }

    // effect transfer

    fn transfer_effect(&mut self, IdTagged { id, value: effect }: &IdTagged<CFEffect>) {
        match effect {
            CFEffect::CFReadVariable(name) => {
                if name == "?" {
                    let _ = self.read_exit_codes();
                } else {
                    let _ = self.read_variable(name);
                }
            }
            CFEffect::CFWriteVariable(name, value) => self.update_variable_value(name, value, *id),
            CFEffect::CFWriteDefault(name, value) => self.write_default(name, value, *id),
            CFEffect::CFWriteGlobal(name, value) => self.update_global_value(name, value, *id),
            CFEffect::CFWriteLocal(name, value) => self.update_local_value(name, value, *id),
            CFEffect::CFInheritLocal(name, inherits) => self.inherit_local(name, *inherits),
            CFEffect::CFInheritLocals(value) => {
                self.write_global(LOCALVAR_INHERIT, option_state(*value));
            }
            CFEffect::CFWritePrefix(name, value) => self.update_prefix_value(name, value, *id),
            CFEffect::CFSetProps(scope, name, props) => match scope {
                None => {
                    let state = self.read_variable(name);
                    let state = self.with_properties(name, state, props);
                    self.write_variable(name, state);
                }
                Some(Scope::GlobalScope) => {
                    let state = self.read_global(name);
                    let state = self.with_properties(name, state, props);
                    self.write_global(name, state);
                }
                Some(Scope::LocalScope | Scope::PrefixScope) => {
                    let state = self.read_local(name);
                    let state = self.with_properties(name, state, props);
                    self.write_local(name, state);
                }
            },
            CFEffect::CFUnsetProps(scope, name, props) => match scope {
                None => {
                    let state = self.read_variable(name);
                    self.write_variable(name, remove_properties(props, &state));
                }
                Some(Scope::GlobalScope) => {
                    let state = self.read_global(name);
                    self.write_global(name, remove_properties(props, &state));
                }
                Some(Scope::LocalScope | Scope::PrefixScope) => {
                    let state = self.read_local(name);
                    self.write_local(name, remove_properties(props, &state));
                }
            },
            CFEffect::CFUndefineVariable(name) => self.undefine_variable(name),
            CFEffect::CFUndefineNameref(name) => {
                self.write_variable(name, unset_variable_state());
            }
            CFEffect::CFForgetTarget(scope, name) => self.forget_target(*scope, name),
            CFEffect::CFUndefineFunction(name) => self.undefine_function(name),
            CFEffect::CFUndefine(name) => {
                self.undefine_variable(name);
                self.undefine_function(name);
            }
            CFEffect::CFDefineFunction(name, _id, entry, exit) => {
                self.write_function(
                    name,
                    FunctionDefinition::FunctionDefinition(name.clone(), *entry, *exit),
                );
            }
            CFEffect::CFHintArray(_) | CFEffect::CFHintDefined(_) => {}
        }
    }

    // merges (join)

    fn merge_maps_var(
        &mut self,
        kind: VReader,
        a: &VMap<VariableState>,
        b: &VMap<VariableState>,
    ) -> VMap<VariableState> {
        if vm_is_quick_equal(a, b) {
            return a.clone();
        }
        // Merge key by key; a key that has the same value on both sides merges
        // to that value (the merge is idempotent), so only the keys where the
        // maps differ need work, and the diff skips the subtrees they share.
        let mut out = a.storage.clone();
        for item in differences(a, b) {
            match item {
                // Only in b.
                DiffItem::Add(k, y) => {
                    let other = match kind {
                        VReader::Global => self.read_global(k),
                        VReader::Variable => self.read_variable(k),
                    };
                    out.insert(k.clone(), Rc::new(merge_variable_state(&other, y)));
                }
                // Only in a.
                DiffItem::Remove(k, x) => {
                    let other = match kind {
                        VReader::Global => self.read_global(k),
                        VReader::Variable => self.read_variable(k),
                    };
                    out.insert(k.clone(), Rc::new(merge_variable_state(x, &other)));
                }
                DiffItem::Update { old, new } => {
                    let merged = merge_shared_variable_state(old.1, new.1);
                    if !Rc::ptr_eq(&merged, old.1) {
                        out.insert(old.0.clone(), merged);
                    }
                }
            }
        }
        // The merge of a state with one that adds nothing is that state.
        if out.ptr_eq(&a.storage) {
            return a.clone();
        }
        VMap {
            version: -1,
            storage: out,
        }
    }

    fn merge_maps_func(
        &mut self,
        a: &VMap<FunctionValue>,
        b: &VMap<FunctionValue>,
    ) -> VMap<FunctionValue> {
        if vm_is_quick_equal(a, b) {
            return a.clone();
        }
        let mut out = a.storage.clone();
        for item in differences(a, b) {
            match item {
                DiffItem::Add(k, y) => {
                    let other = self.read_function(k);
                    out.insert(k.clone(), Rc::new(other.union(y).cloned().collect()));
                }
                DiffItem::Remove(k, x) => {
                    let other = self.read_function(k);
                    out.insert(k.clone(), Rc::new(x.union(&other).cloned().collect()));
                }
                DiffItem::Update { old, new } => {
                    out.insert(
                        old.0.clone(),
                        Rc::new(old.1.union(new.1).cloned().collect()),
                    );
                }
            }
        }
        VMap {
            version: -1,
            storage: out,
        }
    }

    fn merge_maybes_exit(
        &mut self,
        a: Option<&OrdSet<Id>>,
        b: Option<&OrdSet<Id>>,
    ) -> Option<OrdSet<Id>> {
        match (a, b) {
            (None, None) => None,
            (Some(v), None) | (None, Some(v)) => {
                let r = self.read_exit_codes();
                Some(union_exit_codes(v, &r))
            }
            (Some(v1), Some(v2)) => Some(union_exit_codes(v1, v2)),
        }
    }

    fn merge_state(&mut self, a: &InternalState, b: &InternalState) -> InternalState {
        // Kludge: temporarily blank the input so readVariable & friends don't
        // read from an intermediate state.
        let old = std::mem::replace(&mut self.input, new_internal_state());
        let x = self.do_merge(a, b);
        self.input = old;
        x
    }

    fn do_merge(&mut self, a: &InternalState, b: &InternalState) -> InternalState {
        match (a.s_is_reachable, b.s_is_reachable) {
            (Some(true), Some(false)) | (Some(false), Some(true)) => {
                self.fail("Unexpected merge of reachable and unreachable state");
                return unreachable_state();
            }
            (Some(false), Some(false)) => return unreachable_state(),
            _ => {}
        }
        if a.version >= 0 && b.version >= 0 && a.version == b.version {
            return a.clone();
        }
        let globals = self.merge_maps_var(VReader::Global, &a.s_global_values, &b.s_global_values);
        let locals = self.merge_maps_var(VReader::Variable, &a.s_local_values, &b.s_local_values);
        let callers =
            self.merge_maps_var(VReader::Variable, &a.s_caller_values, &b.s_caller_values);
        let prefix = self.merge_maps_var(VReader::Variable, &a.s_prefix_values, &b.s_prefix_values);
        let funcs = self.merge_maps_func(&a.s_function_targets, &b.s_function_targets);
        let exit = self.merge_maybes_exit(a.s_exit_codes.as_ref(), b.s_exit_codes.as_ref());
        let reach = match (a.s_is_reachable, b.s_is_reachable) {
            (Some(x), Some(y)) => Some(x && y),
            _ => None,
        };
        InternalState {
            version: -1,
            s_global_values: globals,
            s_local_values: locals,
            s_caller_values: callers,
            s_prefix_values: prefix,
            s_function_targets: funcs,
            s_exit_codes: exit,
            s_is_reachable: reach,
        }
    }

    fn merge_states(&mut self, def: InternalState, list: &[InternalState]) -> InternalState {
        if list.is_empty() {
            return def;
        }
        let mut acc = list[0].clone();
        for x in &list[1..] {
            acc = self.merge_state(&acc, x);
        }
        acc
    }
    fn merge_states_nonempty(&mut self, list: &[InternalState]) -> InternalState {
        let Some((first, rest)) = list.split_first() else {
            self.fail("Null node states");
            return unreachable_state();
        };
        let mut acc = first.clone();
        for x in rest {
            acc = self.merge_state(&acc, x);
        }
        acc
    }

    // stack frame management

    fn patch_output(&mut self, diff: &InternalState) {
        self.output = patch_state(&self.output, diff);
    }

    /// Patches in what a function did. What it wrote to the local variables of its callers goes to
    /// the variable that this caller finds. The assignments in front of the call end with it.
    /// Upstream drops all of that.
    fn patch_call(&mut self, result: InternalState) {
        let written = result.s_caller_values.clone();
        let mut rest = result;
        rest.s_caller_values = VMap::empty();
        self.patch_output(&rest);
        for (name, state) in written.iter() {
            if self.output.s_prefix_values.lookup(name).is_none() {
                self.write_nearest_local(name, (**state).clone());
            }
        }
    }

    /// `withNewStackFrame node isCall (dataflow node)`. Runs the dataflow from
    /// `node` in a fresh frame and returns it with the dependencies the frame
    /// collected.
    ///
    /// A function or subshell body is a dataflow of its own, so the analysis
    /// recurses here. The call goes through `stk.run`.
    async fn dataflow_in_new_frame(
        &mut self,
        stk: &mut Stk,
        node: Node,
        is_call: bool,
    ) -> (Frame, StateMap, Rc<Dependencies>) {
        let call_site = self.node;
        let state = self.output.clone();
        let frame = self.frames;
        self.frames += 1;
        self.add_caller(frame);
        let calls = self
            .stack
            .last()
            .map_or_default(|s| s.calls.clone())
            .push(call_site);
        let entry = StackEntry {
            frame,
            entry_point: node,
            is_function_call: is_call,
            calls,
            dependencies: BTreeSet::new(),
            stack_state: state,
        };
        let saved_input = std::mem::replace(&mut self.input, new_internal_state());
        let saved_output = std::mem::replace(&mut self.output, new_internal_state());
        let saved_node = self.node;
        self.node = node;
        self.stack.push(entry);
        let x = stk.run(|stk| self.dataflow(stk, node)).await;
        let deps = self.stack.pop().map_or_else(
            || {
                self.fail("Missing stack frame");
                BTreeSet::new()
            },
            |new_entry| new_entry.dependencies,
        );
        self.input = saved_input;
        self.output = saved_output;
        self.node = saved_node;
        (frame, x, Rc::new(deps))
    }

    /// Remembers the state in which the current node starts `frame`.
    fn add_caller(&mut self, frame: Frame) {
        let caller = self.stack.last().map(|entry| entry.frame);
        let call = (frame, caller, self.node);
        self.callers.insert(call, self.output.clone());
    }

    fn would_be_recursive(&mut self, node: Node) -> bool {
        let mut idxs: Vec<usize> = Vec::new();
        let mut res = false;
        for i in (0..self.stack.len()).rev() {
            idxs.push(i);
            if self.stack[i].entry_point == node {
                res = true;
                break;
            }
        }
        let dependency = Rc::new(StateDependency::DepIsRecursive(node, res));
        for i in idxs {
            self.stack[i].dependencies.insert(Rc::clone(&dependency));
        }
        res
    }

    fn register_flow_result(
        &mut self,
        entry: Node,
        frame: Frame,
        states: StateMap,
        deps: &Rc<Dependencies>,
    ) {
        let current = self.node;
        let calls = self.stack.last().map_or_default(|s| s.calls.clone());
        self.invocations.insert(
            (entry, current, calls),
            Invocation {
                frame,
                dependencies: Rc::clone(deps),
                states,
            },
        );
    }

    // cache

    fn fulfills_dependency(&self, entry: Node, dep: &StateDependency) -> bool {
        match dep {
            StateDependency::DepState(scope, name, val) => {
                let is_the_same = |state: &VariableState| {
                    state.variable_value == val.variable_value
                        && state.variable_properties == val.variable_properties
                };
                let all = self.stack.len();
                self.holds_for_variable(name, *scope, is_the_same)
                    && (val.origins == at_entry(*scope)
                        || self.state_with_sources(all, *scope, name).origins == val.origins)
            }
            StateDependency::DepProperties(scope, name, props) => {
                self.holds_for_variable(name, *scope, |state| state.variable_properties == *props)
            }
            StateDependency::DepFunction(name, val) => self.peek_func(name) == *val,
            StateDependency::DepIsRecursive(node, val) => {
                if *node == entry {
                    true
                } else {
                    *val == self.stack.iter().any(|f| f.entry_point == *node)
                }
            }
            StateDependency::DepExitCodes(val) => self.peek_exit_codes() == *val,
        }
    }

    fn fulfills_dependencies(&self, entry: Node, deps: &Dependencies) -> bool {
        deps.iter().all(|d| self.fulfills_dependency(entry, d))
    }

    fn get_cache(&self, node: Node) -> Option<Rc<FrameResult>> {
        if !self.enable_cache {
            return None;
        }
        self.cache
            .get(&node)?
            .iter()
            .find(|result| self.fulfills_dependencies(node, &result.dependencies))
            .cloned()
    }

    /// The first half of `runCached`. With a cached result for `node`, it
    /// patches the result in and returns `true`. Otherwise it returns `false`,
    /// and the caller computes the result and passes it to
    /// [`Self::cache_result`].
    fn use_cached(&mut self, node: Node) -> bool {
        let Some(result) = self.get_cache(node) else {
            return false;
        };
        self.add_caller(result.frame);
        self.patch_call(result.for_caller(&self.output));
        true
    }

    /// The second half of `runCached`. It stores a computed result and patches
    /// it in.
    fn cache_result(&mut self, node: Node, result: FrameResult) {
        let old = self.cache.remove(&node).unwrap_or_default();
        let state = result.for_caller(&self.output);
        let mut newlist = vec![Rc::new(result)];
        newlist.extend(old.into_iter().take(CACHE_ENTRIES));
        self.cache.insert(node, newlist);
        self.patch_call(state);
    }

    // transfer

    async fn transfer(&mut self, stk: &mut Stk, label: &CFNode) {
        match label {
            CFNode::CFStructuralNode
            | CFNode::CFEntryPoint(_)
            | CFNode::CFImpliedExit
            | CFNode::CFResolvedExit
            | CFNode::CFSetBackgroundPid(_) => {}
            CFNode::CFExecuteCommand(cmd) => self.transfer_command(stk, cmd.clone()).await,
            CFNode::CFExecuteSubshell(_reason, entry, exit) => {
                self.transfer_subshell(stk, *entry, *exit).await;
            }
            CFNode::CFExecuteFunction(entry, exit) => {
                self.transfer_function(stk, *entry, *exit).await;
            }
            CFNode::CFApplyEffects(effects) => {
                for e in effects {
                    self.transfer_effect(e);
                }
            }
            CFNode::CFSetExitCode(id) => {
                self.output = set_exit_code(*id, &self.output);
            }
            CFNode::CFUnresolvedExit | CFNode::CFUnreachable => {
                self.patch_output(&unreachable_state());
            }
            CFNode::CFDropLocalVariables => {
                let mut c = self.output.clone();
                c.s_local_values = VMap::empty();
                self.output = modified(c);
            }
            CFNode::CFDropPrefixAssignments => {
                let mut c = self.output.clone();
                c.s_prefix_values = VMap::empty();
                self.output = modified(c);
            }
        }
    }

    async fn transfer_subshell(&mut self, stk: &mut Stk, entry: Node, exit: Node) {
        let initial = self.output.clone();
        if !self.use_cached(entry) {
            let result = self.subshell_recompute(stk, entry, exit).await;
            self.cache_result(entry, result);
        }
        let res_exit = self.output.s_exit_codes.clone();
        let mut newout = initial;
        newout.s_exit_codes = res_exit;
        self.output = newout;
    }

    async fn subshell_recompute(&mut self, stk: &mut Stk, entry: Node, exit: Node) -> FrameResult {
        let (frame, states, deps) = self.dataflow_in_new_frame(stk, entry, false).await;
        let res = states.get(&exit).map_or_else(
            || {
                self.fail("Subshell has no exit");
                unreachable_state()
            },
            |(_, res)| res.clone(),
        );
        self.register_flow_result(entry, frame, states, &deps);
        FrameResult::of_a_subshell(frame, deps, res)
    }

    async fn transfer_command(&mut self, stk: &mut Stk, name: Option<String>) {
        let Some(name) = name else {
            return;
        };
        let targets = self.read_function(&name);
        let funcs: Vec<FunctionDefinition> = targets.into_iter().collect();
        self.transfer_multiple(stk, &funcs).await;
    }

    async fn transfer_multiple(&mut self, stk: &mut Stk, funcs: &[FunctionDefinition]) {
        let original = self.output.clone();
        let mut branches = Vec::new();
        for f in funcs {
            self.output = original.clone();
            if let FunctionDefinition::FunctionDefinition(_name, entry, exit) = f {
                self.transfer_function(stk, *entry, *exit).await;
            }
            branches.push(self.output.clone());
        }
        let merged = self.merge_states(original.clone(), &branches);
        let patched = patch_state(&original, &merged);
        self.output = patched;
    }

    /// `transferFunctionValue`, for a function that is known.
    async fn transfer_function(&mut self, stk: &mut Stk, entry: Node, exit: Node) {
        let is_recursive = self.would_be_recursive(entry);
        if is_recursive {
            // TODO: Find a better strategy for recursion
        } else if !self.use_cached(entry) {
            let result = self.tfv_recompute(stk, entry, exit).await;
            self.cache_result(entry, result);
        }
    }

    async fn tfv_recompute(&mut self, stk: &mut Stk, entry: Node, exit: Node) -> FrameResult {
        let (frame, states, deps) = self.dataflow_in_new_frame(stk, entry, true).await;
        let res = match states.get(&exit) {
            Some((_input, output)) => {
                // The function's own locals end here.
                let mut o = output.clone();
                o.s_local_values = VMap::empty();
                modified(o)
            }
            None => unreachable_state(),
        };
        self.register_flow_result(entry, frame, states, &deps);
        FrameResult::of_a_function(frame, deps, res)
    }

    // the iterative DFA

    /// The merge of the states that flow into `node`, of which there is one at
    /// least.
    fn merge_inputs(
        &mut self,
        merges: &mut InputMerges,
        node: Node,
        inputs: &[&InternalState],
    ) -> InternalState {
        let (mut acc, new) = merges
            .last(node, inputs)
            .unwrap_or_else(|| (inputs[0].clone(), inputs[1..].to_vec()));
        if new.is_empty() {
            return acc;
        }
        for x in new {
            acc = self.merge_state(&acc, x);
        }
        merges.record(node, inputs, &acc);
        acc
    }

    async fn process(
        &mut self,
        stk: &mut Stk,
        states: &mut StateMap,
        merges: &mut InputMerges,
        node: Node,
    ) -> bool {
        let incoming = self.pred_flow.get(&node).map_or(&[][..], Vec::as_slice);
        let branches = self.succ_all.get(&node).is_some_and(|next| next.len() >= 2);
        let label: &'g CFNode = self
            .labels
            .get(&node)
            .copied()
            .unwrap_or(&CFNode::CFStructuralNode);

        let inputs: Vec<&InternalState> = incoming
            .iter()
            .filter_map(|c| states.get(c).map(|x| &x.1))
            .filter(|c| c.s_is_reachable != Some(false))
            .collect();
        let input = match inputs[..] {
            [] if incoming.is_empty() => new_internal_state(),
            [] => unreachable_state(),
            _ => self.merge_inputs(merges, node, &inputs),
        };

        self.input = input.clone();
        self.output = input.clone();
        self.node = node;
        self.transfer(stk, label).await;
        let new_output = self.output.clone();
        let result = if branches {
            self.version_state(new_output)
        } else {
            new_output
        };
        let old = states.insert(node, (input, result.clone()));
        old.is_none_or(|(_, old_output)| !state_eq(&old_output, &result))
    }

    async fn dataflow(&mut self, stk: &mut Stk, entry: Node) -> StateMap {
        // The places of the nodes in the order.
        let mut pending: BTreeSet<usize> = BTreeSet::new();
        pending.extend(self.order.places.get(&entry));
        let mut states: StateMap = BTreeMap::new();
        let mut merges = InputMerges::default();
        let saved_in = self.input.clone();
        let saved_out = self.output.clone();
        let mut n = ITERATION_COUNT;
        loop {
            if n == 0 {
                self.fail("DFA did not reach fix point");
            }
            if self.internal_error.is_some() {
                break;
            }
            if n == FALLBACK_THRESHOLD {
                self.enable_cache = false;
            }
            let Some(next) = pending.pop_first().map(|place| self.order.nodes[place]) else {
                break;
            };
            if self.process(stk, &mut states, &mut merges, next).await {
                let behind = self.succ_all.get(&next).into_iter().flatten();
                pending.extend(behind.filter_map(|node| self.order.places.get(node)));
            }
            n -= 1;
        }
        self.input = saved_in;
        self.output = saved_out;
        states
    }

    async fn run_root(
        &mut self,
        stk: &mut Stk,
        env: InternalState,
        entry: Node,
        exit: Node,
    ) -> InternalState {
        self.input = env.clone();
        self.output = env;
        self.node = entry;
        let (frame, states, deps) = self.dataflow_in_new_frame(stk, entry, false).await;
        let res = states.get(&exit).map_or_else(
            || {
                self.fail("Missing exit state");
                unreachable_state()
            },
            |(_, res)| res.clone(),
        );
        self.register_flow_result(entry, frame, states, &deps);
        res
    }

    async fn analyze_stragglers(
        &mut self,
        stk: &mut Stk,
        state: &InternalState,
        stragglers: &[FunctionDefinition],
    ) {
        for def in stragglers {
            self.input = state.clone();
            self.output = state.clone();
            if let FunctionDefinition::FunctionDefinition(_, entry, exit) = def {
                self.node = *entry;
                self.transfer_function(stk, *entry, *exit).await;
            }
        }
    }
}

// Top-level orchestration helpers

fn insert_in(
    overwrite: bool,
    scope: Scope,
    name: &str,
    val: VariableState,
    state: &InternalState,
) -> InternalState {
    let exists = match scope {
        Scope::PrefixScope => state.s_prefix_values.lookup(name).is_some(),
        Scope::LocalScope => state.s_caller_values.lookup(name).is_some(),
        Scope::GlobalScope => state.s_global_values.lookup(name).is_some(),
    };
    if overwrite || !exists {
        match scope {
            Scope::PrefixScope => insert_prefix(name, val, state),
            // What a frame read there, it had not written itself.
            Scope::LocalScope => insert_caller(name, val, state),
            Scope::GlobalScope => insert_global(name, val, state),
        }
    } else {
        state.clone()
    }
}

/// Create an `InternalState` that fulfills the given dependencies. It has no
/// function targets, because no state that a caller can see has them, but its
/// version says that there are some.
fn deps_to_state(deps: &Dependencies) -> InternalState {
    let mut state = new_internal_state();
    for dep in deps {
        state = match &**dep {
            StateDependency::DepFunction(_, _) => modified(state),
            StateDependency::DepIsRecursive(_, _) => state,
            StateDependency::DepState(scope, name, val) => {
                insert_in(true, *scope, name, val.clone(), &state)
            }
            StateDependency::DepProperties(scope, name, props) => {
                let vs = VariableState {
                    variable_value: unknown_variable_value(),
                    variable_properties: props.clone(),
                    origins: at_entry(*scope),
                };
                insert_in(false, *scope, name, vs, &state)
            }
            StateDependency::DepExitCodes(s) => set_exit_codes(s.clone(), &state),
        };
    }
    state
}

/// Get all the functions defined in an `InternalState` (keyed by entry node).
fn get_function_targets(state: &InternalState) -> BTreeMap<Node, FunctionDefinition> {
    let mut out = BTreeMap::new();
    for (_, val) in state.s_function_targets.iter() {
        for d in val.iter() {
            if let FunctionDefinition::FunctionDefinition(_, entry, _) = d {
                out.insert(*entry, d.clone());
            }
        }
    }
    out
}

fn internal_to_external(frames: &Rc<Frames>, s: &InternalState) -> ProgramState {
    // O(1): the maps are shared, and `ProgramState` resolves them by scope
    // precedence and censors the literal value when a variable is read.
    ProgramState {
        global_values: ScopeValues::flat(&s.s_global_values),
        local_values: ScopeValues::flat(&s.s_local_values),
        caller_values: ScopeValues::flat(&s.s_caller_values).shared(),
        prefix_values: ScopeValues::flat(&s.s_prefix_values).shared(),
        seen_in_different_scopes: VariableState::empty_storage(),
        frames: Rc::clone(frames),
        exit_codes: s.s_exit_codes.clone().unwrap_or_default(),
        state_is_reachable: s.s_is_reachable.unwrap_or(true),
    }
}

/// `internalToExternal (patchState base diff)` in O(1): the same cases as
/// [`patch_state`], with its last one (a per-map left-biased union) left as
/// two layers that a lookup resolves. The function targets are not part of
/// the external state, so they are not patched at all.
fn patched_to_external(
    frames: &Rc<Frames>,
    base: &InternalState,
    diff: &InternalState,
) -> ProgramState {
    if diff.version == 0 {
        return internal_to_external(frames, base);
    }
    if base.version == 0 || state_is_quick_equal(base, diff) {
        return internal_to_external(frames, diff);
    }
    ProgramState {
        global_values: ScopeValues::patched(&base.s_global_values, &diff.s_global_values),
        local_values: ScopeValues::patched(&base.s_local_values, &diff.s_local_values),
        caller_values: ScopeValues::patched(&base.s_caller_values, &diff.s_caller_values).shared(),
        prefix_values: ScopeValues::patched(&base.s_prefix_values, &diff.s_prefix_values).shared(),
        seen_in_different_scopes: VariableState::empty_storage(),
        frames: Rc::clone(frames),
        exit_codes: diff
            .s_exit_codes
            .as_ref()
            .or(base.s_exit_codes.as_ref())
            .cloned()
            .unwrap_or_default(),
        state_is_reachable: diff.s_is_reachable.or(base.s_is_reachable).unwrap_or(true),
    }
}

/// The variables of one scope of a state.
type ScopeOf = fn(&InternalState) -> &VMap<VariableState>;

/// One scope of [`MergedInvocations`]: the states of the last node, and their merge.
struct MergedScope {
    scope: ScopeOf,
    states: Vec<OrdMap<Rc<str>, Rc<VariableState>>>,
    merged: OrdMap<Rc<str>, Rc<VariableState>>,
}

impl MergedScope {
    fn new(bases: &[&InternalState], scope: ScopeOf) -> Self {
        let mut out = Self {
            scope,
            states: vec![VariableState::empty_storage(); bases.len()],
            merged: VariableState::empty_storage(),
        };
        let names = bases.iter().flat_map(|base| scope(base).storage.keys());
        out.merge(bases, names.cloned().collect());
        out
    }

    /// The merge where the invocations in order have `states` over their bases. Only the names that
    /// changed since the last node are merged. That is one where a command writes one variable, out
    /// of all that the function wrote. Their names go to `all_changed` too.
    fn of(
        &mut self,
        bases: &[&InternalState],
        states: &[&InternalState],
        all_changed: &mut BTreeSet<Rc<str>>,
    ) -> ScopeValues {
        let mut changed = BTreeSet::new();
        for (last, state) in self.states.iter_mut().zip(states) {
            let new = &(self.scope)(state).storage;
            if last.ptr_eq(new) {
                continue;
            }
            changed.extend(last.diff(new).map(|item| match item {
                DiffItem::Add(name, _) | DiffItem::Remove(name, _) => Rc::clone(name),
                DiffItem::Update { new, .. } => Rc::clone(new.0),
            }));
            *last = new.clone();
        }
        all_changed.extend(changed.iter().cloned());
        self.merge(bases, changed);
        ScopeValues::flat(&VMap {
            version: -1,
            storage: self.merged.clone(),
        })
    }

    fn merge(&mut self, bases: &[&InternalState], names: BTreeSet<Rc<str>>) {
        for name in names {
            let values: Vec<_> = self
                .states
                .iter()
                .zip(bases)
                .map(|(state, base)| {
                    let base = &(self.scope)(base).storage;
                    state.get(&name).or_else(|| base.get(&name))
                })
                .collect();
            if values.iter().all(Option::is_none) {
                self.merged.remove(&name);
                continue;
            }
            // No frame is open any more, so there is no other state to read a value from.
            let unknown = Rc::new(unknown_variable_state().at_entry(Scope::GlobalScope));
            let merged = values
                .into_iter()
                .map(|value| Rc::clone(value.unwrap_or(&unknown)))
                .reduce(|merged, value| merge_shared_variable_state(&merged, &value));
            if let Some(merged) = merged {
                self.merged.insert(name, merged);
            }
        }
    }
}

/// What the nodes that occur in the same invocations get as their states: for
/// each invocation the state patched onto the dependency base of it, merged.
///
/// The merge of two values is their least upper bound, so its order does not
/// matter, and a name can be merged alone.
///
/// The exit codes are merged in order. The state after a subshell has other exit
/// codes than the state before it, and the same version, as upstream has it. So
/// `patch_state` and `merge_state` can take the two for one state.
struct MergedInvocations<'a> {
    frames: Rc<Frames>,
    bases: Vec<&'a InternalState>,
    global_values: MergedScope,
    local_values: MergedScope,
    caller_values: MergedScope,
    prefix_values: MergedScope,
    /// As in [`ProgramState`], for the last node.
    seen_in_different_scopes: OrdMap<Rc<str>, Rc<VariableState>>,
}

/// The scopes in the order in which the shell looks for a variable.
const SCOPES: [ScopeOf; 4] = [
    |state| &state.s_prefix_values,
    |state| &state.s_local_values,
    |state| &state.s_caller_values,
    |state| &state.s_global_values,
];

impl<'a> MergedInvocations<'a> {
    fn new(frames: Rc<Frames>, bases: Vec<&'a InternalState>) -> Self {
        let seen_in_different_scopes = Self::all_seen_in_different_scopes(&bases, &bases);
        Self {
            frames,
            seen_in_different_scopes,
            global_values: MergedScope::new(&bases, |s| &s.s_global_values),
            local_values: MergedScope::new(&bases, |s| &s.s_local_values),
            caller_values: MergedScope::new(&bases, |s| &s.s_caller_values),
            prefix_values: MergedScope::new(&bases, |s| &s.s_prefix_values),
            bases,
        }
    }

    /// The merge for a node that has `states` in the invocations in order.
    fn merge(&mut self, ctx: &mut Ctx<'_>, states: &[&InternalState]) -> ProgramState {
        if states.iter().any(|state| state.s_is_reachable.is_some()) {
            // Two unreachable states merge to one without variables, so here
            // the order matters.
            return ProgramState {
                seen_in_different_scopes: Self::all_seen_in_different_scopes(&self.bases, states),
                ..internal_to_external(
                    &self.frames,
                    &self.merge_in_order(ctx, states, InternalState::clone),
                )
            };
        }
        let merged = self.merge_in_order(ctx, states, |state| InternalState {
            version: state.version,
            s_exit_codes: state.s_exit_codes.clone(),
            ..new_internal_state()
        });
        let mut changed = BTreeSet::new();
        let global_values = self.global_values.of(&self.bases, states, &mut changed);
        let local_values = self.local_values.of(&self.bases, states, &mut changed);
        let caller_values = self.caller_values.of(&self.bases, states, &mut changed);
        let prefix_values = self.prefix_values.of(&self.bases, states, &mut changed);
        for name in changed {
            match Self::seen_in_different_scopes(&self.bases, states, &name) {
                Some(value) => {
                    self.seen_in_different_scopes.insert(name, value);
                }
                // Taking a name out of the shared empty map would copy it.
                None if self.seen_in_different_scopes.contains_key(&name) => {
                    self.seen_in_different_scopes.remove(&name);
                }
                None => {}
            }
        }
        ProgramState {
            global_values,
            local_values,
            caller_values: caller_values.shared(),
            prefix_values: prefix_values.shared(),
            seen_in_different_scopes: self.seen_in_different_scopes.clone(),
            frames: Rc::clone(&self.frames),
            exit_codes: merged.s_exit_codes.unwrap_or_default(),
            state_is_reachable: true,
        }
    }

    /// [`Self::seen_in_different_scopes`] for each variable. One of them is in another scope than the
    /// global one.
    fn all_seen_in_different_scopes(
        bases: &[&InternalState],
        states: &[&InternalState],
    ) -> OrdMap<Rc<str>, Rc<VariableState>> {
        let [prefix, local, caller, _] = SCOPES;
        let names: BTreeSet<&Rc<str>> = [prefix, local, caller]
            .iter()
            .flat_map(|scope| bases.iter().chain(states).map(|state| scope(state)))
            .flat_map(|variables| variables.storage.keys())
            .collect();
        let mut all = VariableState::empty_storage();
        for name in names {
            if let Some(value) = Self::seen_in_different_scopes(bases, states, name) {
                all.insert(Rc::clone(name), value);
            }
        }
        all
    }

    /// The merge of what the invocations see for `name`, or `None` where they all find it in the same
    /// scope. An unknown variable is a global one.
    fn seen_in_different_scopes(
        bases: &[&InternalState],
        states: &[&InternalState],
        name: &str,
    ) -> Option<Rc<VariableState>> {
        let unknown = Rc::new(unknown_variable_state().at_entry(Scope::GlobalScope));
        let mut seen = bases
            .iter()
            .zip(states)
            .filter(|(_, state)| state.s_is_reachable != Some(false))
            .map(|(base, state)| {
                SCOPES
                    .iter()
                    .enumerate()
                    .find_map(|(index, scope)| {
                        let value = scope(state).storage.get(name);
                        Some((index, value.or_else(|| scope(base).storage.get(name))?))
                    })
                    .unwrap_or((SCOPES.len() - 1, &unknown))
            });
        let (first, value) = seen.next()?;
        let mut differ = false;
        let merged = seen.fold(Rc::clone(value), |merged, (index, value)| {
            differ |= index != first;
            merge_shared_variable_state(&merged, value)
        });
        differ.then_some(merged)
    }

    /// Patches and merges what `part` takes from the bases and the states.
    fn merge_in_order(
        &self,
        ctx: &mut Ctx<'_>,
        states: &[&InternalState],
        part: fn(&InternalState) -> InternalState,
    ) -> InternalState {
        let patched: Vec<InternalState> = self
            .bases
            .iter()
            .zip(states)
            .map(|(base, state)| patch_state(&part(base), &part(state)))
            .collect();
        ctx.merge_states_nonempty(&patched)
    }
}

fn node_range(g: &CFGraph) -> (Node, Node) {
    let mut mn = usize::MAX;
    let mut mx = 0usize;
    for (n, _) in &g.nodes {
        if *n < mn {
            mn = *n;
        }
        if *n > mx {
            mx = *n;
        }
    }
    (mn, mx)
}

/// The states before and after each node in all the frames: `flattenByNode ∘ groupByNode ∘ addDeps`, then
/// `internalToExternal`.
///
/// `addDeps` patches every state of an invocation onto that invocation's
/// dependency base, and `flattenByNode` merges what a node has in each. A
/// node that occurs in one invocation only needs no merge, so its patched
/// state goes straight to `internalToExternal`, and `patched_to_external`
/// leaves the patch as two layers instead of building the union.
fn states_of_the_nodes(ctx: &mut Ctx<'_>) -> IdMap<Node, (ProgramState, ProgramState)> {
    let invocations = std::mem::take(&mut ctx.invocations);
    let bases: Vec<InternalState> = invocations
        .values()
        .map(|of| deps_to_state(&of.dependencies))
        .collect();
    let callers = Rc::new(std::mem::take(&mut ctx.callers));
    let frames: Vec<Frame> = invocations.values().map(|of| of.frame).collect();
    let frames_of = |of: &[usize]| {
        Rc::new(Frames {
            frames: of.iter().map(|i| frames[*i]).collect(),
            callers: Rc::clone(&callers),
        })
    };
    let mut occurrences: BTreeMap<Node, Vec<(usize, &NodeStates)>> = BTreeMap::new();
    for (i, of) in invocations.values().enumerate() {
        for (node, states) in &of.states {
            occurrences.entry(*node).or_default().push((i, states));
        }
    }

    // The nodes of a function occur in the same invocations of it, nearly all
    // of them, and share the merged bases.
    let mut together: BTreeMap<Vec<usize>, Vec<Node>> = BTreeMap::new();
    let mut node_to_data: IdMap<Node, (ProgramState, ProgramState)> = IdMap::default();
    let alone: Vec<_> = (0..bases.len()).map(|i| frames_of(&[i])).collect();
    for (node, list) in &occurrences {
        if let [(i, (pre, post))] = list[..] {
            let data = (
                patched_to_external(&alone[i], &bases[i], pre),
                patched_to_external(&alone[i], &bases[i], post),
            );
            node_to_data.insert(*node, data);
        } else {
            let of = list.iter().map(|(i, _)| *i).collect();
            together.entry(of).or_default().push(*node);
        }
    }
    for (of, nodes) in together {
        let mut merged =
            MergedInvocations::new(frames_of(&of), of.iter().map(|i| &bases[*i]).collect());
        for node in nodes {
            let states = occurrences[&node].iter().map(|(_, states)| states);
            let pre: Vec<_> = states.clone().map(|(pre, _)| pre).collect();
            let post: Vec<_> = states.map(|(_, post)| post).collect();
            let data = (merged.merge(ctx, &pre), merged.merge(ctx, &post));
            node_to_data.insert(node, data);
        }
    }
    node_to_data
}

/// The abstract-interpretation entry point (Haskell `analyzeControlFlow`). The dialect says which names
/// are those of a variable.
///
/// # Errors
///
/// When an invariant of the graph or of the analysis does not hold, where
/// upstream dies.
pub fn analyze_control_flow(
    params: CFGParameters,
    dialect: Dialect,
    t: &Token,
) -> Result<CFGAnalysis, InternalError> {
    let cfg = build_graph_as(params, dialect, t)?;
    let Some(&(entry, exit)) = cfg.cf_id_to_range.get(&t.id) else {
        return Err(InternalError("Missing root"));
    };

    let mut ctx = Ctx::new(&cfg.cf_graph, dialect);
    let env = create_environment_state(dialect);

    // The analysis recurses into function and subshell bodies as deep as the
    // script nests them, and it runs on a heap stack.
    let mut stack = reblessive::Stack::new();

    // Do a dataflow analysis starting on the root node.
    let exit_state = stack
        .enter(|stk| ctx.run_root(stk, env.clone(), entry, exit))
        .finish();

    // All nodes we've touched.
    let mut invoked_nodes: BTreeSet<Node> = BTreeSet::new();
    for of in ctx.invocations.values() {
        for k in of.states.keys() {
            invoked_nodes.insert(*k);
        }
    }

    // Invoke all functions that were declared but not invoked (dead-code warnings).
    let declared = get_function_targets(&exit_state);
    let uninvoked: Vec<FunctionDefinition> = declared
        .iter()
        .filter(|(k, _)| !invoked_nodes.contains(*k))
        .map(|(_, v)| v.clone())
        .collect();

    if !uninvoked.is_empty() {
        let mut s = patch_state(&env, &exit_state);
        s.s_exit_codes = None;
        // The script doesn't show what else ran before a function that it never calls.
        let globals = s.s_global_values.storage.clone();
        for (name, state) in &globals {
            if !state.origins.contains(&Origin::Source(None)) {
                let state = VariableState {
                    origins: merge_origins(&state.origins, &unknown_origins()),
                    ..(**state).clone()
                };
                s.s_global_values = s.s_global_values.insert(name, state);
            }
        }
        let input = modified(s);
        stack
            .enter(|stk| ctx.analyze_stragglers(stk, &input, &uninvoked))
            .finish();
    }

    let mut node_to_data = states_of_the_nodes(&mut ctx);
    if let Some(e) = ctx.internal_error {
        return Err(e);
    }

    // Fill in unreachable states for anything we didn't get to.
    let (mn, mx) = node_range(&cfg.cf_graph);
    let unreachable = internal_to_external(&Rc::default(), &unreachable_state());
    for n in mn..=mx {
        node_to_data
            .entry(n)
            .or_insert_with(|| (unreachable.clone(), unreachable.clone()));
    }

    let text_in_arrays = ctx.text_in_arrays;
    Ok(CFGAnalysis {
        graph: cfg.cf_graph,
        token_to_range: cfg.cf_id_to_range,
        token_to_nodes: cfg.cf_id_to_nodes,
        post_dominators: cfg.cf_post_dominators,
        node_to_data,
        text_in_arrays,
    })
}

// Tests
//
// NB: CFGAnalysis.hs itself defines NO `prop_` tests (its `$quickCheckAll`
// collects zero properties — the checks that consume this analysis, e.g.
// SC2154/SC2086/SC2034, carry the prop_ tests, in Analytics.hs). These tests
// therefore exercise the ported abstract interpretation directly against the
// documented lattice semantics, via a faithful parse+analyze helper.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::parser::parse_script;
    use crate::script::tree::InnerToken;

    #[test]
    fn call_sites_order_as_the_list_they_stand_for() {
        let mut seed: u64 = 0xD1B5_4A32_D192_ED03;
        let mut next = |bound: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((seed >> 33) % bound).unwrap_or(0)
        };
        // Each list grows from a shared tail, as frames grow them. Beside each
        // list lies its plain vector, innermost first.
        let mut made: Vec<(CallSites, Vec<Node>)> = vec![(CallSites::default(), Vec::new())];
        for _ in 0..200 {
            let (base, plain) = made[next(made.len() as u64)].clone();
            let node = next(4);
            let mut grown = vec![node];
            grown.extend(&plain);
            made.push((base.push(node), grown));
        }
        for (a, va) in &made {
            for (b, vb) in &made {
                assert_eq!(a.cmp(b), va.cmp(vb), "{va:?} {vb:?}");
                assert_eq!(a == b, va == vb);
            }
        }
    }

    #[test]
    fn a_deep_call_site_list_drops_in_a_small_stack() {
        let dropped = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(|| {
                let mut calls = CallSites::default();
                for node in 0..200_000 {
                    calls = calls.push(node);
                }
                drop(calls);
            })
            .and_then(|h| h.join().map_err(|_| std::io::Error::other("panicked")));
        assert!(dropped.is_ok());
    }

    #[test]
    fn short_literal_texts_compare_as_their_strings_do() {
        let texts = [
            "", "a", "b", "ab", "ba", "aa", "aab", "aba", "\0", "\0\0", "é",
        ];
        for a in texts {
            for b in texts {
                let (x, y) = (LiteralText::new(a), LiteralText::new(b));
                assert_eq!(x == y, a == b, "{a:?} {b:?}");
                assert_eq!(x.append(y), LiteralText::new(&format!("{a}{b}")));
            }
            assert!(LiteralText::EMPTY <= LiteralText::new(a));
        }
    }

    #[test]
    fn a_variable_that_doubles_on_each_line_takes_no_memory_for_its_text() {
        for double in ["x=\"$x$x\"\n", "x=$x$x\n", "x+=$x\n", "y=$x$x; x=$y$y\n"] {
            let src = format!("x=a\n{}echo \"$x\"\n", double.repeat(200));
            let state = outgoing(&src);
            assert_eq!(state.space_status("x"), Some(SpaceStatus::SpaceStatusClean));
        }
    }

    #[test]
    fn exit_code_snapshots_share_storage_without_changing_older_states() {
        let original = set_exit_code(Id(1), &new_internal_state());
        let snapshot = original.clone();
        assert!(
            original
                .s_exit_codes
                .as_ref()
                .unwrap()
                .ptr_eq(snapshot.s_exit_codes.as_ref().unwrap())
        );
        let mut external = internal_to_external(&Rc::default(), &snapshot);
        assert!(
            external
                .exit_codes
                .ptr_eq(snapshot.s_exit_codes.as_ref().unwrap())
        );
        external.exit_codes.insert(Id(3));
        assert_eq!(external.exit_codes(), &OrdSet::from(vec![Id(1), Id(3)]));
        let changed = set_exit_code(Id(2), &snapshot);
        assert_eq!(
            internal_to_external(&Rc::default(), &original).exit_codes(),
            &OrdSet::unit(Id(1))
        );
        assert_eq!(
            internal_to_external(&Rc::default(), &changed).exit_codes(),
            &OrdSet::unit(Id(2))
        );
    }

    #[test]
    fn exit_code_unions_preserve_values_and_reuse_containing_sets() {
        let small = OrdSet::unit(Id(1));
        let large = OrdSet::from(vec![Id(1), Id(2)]);
        assert!(union_exit_codes(&small, &large).ptr_eq(&large));
        assert!(union_exit_codes(&large, &small).ptr_eq(&large));
        assert!(union_exit_codes(&large, &large).ptr_eq(&large));
        let other = OrdSet::from(vec![Id(2), Id(3)]);
        assert_eq!(
            union_exit_codes(&large, &other),
            OrdSet::from(vec![Id(1), Id(2), Id(3)])
        );
        assert_eq!(large, OrdSet::from(vec![Id(1), Id(2)]));
        assert_eq!(other, OrdSet::from(vec![Id(2), Id(3)]));
    }

    #[test]
    fn a_node_is_visited_once_all_that_lead_to_it_are() {
        let places = |edges: &[(Node, Node)]| {
            let nodes: BTreeSet<Node> = edges.iter().flat_map(|(from, to)| [*from, *to]).collect();
            let nodes = nodes
                .into_iter()
                .map(|node| (node, CFNode::CFStructuralNode));
            let edges = edges.iter().map(|(from, to)| (*from, *to, CFEdge::CFEFlow));
            let graph = CFGraph::mk_graph(nodes.collect(), edges.collect());
            Ctx::new(&graph, Dialect::Bash).order.nodes
        };
        // The end of a `case`, 2, has a lower number than its branches.
        let of_a_case = places(&[(1, 4), (1, 5), (1, 6), (4, 2), (5, 2), (6, 2), (2, 3)]);
        assert_eq!(of_a_case[..1], [1]);
        assert_eq!(of_a_case[4..], [2, 3]);
        // A loop with the body 3 and 4, and what comes after it.
        assert_eq!(
            places(&[(1, 2), (2, 3), (3, 4), (4, 2), (2, 5), (5, 6)]),
            [1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn a_union_prefers_the_values_of_its_first_map() {
        let map = |keys: std::ops::Range<i32>, value: char| -> OrdMap<i32, char> {
            keys.map(|k| (k, value)).collect()
        };
        for (pref, other) in [
            (0..100, 50..150),
            (0..100, 0..100),
            (0..100, 0..3),
            (0..100, 98..103),
            (0..3, 0..100),
            (0..0, 0..100),
            (0..100, 0..0),
            (0..0, 0..0),
        ] {
            let mut expected = map(other.clone(), 'o');
            expected.extend(map(pref.clone(), 'p'));
            let union = union_left(&map(pref, 'p'), &map(other, 'o'));
            assert_eq!(union, expected);
        }
        let grown = map(0..100, 'p').update(7, 'q').update(200, 'q');
        assert_eq!(union_left(&map(0..100, 'p'), &grown).get(&7), Some(&'p'));
        assert_eq!(union_left(&map(0..100, 'p'), &grown).get(&200), Some(&'q'));
    }

    #[test]
    fn merged_invocations_equal_the_merge_of_the_patched_states() {
        let mut seed: u64 = 7;
        let mut next = |bound: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((seed >> 33) % bound).unwrap_or(0)
        };
        let versioned = InternalState {
            version: 5,
            ..insert_global("x", unknown_variable_state(), &new_internal_state())
        };
        let mut state = |deps: bool| {
            let mut s = new_internal_state();
            for _ in 0..next(6) {
                let value = [
                    unknown_variable_value(),
                    empty_variable_value(),
                    unknown_integer_value(),
                    literal_to_variable_value("a"),
                    literal_to_variable_value("b c"),
                    append_variable_value(&unknown_integer_value(), &unknown_variable_value()),
                ][next(6)]
                .clone();
                let mut variable = VariableState {
                    variable_value: value,
                    variable_properties: default_properties(),
                    origins: [
                        no_origins(),
                        unknown_origins(),
                        Rc::new(BTreeSet::from([Origin::Source(Some(Id(1)))])),
                        at_entry(Scope::GlobalScope),
                    ][next(4)]
                    .clone(),
                };
                if next(2) == 0 {
                    let props = [CFVariableProp::CFVPExport, CFVariableProp::CFVPInteger];
                    let props = props[next(2)];
                    variable = add_properties(&BTreeSet::from([props]), &variable);
                }
                let insert = [insert_global, insert_local, insert_prefix][next(3)];
                s = insert(["x", "y", "z"][next(3)], variable, &s);
            }
            if deps && next(3) == 0 {
                s = modified(s);
            }
            if !deps && next(3) == 0 {
                s = [new_internal_state(), versioned.clone()][next(2)].clone();
            }
            if next(2) == 0 {
                let version = s.version;
                s = set_exit_code([Id(1), Id(2), Id(3)][next(3)], &s);
                if next(2) == 0 {
                    // As after a subshell.
                    s.version = version;
                }
            }
            if !deps && next(5) == 0 {
                s = patch_state(&s, &unreachable_state());
            }
            s
        };
        let cfg = CFGraph::mk_graph(Vec::new(), Vec::new());
        for round in 0..2000 {
            let count = 2 + round % 4;
            let bases: Vec<_> = (0..count).map(|_| state(true)).collect();
            let mut invocations = MergedInvocations::new(Rc::default(), bases.iter().collect());
            // Each node goes on from the one before it.
            for _ in 0..4 {
                let states: Vec<_> = (0..count).map(|_| state(false)).collect();
                let patched: Vec<_> = bases
                    .iter()
                    .zip(&states)
                    .map(|(base, state)| patch_state(base, state))
                    .collect();
                let mut ctx = Ctx::new(&cfg, Dialect::Bash);
                let expected =
                    internal_to_external(&Rc::default(), &ctx.merge_states_nonempty(&patched));
                let merged = invocations.merge(&mut ctx, &states.iter().collect::<Vec<_>>());
                let scopes = |state: &ProgramState| {
                    let or_none = |values: &Option<Rc<ScopeValues>>| {
                        let none = VariableState::empty_storage;
                        values.as_ref().map_or_else(none, |v| v.top.storage.clone())
                    };
                    [
                        state.global_values.top.storage.clone(),
                        state.local_values.top.storage.clone(),
                        or_none(&state.caller_values),
                        or_none(&state.prefix_values),
                    ]
                };
                assert_eq!(scopes(&merged), scopes(&expected));
                let all = MergedInvocations::all_seen_in_different_scopes(
                    &bases.iter().collect::<Vec<_>>(),
                    &states.iter().collect::<Vec<_>>(),
                );
                assert_eq!(merged.seen_in_different_scopes, all);
                assert_eq!(merged.exit_codes, expected.exit_codes);
                assert_eq!(merged.state_is_reachable, expected.state_is_reachable);
            }
        }
    }

    #[test]
    fn a_merge_goes_on_only_from_the_states_it_has() {
        let states: Vec<InternalState> = (0..20)
            .map(|id| set_exit_code(Id(id), &new_internal_state()))
            .collect();
        let inputs: Vec<&InternalState> = states.iter().collect();
        let ids = |s: &InternalState| s.s_exit_codes.clone().unwrap_or_default();
        let mut merges = InputMerges::default();
        let new = |merges: &InputMerges, node: Node, inputs: &[&InternalState]| {
            merges
                .last(node, inputs)
                .map(|(_, new)| new.into_iter().map(ids).collect::<Vec<_>>())
        };
        merges.record(1, &inputs[5..10], &states[0]);
        assert_eq!(new(&merges, 1, &inputs[5..10]), None, "few states");

        merges.record(1, &inputs[5..15], &states[0]);
        assert_eq!(new(&merges, 1, &inputs[5..15]), Some(vec![]));
        assert_eq!(
            new(&merges, 1, &inputs[4..16]),
            Some(vec![ids(&states[4]), ids(&states[15])])
        );
        assert_eq!(new(&merges, 2, &inputs[5..15]), None, "another node");
        assert_eq!(new(&merges, 1, &inputs[5..14]), None, "one state gone");
        let equal = set_exit_code(Id(7), &new_internal_state());
        let mut other = inputs[5..16].to_vec();
        other[2] = &equal;
        assert_eq!(new(&merges, 1, &other), None, "one state replaced");
    }

    #[test]
    fn merged_inputs_equal_the_merge_from_the_start() {
        let mut seed: u64 = 11;
        let mut next = |bound: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from((seed >> 33) % bound).unwrap_or(0)
        };
        let cfg = CFGraph::mk_graph(Vec::new(), Vec::new());
        for _ in 0..200 {
            let mut ctx = Ctx::new(&cfg, Dialect::Bash);
            let forked = ctx.version_state(insert_global(
                "x",
                unset_variable_state(),
                &new_internal_state(),
            ));
            let mut merges = InputMerges::default();
            let mut inputs: Vec<InternalState> = Vec::new();
            let changed = next(3);
            for id in 0..20 {
                let mut state = set_exit_code(Id(id), &forked);
                if next(3) < changed {
                    let name = ["x", "y", "z"][next(3)];
                    state = insert_global(name, unknown_variable_state(), &state);
                } else {
                    // As after a subshell.
                    state.version = forked.version;
                }
                if inputs.is_empty() || next(8) > 0 {
                    inputs.insert(next(inputs.len() as u64 + 1), state);
                } else {
                    let i = next(inputs.len() as u64);
                    inputs[i] = state;
                }
                let got = ctx.merge_inputs(&mut merges, 1, &inputs.iter().collect::<Vec<_>>());
                let expected = ctx.merge_states_nonempty(&inputs);
                assert!(state_is_slow_equal(&got, &expected));
                assert_eq!(got.s_exit_codes, expected.s_exit_codes);
            }
        }
    }

    #[test]
    fn an_internal_error_is_recorded_and_the_first_one_kept() {
        let out = parse_script("t.sh", "echo hi\n");
        let root = out.root.expect("parse produced a root");
        let params = CFGParameters::default();
        let cfg = build_graph_as(params, Dialect::Bash, &root).expect("the graph builds");
        let mut ctx = Ctx::new(&cfg.cf_graph, Dialect::Bash);
        let mut reachable = new_internal_state();
        reachable.s_is_reachable = Some(true);
        ctx.do_merge(&reachable, &unreachable_state());
        ctx.merge_states_nonempty(&[]);
        assert_eq!(
            ctx.internal_error,
            Some(InternalError(
                "Unexpected merge of reachable and unreachable state"
            ))
        );
        let mut fresh = Ctx::new(&cfg.cf_graph, Dialect::Bash);
        fresh.merge_states_nonempty(&[]);
        assert_eq!(
            fresh.internal_error,
            Some(InternalError("Null node states"))
        );
    }

    fn analyze(src: &str) -> (CFGAnalysis, Token) {
        let out = parse_script("test.sh", src);
        let root = out.root.expect("parse produced a root");
        let params = CFGParameters::default();
        let a =
            analyze_control_flow(params, Dialect::DEFAULT, &root).expect("the analysis succeeds");
        (a, root)
    }

    fn outgoing(src: &str) -> ProgramState {
        let (a, root) = analyze(src);
        a.get_outgoing_state(root.id)
            .expect("root has an outgoing state")
    }

    fn collect<'a>(t: &'a Token, out: &mut Vec<&'a Token>) {
        out.push(t);
        for c in t.children() {
            collect(c, out);
        }
    }

    /// Find the id of the first assignment to `var`.
    fn assignment_id(root: &Token, var: &str) -> Id {
        let mut all = Vec::new();
        collect(root, &mut all);
        for t in all {
            if let InnerToken::T_Assignment { var: v, .. } = &*t.inner
                && v == var
            {
                return t.id;
            }
        }
        panic!("no assignment to {var}");
    }

    /// Find ids of simple commands whose first literal word is `name`.
    fn command_ids(root: &Token, name: &str) -> Vec<Id> {
        let mut all = Vec::new();
        collect(root, &mut all);
        let mut out = Vec::new();
        for t in all {
            if let InnerToken::T_SimpleCommand { words, .. } = &*t.inner
                && let Some(w) = words.first()
                && crate::script::literals::get_literal_string(w).as_deref() == Some(name)
            {
                out.push(t.id);
            }
        }
        out
    }

    #[test]
    fn clean_literal_assignment() {
        let st = outgoing("x=hello\n");
        assert_eq!(st.space_status("x"), Some(SpaceStatus::SpaceStatusClean));
        assert_eq!(
            st.numerical_status("x"),
            Some(NumericalStatus::NumericalStatusUnknown)
        );
    }

    #[test]
    fn integer_literal_assignment() {
        let st = outgoing("x=1\n");
        assert_eq!(st.space_status("x"), Some(SpaceStatus::SpaceStatusClean));
        assert_eq!(
            st.numerical_status("x"),
            Some(NumericalStatus::NumericalStatusDefinitely)
        );
        assert_eq!(st.variable_may_be_assigned_integer("x"), Some(true));
    }

    #[test]
    fn dirty_literal_assignment() {
        let st = outgoing("x='a b'\n");
        assert_eq!(st.space_status("x"), Some(SpaceStatus::SpaceStatusDirty));
        assert_eq!(st.variable_may_be_assigned_integer("x"), Some(false));
    }

    #[test]
    fn concatenation_space_status() {
        // "$x/literal" — x is dirty (unknown) so the whole is dirty.
        let st = outgoing("x=$1\ny=\"$x/foo\"\n");
        assert_eq!(st.space_status("y"), Some(SpaceStatus::SpaceStatusDirty));
    }

    #[test]
    fn unset_variable_becomes_empty() {
        let st = outgoing("x=1\nunset x\n");
        // undefineVariable resets to unsetVariableState (empty value).
        assert_eq!(st.space_status("x"), Some(SpaceStatus::SpaceStatusEmpty));
    }

    #[test]
    fn declare_integer_property() {
        let st = outgoing("declare -i x=5\n");
        assert_eq!(st.variable_may_be_declared_integer("x"), Some(true));
    }

    #[test]
    fn plain_assignment_not_declared_integer() {
        let st = outgoing("x=5\n");
        assert_eq!(st.variable_may_be_declared_integer("x"), Some(false));
    }

    #[test]
    fn function_global_side_effect() {
        // Calling f must propagate its global assignment to the caller.
        let st = outgoing("f() { g=5; }\nf\n");
        assert_eq!(
            st.numerical_status("g"),
            Some(NumericalStatus::NumericalStatusDefinitely)
        );
    }

    #[test]
    fn local_does_not_leak() {
        // A local variable in a function must not appear in the caller's scope.
        let st = outgoing("f() { local secret=1; }\nf\n");
        assert!(st.variable_value("secret").is_none());
    }

    #[test]
    fn environment_variable_abstraction() {
        // Unwritten environment variables live in the stack, not node states,
        // so they are not listed in variablesInScope. But reading one flows its
        // abstraction: UID is spaceless (clean) in the environment, so `y=$UID`
        // yields a clean y, whereas an unknown var ($1) yields a dirty one.
        let st = outgoing("y=$UID\nz=$1\n");
        assert_eq!(st.space_status("y"), Some(SpaceStatus::SpaceStatusClean));
        assert_eq!(st.space_status("z"), Some(SpaceStatus::SpaceStatusDirty));
    }

    #[test]
    fn unreachable_after_exit() {
        let (a, root) = analyze("exit\nx=1\n");
        let id = assignment_id(&root, "x");
        let incoming = a.get_incoming_state(id).expect("has incoming state");
        assert!(!incoming.state_is_reachable());
    }

    #[test]
    fn reachable_normal_flow() {
        let (a, root) = analyze("x=1\n");
        let id = assignment_id(&root, "x");
        let incoming = a.get_incoming_state(id).expect("has incoming state");
        assert!(incoming.state_is_reachable());
    }

    #[test]
    fn post_domination_sequential() {
        // In `echo a; echo b`, the second command post-dominates the first.
        let (a, root) = analyze("echo a\necho b\n");
        let as_ = command_ids(&root, "echo");
        assert_eq!(as_.len(), 2);
        let (first, second) = (as_[0], as_[1]);
        assert!(a.does_post_dominate(second, first));
        // ... but the first does not post-dominate the second.
        assert!(!a.does_post_dominate(first, second));
    }

    #[test]
    fn post_domination_conditional() {
        // The body of an `if` does not post-dominate the condition.
        let (a, root) = analyze("if true\nthen\n  echo cond\nfi\necho after\n");
        let cond = command_ids(&root, "echo")[0];
        let after = command_ids(&root, "echo")[1];
        // `after` runs unconditionally after the conditional body.
        assert!(a.does_post_dominate(after, cond));
        assert!(!a.does_post_dominate(cond, after));
    }

    #[test]
    fn merge_of_branches() {
        // x is 1 on one branch, "a b" on the other -> dirty.
        let st = outgoing("if true; then x=1; else x='a b'; fi\n");
        assert_eq!(st.space_status("x"), Some(SpaceStatus::SpaceStatusDirty));
        // numeric: Definitely merged with Unknown -> Maybe (>= Maybe).
        assert_eq!(st.variable_may_be_assigned_integer("x"), Some(true));
    }

    /// Every answer `ProgramState` gives, for the names in `names`.
    fn answers(st: &ProgramState, names: &[&str]) -> String {
        use std::fmt::Write as _;
        let mut out = format!(
            "reachable={} exit={:?} scope={:?}\n",
            st.state_is_reachable(),
            st.exit_codes(),
            st.variables_in_scope()
        );
        for n in names {
            writeln!(
                out,
                "{n}: {:?} {:?} {:?} {:?} {:?} {:?}",
                st.variable_value(n),
                st.space_status(n),
                st.numerical_status(n),
                st.variable_properties(n),
                st.variable_may_be_declared_integer(n),
                st.variable_may_be_assigned_integer(n),
            )
            .unwrap();
        }
        out
    }

    #[test]
    fn layered_patch_answers_like_the_patched_state() {
        let names = ["a", "b", "c", "d", "e", "missing"];
        let val = |s: &str| VariableState {
            variable_value: literal_to_variable_value(s),
            ..unset_variable_state()
        };
        let int_props = {
            let mut p = BTreeSet::new();
            p.insert(CFVariableProp::CFVPInteger);
            let mut ps = BTreeSet::new();
            ps.insert(p);
            ps
        };
        let mut deps = BTreeSet::new();
        deps.insert(StateDependency::DepState(
            Scope::GlobalScope,
            "a".into(),
            val("1"),
        ));
        deps.insert(StateDependency::DepState(
            Scope::GlobalScope,
            "b".into(),
            val("x y"),
        ));
        deps.insert(StateDependency::DepState(
            Scope::LocalScope,
            "c".into(),
            val(""),
        ));
        deps.insert(StateDependency::DepProperties(
            Scope::PrefixScope,
            "d".into(),
            int_props,
        ));
        deps.insert(StateDependency::DepExitCodes(OrdSet::unit(Id(7))));
        let base = deps_to_state(&deps.into_iter().map(Rc::new).collect());

        let diff = insert_global("a", val("a b"), &new_internal_state());
        let diff = insert_local("b", val("2"), &diff);
        let diff = insert_global("e", val("3"), &diff);
        let diff = insert_prefix("c", val("*"), &diff);
        let unreachable_diff = unreachable_state();
        let exits_diff = set_exit_code(Id(9), &insert_global("a", val("4"), &diff));

        for (b, d) in [
            (&base, &diff),
            (&base, &unreachable_diff),
            (&base, &exits_diff),
            (&base, &new_internal_state()),
            (&new_internal_state(), &diff),
            (&diff, &base),
        ] {
            assert_eq!(
                answers(&patched_to_external(&Rc::default(), b, d), &names),
                answers(
                    &internal_to_external(&Rc::default(), &patch_state(b, d)),
                    &names
                ),
            );
        }
    }
}
