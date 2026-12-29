//! The checks to run, and the run over the script (`ShellCheck.AnalyzerLib.Checker`).
//!
//! In Haskell a check is `Parameters -> Token -> Writer [TokenComment] ()`, and a
//! `Checker { perScript, perToken }` joins them. Here a [`Checker`] holds the checks that
//! run once on the root and the checks that run on every node, before the node's
//! children. Each check pushes its findings into an output vector.
use crate::checks::arithmetic::appended_number::check_plus_equals_number;
use crate::checks::arithmetic::assignment_to_a_value::check_assigned_operand;
use crate::checks::arithmetic::bad_octal::check_arithmetic_bad_octal;
use crate::checks::arithmetic::change_in_a_redirection::check_modified_arithmetic_in_redirection;
use crate::checks::arithmetic::division_before_multiplication::check_div_before_mult;
use crate::checks::arithmetic::dollar_brackets::check_dollar_brackets;
use crate::checks::arithmetic::dollar_on_a_variable::check_arithmetic_deref;
use crate::checks::arithmetic::expression_in_an_index::check_unnecessary_arithmetic_expansion_index;
use crate::checks::arithmetic::index_in_an_index::check_index_in_an_index;
use crate::checks::arithmetic::outside_an_expression::check_arithmetic_op_command;
use crate::checks::arithmetic::outside_an_expression::check_wrong_arithmetic_assignment;
use crate::checks::arithmetic::unnecessary_parentheses::check_unnecessary_parens;
use crate::checks::commands;
use crate::checks::commands::cd::check_cd_and_back;
use crate::checks::commands::cd::check_unchecked_cd_pushd_popd;
use crate::checks::commands::cp_mv_ln::check_cp_legacy_r;
use crate::checks::commands::echo::check_uuoe_var;
use crate::checks::commands::exec::check_spurious_exec;
use crate::checks::commands::find::check_find_exec;
use crate::checks::commands::glob_as_an_option::check_glob_as_command;
use crate::checks::commands::glob_as_an_option::check_globs_as_options;
use crate::checks::commands::not_a_command::check_command_with_trailing_symbol;
use crate::checks::commands::not_a_command::check_equals_in_command;
use crate::checks::commands::not_a_command::check_flag_as_command;
use crate::checks::commands::not_a_command::check_lonely_dot_dash;
use crate::checks::commands::read::check_read_without_r;
use crate::checks::commands::runs_the_output::check_spurious_expansion;
use crate::checks::commands::ssh::check_ssh_here_doc;
use crate::checks::commands::trap::check_cleanup_traps;
use crate::checks::commands::unreachable::check_command_is_unreachable;
use crate::checks::conditions::always_the_same::check_constant_ifs;
use crate::checks::conditions::always_the_same::check_constant_nullary;
use crate::checks::conditions::always_the_same::check_literal_breaking_test;
use crate::checks::conditions::and_or_as_if_else::check_shorthand_if;
use crate::checks::conditions::contradiction::check_and_eq;
use crate::checks::conditions::contradiction::check_or_neq;
use crate::checks::conditions::empty_test::check_empty_condition;
use crate::checks::conditions::exit_status_compared::check_return_against_zero;
use crate::checks::conditions::globs_and_regexes::check_case_against_glob;
use crate::checks::conditions::globs_and_regexes::check_char_range_glob;
use crate::checks::conditions::globs_and_regexes::check_comparison_against_glob;
use crate::checks::conditions::globs_and_regexes::check_globbed_regex;
use crate::checks::conditions::globs_and_regexes::check_quoted_cond_regex;
use crate::checks::conditions::leading_x::check_comparison_with_leading_x;
use crate::checks::conditions::missing_brackets::check_second_arg_is_comparison;
use crate::checks::conditions::missing_brackets::check_subshell_as_test;
use crate::checks::conditions::missing_brackets::check_trailing_bracket;
use crate::checks::conditions::negation_in_a_bats_test::check_bats_test_does_not_use_negation;
use crate::checks::conditions::negation_that_does_nothing::check_useless_bang;
use crate::checks::conditions::operator_for_other_brackets::check_conditional_and_ors;
use crate::checks::conditions::operator_for_other_brackets::check_double_bracket_operators;
use crate::checks::conditions::operator_for_other_brackets::check_single_bracket_operators;
use crate::checks::conditions::redirect_instead_of_comparison::check_test_redirects;
use crate::checks::conditions::several_words_for_one::check_test_argument_splitting;
use crate::checks::conditions::test_in_a_subshell::check_subshelled_tests;
use crate::checks::conditions::test_joined_as_a_command::check_bad_test_and_or;
use crate::checks::conditions::unary_a::check_unary_test_a;
use crate::checks::conditions::unknown_operator::check_valid_cond_ops;
use crate::checks::conditions::unreachable_case::check_unmatchable_cases;
use crate::checks::conditions::wrong_kind_of_comparison::check_number_comparisons;
use crate::checks::finding::Out;
use crate::checks::functions::arguments_never_passed::check_unpassed_in_functions;
use crate::checks::functions::calls_itself::check_blatant_recursion;
use crate::checks::functions::definition_syntax::check_function_declarations;
use crate::checks::functions::used_before_definition::check_alias_used_in_same_parsing_unit;
use crate::checks::functions::used_before_definition::check_use_before_definition;
use crate::checks::functions::used_by_another_command::check_functions_used_externally;
use crate::checks::loops::break_outside_a_loop::check_loop_keyword_scope;
use crate::checks::loops::glob_in_a_variable::check_for_loop_glob_variables;
use crate::checks::loops::input_eaten_by_a_command::check_while_read_pitfalls;
use crate::checks::loops::one_quoted_item::check_for_in_quoted;
use crate::checks::loops::over_lines_of_output::check_for_in_cat;
use crate::checks::loops::over_ls_or_find::check_for_in_ls;
use crate::checks::loops::reused_variable::check_loop_variable_reassignment;
use crate::checks::pipes::assignment_in_a_pipe::check_piped_assignment;
use crate::checks::pipes::grep_as_a_condition::check_should_use_grep_q;
use crate::checks::pipes::read_and_written_file::check_redirect_to_same;
use crate::checks::pipes::redirection_in_a_substitution::check_expansion_with_redirection;
use crate::checks::pipes::redirection_order::check_stderr_redirect;
use crate::checks::pipes::redirection_to_a_number_or_command::check_redirection_to_command;
use crate::checks::pipes::redirection_to_a_number_or_command::check_redirection_to_number;
use crate::checks::pipes::redirection_without_a_command::check_redirected_nowhere;
use crate::checks::pipes::repeated_append::check_multiple_appends;
use crate::checks::pipes::replaceable_pipeline::check_echo_wc;
use crate::checks::pipes::replaceable_pipeline::check_pipe_pitfalls;
use crate::checks::pipes::unread_input::check_pipe_to_nowhere;
use crate::checks::portability;
use crate::checks::portability::interpreter_path::check_interpreter_path;
use crate::checks::portability::missing_in_the_shell::check_unsupported;
use crate::checks::portability::shebang::check_shebang;
use crate::checks::portability::shebang::check_shebang_parameters;
use crate::checks::quoting::array_joined_to_text::check_array_as_string;
use crate::checks::quoting::array_joined_to_text::check_concatenated_dollar_at;
use crate::checks::quoting::backticks::check_backticks;
use crate::checks::quoting::dollar_before_a_quote::check_dollar_quote_paren;
use crate::checks::quoting::dollar_before_a_quote::check_translated_string_variable;
use crate::checks::quoting::expansion_in_single_quotes::check_single_quoted_variables;
use crate::checks::quoting::quotes_inside_a_value::check_quotes_in_literals;
use crate::checks::quoting::tilde_in_quotes::check_tilde_in_quotes;
use crate::checks::quoting::unquoted_between_quotes::check_inexplicably_unquoted;
use crate::checks::quoting::unquoted_command_output::check_unquoted_expansions;
use crate::checks::quoting::unquoted_in_a_test::check_unquoted_n;
use crate::checks::quoting::unquoted_in_an_array::check_splitting_in_arrays;
use crate::checks::quoting::unquoted_list_of_arguments::check_dollar_star;
use crate::checks::quoting::unquoted_list_of_arguments::check_unquoted_dollar_at;
use crate::checks::quoting::unquoted_pattern_in_an_expansion::check_unquoted_parameter_expansion_pattern;
use crate::checks::quoting::unquoted_variable::check_spacefulness_cfg;
use crate::checks::variables::array_value_as_an_index::check_array_value_used_as_index;
use crate::checks::variables::array_without_an_index::check_array_without_index;
use crate::checks::variables::assigned_a_command_name::check_assign_ate_command;
use crate::checks::variables::assigned_before_the_command::check_prefix_assignment_reference;
use crate::checks::variables::assigned_in_a_subshell::check_subshell_assignment;
use crate::checks::variables::assigned_to_itself::check_assign_to_self;
use crate::checks::variables::commas_in_an_array::check_commarrays;
use crate::checks::variables::escapes_in_the_prompt::check_ps1_assignments;
use crate::checks::variables::indices_in_an_array::check_array_assignment_indices;
use crate::checks::variables::overwritten_exit_status::check_overwritten_exit_code;
use crate::checks::variables::overwritten_path::check_overriding_path;
use crate::checks::variables::suspicious_ifs::check_suspicious_ifs;
use crate::checks::variables::text_after_a_name::check_text_after_a_name;
use crate::checks::variables::tilde_in_path::check_tilde_in_path;
use crate::checks::variables::unassigned::check_unassigned_references;
use crate::checks::variables::unused::check_unused_assignments;
use crate::checks::variables::wrong_expansion::check_bad_parameter_substitution;
use crate::facts::context::Parameters;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::dialect::Dialect;

/// A check function, as the `treeChecks` and `nodeChecks` lists hold them.
type CheckPtr = fn(&Parameters, &crate::script::tree::Token, &mut Out);

/// `treeChecks`, less `checkUncheckedCdPushdPopd`, which `checker` runs as a
/// node check. The list also holds the node checks
/// `checkPrefixAssignmentReference` and `checkSubshelledTests`, which each
/// walk the tree once with the open tokens on a stack.
const TREE_CHECKS: &[CheckPtr] = &[
    check_subshell_assignment,
    check_quotes_in_literals,
    check_shebang_parameters,
    check_functions_used_externally,
    check_unused_assignments,
    check_unpassed_in_functions,
    check_array_without_index,
    check_shebang,
    check_interpreter_path,
    check_cleanup_traps,
    check_unassigned_references,
    check_use_before_definition,
    check_alias_used_in_same_parsing_unit,
    check_array_value_used_as_index,
    check_prefix_assignment_reference,
    check_subshelled_tests,
];

/// Keep upstream check order while declaring the node kinds each check reads.
/// `_` retains generic dispatch for checks whose helpers accept several kinds.
macro_rules! node_checks {
    ($($check:path => $kind:pat),* $(,)?) => {
        fn register_node_checks(c: &mut Checker) {
            use crate::script::tree::InnerToken::*;
            $(c.node_for(|kind| matches!(kind, $kind), $check);)*
        }

        #[cfg(test)]
        const NODE_CHECKS: &[CheckPtr] = &[$($check),*];
    };
}

node_checks! {
    check_pipe_pitfalls => T_Pipeline { .. },
    check_for_in_quoted => T_ForIn { .. },
    check_for_in_ls => T_ForIn { .. },
    check_shorthand_if => T_OrIf { .. },
    check_dollar_star => T_NormalWord(..),
    check_unquoted_dollar_at => T_NormalWord(..),
    check_stderr_redirect => T_Redirecting { .. },
    check_unquoted_n => TC_Unary { .. },
    check_number_comparisons => TC_Binary { .. },
    check_single_bracket_operators => TC_Binary { .. },
    check_double_bracket_operators => TC_Binary { .. },
    check_literal_breaking_test => _,
    check_constant_nullary => TC_Nullary { .. },
    check_div_before_mult => TA_Binary { .. },
    check_arithmetic_deref => TA_Expansion(..),
    check_arithmetic_bad_octal => TA_Expansion(..),
    check_comparison_against_glob => TC_Binary { .. },
    check_case_against_glob => T_CaseExpression { .. },
    check_commarrays => T_Array(..),
    check_or_neq => T_OrIf { .. } | TC_Or { .. } | TA_Binary { .. },
    check_and_eq => T_AndIf { .. } | TC_And { .. } | TA_Binary { .. },
    check_echo_wc => T_Pipeline { .. },
    check_constant_ifs => TC_Binary { .. },
    check_piped_assignment => T_Pipeline { .. },
    check_assign_ate_command => T_SimpleCommand { .. },
    check_uuoe_var => T_Backticked(..) | T_DollarExpansion(..),
    check_quoted_cond_regex => TC_Binary { .. },
    check_for_in_cat => T_ForIn { .. },
    check_find_exec => _,
    check_valid_cond_ops => TC_Binary { .. } | TC_Unary { .. },
    check_globbed_regex => TC_Binary { .. },
    check_test_redirects => T_Redirecting { .. },
    check_bad_parameter_substitution => T_DollarBraced { .. },
    check_text_after_a_name => T_DollarBraced { .. },
    check_assigned_operand => TA_Assignment { .. },
    check_index_in_an_index => T_DollarArithmetic(..) | T_Arithmetic(..) | T_DollarBracket(..) | T_ForArithmetic { .. } | TC_Binary { .. },
    check_array_assignment_indices => T_Assignment { .. },
    check_ps1_assignments => T_Assignment { .. },
    check_backticks => T_Backticked(..),
    check_inexplicably_unquoted => T_NormalWord(..),
    check_tilde_in_quotes => T_NormalWord(..),
    check_lonely_dot_dash => T_Redirecting { .. },
    check_spurious_exec => _,
    check_spurious_expansion => T_SimpleCommand { .. },
    check_dollar_brackets => T_DollarBracket(..),
    check_ssh_here_doc => T_Redirecting { .. },
    check_globs_as_options => T_SimpleCommand { .. },
    check_while_read_pitfalls => T_WhileExpression { .. },
    check_arithmetic_op_command => T_SimpleCommand { .. },
    check_char_range_glob => T_Glob(..),
    check_unquoted_expansions => T_DollarExpansion(..) | T_Backticked(..) | T_DollarBraceCommandExpansion { .. },
    check_single_quoted_variables => T_SingleQuoted(..),
    check_redirect_to_same => T_Pipeline { .. },
    check_loop_keyword_scope => _,
    check_cd_and_back => _,
    check_wrong_arithmetic_assignment => T_SimpleCommand { .. },
    check_conditional_and_ors => TC_And { .. } | TC_Or { .. },
    check_function_declarations => T_Function { .. },
    check_overriding_path => T_SimpleCommand { .. },
    check_array_as_string => T_Assignment { .. },
    check_unsupported => _,
    check_multiple_appends => _,
    check_suspicious_ifs => T_Assignment { .. },
    check_should_use_grep_q => TC_Nullary { .. } | TC_Unary { .. },
    check_test_argument_splitting => _,
    check_concatenated_dollar_at => T_NormalWord(..),
    check_tilde_in_path => T_Assignment { .. },
    check_read_without_r => T_SimpleCommand { .. },
    check_cp_legacy_r => T_SimpleCommand { .. },
    check_loop_variable_reassignment => T_ForIn { .. } | T_ForArithmetic { .. },
    check_trailing_bracket => T_SimpleCommand { .. },
    check_return_against_zero => TC_Binary { .. } | TA_Binary { .. } | TA_Unary { .. } | TA_Sequence(..),
    check_redirected_nowhere => T_Pipeline { .. },
    check_unmatchable_cases => T_CaseExpression { .. },
    check_subshell_as_test => T_Subshell(..),
    check_splitting_in_arrays => T_Array(..),
    check_redirection_to_number => T_IoFile { .. },
    check_glob_as_command => T_SimpleCommand { .. },
    check_flag_as_command => T_SimpleCommand { .. },
    check_empty_condition => TC_Empty { .. },
    check_pipe_to_nowhere => _,
    check_for_loop_glob_variables => T_ForIn { .. },
    check_redirection_to_command => T_IoFile { .. },
    check_dollar_quote_paren => T_DollarDoubleQuoted(..),
    check_useless_bang => _,
    check_translated_string_variable => T_DollarDoubleQuoted(..),
    check_modified_arithmetic_in_redirection => T_Redirecting { .. },
    check_blatant_recursion => T_Function { .. },
    check_bad_test_and_or => T_Pipeline { .. } | T_Backgrounded(..),
    check_assign_to_self => T_SimpleCommand { .. },
    check_equals_in_command => T_SimpleCommand { .. },
    check_second_arg_is_comparison => T_SimpleCommand { .. },
    check_comparison_with_leading_x => TC_Binary { .. } | T_SimpleCommand { .. },
    check_command_with_trailing_symbol => T_SimpleCommand { .. },
    check_unquoted_parameter_expansion_pattern => T_DollarBraced { .. },
    check_bats_test_does_not_use_negation => T_BatsTest { .. },
    check_command_is_unreachable => _,
    check_spacefulness_cfg => _,
    check_overwritten_exit_code => T_DollarBraced { .. },
    check_unnecessary_arithmetic_expansion_index => T_Assignment { .. },
    check_unnecessary_parens => _,
    check_plus_equals_number => T_Assignment { .. },
    check_expansion_with_redirection => T_DollarExpansion(..) | T_Backticked(..) | T_DollarBraceCommandExpansion { .. },
    check_unary_test_a => _,
}

/// Assemble the Analytics checks (and the command / dialect checkers) into one
/// `Checker`, mirroring `ShellCheck.Analyzer.analyzeScript`.
pub fn checker() -> Checker {
    let mut c = Checker::new();
    for &check in TREE_CHECKS {
        c.tree(check);
    }
    c.node(check_unchecked_cd_pushd_popd);
    register_node_checks(&mut c);
    commands::register(&mut c);
    portability::register(&mut c);
    c
}

/// Run every check over a parsed script.
#[must_use]
pub fn analyze(params: &Parameters) -> Out {
    analyze_with(params, &[])
}

/// Run every check, plus the optional ones named in `optional`.
///
/// `mkChecker`'s `optionals`: `"all"` turns on every one, and any other name is
/// looked up and silently dropped when unknown, as its `mapMaybe` does.
#[cfg_attr(test, allow(clippy::missing_panics_doc))] // Test-only differential assertion.
#[must_use]
pub fn analyze_with(params: &Parameters, optional: &[String]) -> Out {
    let mut c = checker();
    let all = optional.iter().any(|n| n == "all");
    for check in crate::optional_checks() {
        if all || optional.iter().any(|n| n == check.name) {
            check.register(&mut c);
        }
    }
    let result = run_checker(params, &c);
    #[cfg(test)]
    {
        // Compare with the original all-checks-on-all-nodes dispatcher for
        // every existing analytics test, including optional checks.
        let mut reference = Checker::new();
        for &check in TREE_CHECKS {
            reference.tree(check);
        }
        reference.node(check_unchecked_cd_pushd_popd);
        for &check in NODE_CHECKS {
            reference.node(check);
        }
        commands::register(&mut reference);
        portability::register(&mut reference);
        for check in crate::optional_checks() {
            if all || optional.iter().any(|n| n == check.name) {
                check.register(&mut reference);
            }
        }
        assert_eq!(
            result,
            run_checker(params, &reference),
            "node-kind dispatch changed diagnostics"
        );
    }
    result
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

    /// Whether this check is for scripts in this shell. Asked once per script.
    fn is_for(&self, _dialect: Dialect) -> bool {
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

    fn is_for(&self, dialect: Dialect) -> bool {
        self.check.is_for(dialect)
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
    let is_for_this_shell = |c: &&CheckFn| c.is_for(params.dialect);
    for c in checker.tree_checks.iter().filter(is_for_this_shell) {
        c.run(params, &params.root, &mut out);
    }
    let node_checks: Vec<_> = checker
        .node_checks
        .iter()
        .filter(is_for_this_shell)
        .collect();
    if !node_checks.is_empty() {
        let mut dispatch = crate::idhash::IdMap::default();
        params.root.visit_preorder(&mut |t| {
            let checks = dispatch
                .entry(std::mem::discriminant(&*t.inner))
                .or_insert_with(|| {
                    let checks = node_checks.iter().copied();
                    checks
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

/// `ForShell shells f`: runs `f` only when the script is for one of `shells`.
pub(crate) struct ForShell {
    shells: fn(Dialect) -> bool,
    f: fn(&Parameters, &Token, &mut Out),
}

impl ForShell {
    pub(crate) fn new(shells: fn(Dialect) -> bool, f: fn(&Parameters, &Token, &mut Out)) -> Self {
        Self { shells, f }
    }
}

impl Check for ForShell {
    fn is_for(&self, dialect: Dialect) -> bool {
        (self.shells)(dialect)
    }

    fn run(&self, params: &Parameters, t: &Token, out: &mut Out) {
        (self.f)(params, t, out);
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::Checker;
    use super::run_checker;
    use crate::test_support::params_for;

    fn optional_emits(name: &str, script: &str) -> bool {
        let Some(check) = crate::optional_checks()
            .iter()
            .find(|check| check.name == name)
        else {
            panic!("{name} is not an optional check");
        };
        let mut c = Checker::new();
        check.register(&mut c);
        !run_checker(&params_for(script), &c).is_empty()
    }

    #[test]
    fn prop_verifyOptionalExamples() {
        for check in crate::optional_checks() {
            if check.clarifies_parse_errors() {
                continue;
            }
            assert!(
                optional_emits(check.name, check.example),
                "{}: {}",
                check.name,
                check.example
            );
            assert!(
                !optional_emits(check.name, check.fix),
                "{}: {}",
                check.name,
                check.fix
            );
        }
    }

    #[test]
    fn filtered_and_generic_checks_keep_order_after_merge() {
        use crate::checks::finding::Out;
        use crate::checks::finding::info;
        use crate::checks::registry::Checker;
        use crate::checks::registry::run_checker;
        use crate::facts::context::Parameters;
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
}
