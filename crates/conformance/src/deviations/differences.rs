//! What the checks of the port give and ShellCheck does not, and the other way around.
//!
//! The port and ShellCheck read the same facts here. Each function names what the port knows more.

use rshellcheck_core::checks::conformance::arrays_by_order;
use rshellcheck_core::checks::conformance::brace_expansion_vars_where;
use rshellcheck_core::checks::conformance::check_array_assignment_indices;
use rshellcheck_core::checks::conformance::check_array_without_index;
use rshellcheck_core::checks::conformance::check_cleanup_traps;
use rshellcheck_core::checks::conformance::check_plus_equals_number;
use rshellcheck_core::checks::conformance::check_spacefulness_cfg;
use rshellcheck_core::checks::conformance::check_unchecked_cd_pushd_popd;
use rshellcheck_core::checks::conformance::closest_name;
use rshellcheck_core::checks::conformance::directory_changes_unless;
use rshellcheck_core::checks::conformance::has_range_with_an_expansion;
use rshellcheck_core::checks::conformance::indices_in_arrays_where;
use rshellcheck_core::checks::conformance::two_constants;
use rshellcheck_core::checks::conformance::unassigned_references_where;
use rshellcheck_core::checks::conformance::unused_assignments_except;
use rshellcheck_core::checks::conformance::variables_in_traps;
use rshellcheck_core::checks::finding::Out;
use rshellcheck_core::checks::finding::warn;
use rshellcheck_core::facts::command_effects::get_modified_variable_command;
use rshellcheck_core::facts::context::Parameters;
use rshellcheck_core::facts::context::make_parameters_as;
use rshellcheck_core::facts::misspelled_names::KnownNames;
use rshellcheck_core::facts::places::is_function_body;
use rshellcheck_core::facts::returned_status::ends_with;
use rshellcheck_core::facts::returned_status::is_followed_by_status_passthrough;
use rshellcheck_core::facts::variables::ALL_HIDDEN;
use rshellcheck_core::facts::variables::DataSource;
use rshellcheck_core::facts::variables::DataType;
use rshellcheck_core::facts::variables::Hidden;
use rshellcheck_core::facts::variables::StackData;
use rshellcheck_core::interface::ExtendedAnalysisMode;
use rshellcheck_core::interface::PositionedComment;
use rshellcheck_core::report::places::findings_of;
use rshellcheck_core::script::literals::get_literal_string;
use rshellcheck_core::script::tree::InnerToken;
use rshellcheck_core::script::tree::Token;
use std::collections::HashSet;

/// Where a check of the port and the one of ShellCheck that it follows differ.
pub(super) struct Difference {
    /// What only ShellCheck gives.
    pub(super) withheld: Vec<PositionedComment>,
    /// What only the port gives.
    pub(super) added: Vec<PositionedComment>,
}

impl Difference {
    fn between(
        params: &Parameters,
        own: impl FnOnce(&mut Out),
        upstream: impl FnOnce(&mut Out),
    ) -> Self {
        let (own, upstream) = (findings_of(params, own), findings_of(params, upstream));
        let without = |all: &[PositionedComment], others: &[PositionedComment]| {
            all.iter()
                .filter(|finding| !others.contains(finding))
                .cloned()
                .collect()
        };
        Self {
            withheld: without(&upstream, &own),
            added: without(&own, &upstream),
        }
    }
}

/// The SC9002 warnings the port reports for signal-only cleanup traps.
pub(super) fn cleanup_trap_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        check_cleanup_traps(params, &params.root, out);
    })
}

/// The SC2034, SC2153 and SC2154 that the port withholds because `/etc/rc.common` of `OpenWrt` reads or
/// sets the variable.
pub(super) fn withheld_rc_common_warnings(params: &Parameters) -> Vec<PositionedComment> {
    variables_without(
        params,
        Hidden {
            by_rc_common: false,
            ..ALL_HIDDEN
        },
    )
    .withheld
}

/// The SC2034, SC2153 and SC2154 that the port withholds because the shell has the variable itself, as
/// zsh has `funcstack`.
pub(super) fn withheld_warnings_on_variables_of_the_shell(
    params: &Parameters,
) -> Vec<PositionedComment> {
    variables_without(
        params,
        Hidden {
            by_the_shell: false,
            ..ALL_HIDDEN
        },
    )
    .withheld
}

/// SC2034, SC2153 and SC2154 where the script reads or sets the variable through its name, as
/// `eval "$1=x"` does. Where only a subshell does, the port gives them for the first other place.
pub(super) fn variables_by_name(params: &Parameters) -> Difference {
    variables_without(
        params,
        Hidden {
            by_name: false,
            ..ALL_HIDDEN
        },
    )
}

/// SC2153. The port looks for a typo, and ShellCheck counts the letters that differ.
pub(super) fn misspelled_names(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| unassigned_references_with(params, ALL_HIDDEN, KnownNames::meant_by, out),
        |out| unassigned_references_with(params, ALL_HIDDEN, closest_in_letters, out),
    )
}

/// `getBestMatch`: ShellCheck takes the closest name for the one that is meant.
fn closest_in_letters<'a>(names: &KnownNames<'a>, var: &str) -> Option<&'a str> {
    closest_name(var, &names.set)
}

fn unassigned_references_with<'a>(
    params: &'a Parameters,
    hidden: Hidden,
    meant_by: impl Fn(&KnownNames<'a>, &str) -> Option<&'a str>,
    out: &mut Out,
) {
    unassigned_references_where(params, &params.root, hidden, meant_by, out, false);
}

/// Where SC2034, SC2153 and SC2154 differ from those of a port that only knows of `hidden`.
fn variables_without(params: &Parameters, hidden: Hidden) -> Difference {
    Difference::between(
        params,
        |out| check_variables_with(params, ALL_HIDDEN, out),
        |out| check_variables_with(params, hidden, out),
    )
}

/// The warnings "always true" and "always false" that the port withholds because both constants are
/// the same value.
pub(super) fn withheld_equal_constant_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        params.root.visit_preorder(&mut |t| {
            let found = two_constants(params, t, true)
                .or_else(|| two_constants(params, t, false))
                .filter(|found| found.can_equal_both);
            out.extend(found.map(|found| found.warning));
        });
    })
}

/// SC2164 for a directory change whose status a function returns. The port follows the status, and
/// ShellCheck goes by the place of the command.
pub(super) fn returned_directory_changes(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| {
            params
                .root
                .visit_preorder(&mut |t| check_unchecked_cd_pushd_popd(params, t, out));
        },
        |out| {
            params.root.visit_preorder(&mut |t| {
                directory_changes_unless(is_last_command_by_place, params, t, out);
            });
        },
    )
}

/// SC2128, SC2178, SC2179 and SC2190. The port follows the data flow. ShellCheck goes by the order of
/// the lines, and for SC2190 by what any line of the script declares.
pub(super) fn arrays_by_flow(params: &Parameters) -> Difference {
    Difference::between(
        params,
        |out| {
            check_array_without_index(params, &params.root, out);
            params
                .root
                .visit_preorder(&mut |t| check_array_assignment_indices(params, t, out));
        },
        |out| {
            arrays_by_order(params, params.dialect.array_variables(), out);
            let associative = params.associative_arrays();
            params.root.visit_preorder(&mut |t| {
                indices_in_arrays_where(params, t, |name, _| associative.contains(name), out);
            });
        },
    )
}

/// The SC2034, SC2153 and SC2154 of a script, where the port knows of `hidden`. SC2153 is there as the
/// port gives it and as ShellCheck does, so what is compared is only what each knows.
fn check_variables_with(params: &Parameters, hidden: Hidden, out: &mut Out) {
    unused_assignments_except(params, &params.root, hidden, out);
    unassigned_references_with(params, hidden, KnownNames::meant_by, out);
    let mut by_letters = Out::new();
    unassigned_references_with(params, hidden, closest_in_letters, &mut by_letters);
    by_letters.retain(|finding| !out.contains(finding));
    out.extend(by_letters);
}

/// `isLastCommandInFunction`: whether the last command of a function in braces holds `t`, whatever
/// becomes of its status.
fn is_last_command_by_place(params: &Parameters, t: &Token) -> bool {
    let mut child = t;
    while let Some(parent) = params.parent(child) {
        if let InnerToken::T_BraceGroup(commands) = &*parent.inner
            && is_function_body(params, parent)
        {
            return ends_with(commands, child)
                || is_followed_by_status_passthrough(commands, child);
        }
        child = parent;
    }
    false
}

/// The SC2064 warnings the port withholds for trap actions whose plain variables its analysis judges
/// stable.
pub(super) fn withheld_trap_warnings(params: &Parameters) -> Vec<PositionedComment> {
    findings_of(params, |out| {
        variables_in_traps(params, true, out);
    })
}

/// The SC2051 and SC2175 of ShellCheck that the port withholds, for a `$` that is only text in one of
/// several elements, as in `{a,'$..2'}`. The shell takes no range for one of those.
pub(super) fn withheld_brace_expansion_warnings(p: &Parameters) -> Vec<PositionedComment> {
    findings_of(p, |out| {
        p.root.visit_preorder(&mut |t| {
            brace_expansion_vars_where(p, t, out, |list, element| {
                list.len() > 1 && !has_range_with_an_expansion(element)
            });
        });
    })
}

/// What the port gives where it knows more of the variables that a command sets or uses, as `x` in
/// `command read x`, `export 'x'` and `read "x[1]"`.
pub(super) fn variables_of_commands(params: &Parameters) -> Difference {
    let as_upstream = with_the_flow_of_upstream(params);
    let check = |params: &Parameters, out: &mut Out| {
        check_variables_with(params, ALL_HIDDEN, out);
        arrays_by_order(params, params.dialect.array_variables(), out);
    };
    let mut difference = Difference::between(
        params,
        |out| check(params, out),
        |out| check(&as_upstream, out),
    );
    // The value of such a variable, which upstream doesn't know then.
    let own = own_assignments(params);
    difference.added.extend(findings_of(params, |out| {
        params.root.visit_preorder(&mut |t| match &*t.inner {
            InnerToken::T_DollarBraced { op, .. } => {
                if get_literal_string(op).is_some_and(|name| own.contains(&name)) {
                    check_spacefulness_cfg(params, t, out);
                }
            }
            InnerToken::T_Assignment { .. } if command_of(params, t).is_some() => {
                check_plus_equals_number(params, t, out);
            }
            _ => {}
        });
    }));
    // Behind an option, as in `command -p $(a)`, upstream takes the name for an argument.
    difference.withheld.extend(findings_of(params, |out| {
        params.root.visit_preorder(&mut |t| {
            let InnerToken::T_SimpleCommand { words, .. } = &*t.inner else {
                return;
            };
            let texts: Vec<_> = words.iter().map(get_literal_string).collect();
            let is_prefix = |text: &Option<String>| {
                matches!(text.as_deref(), Some("builtin" | "command" | "-p" | "--"))
            };
            let name = texts.iter().take_while(|text| is_prefix(text)).count();
            let is_behind_an_option = name > 1
                && texts[name - 1]
                    .as_deref()
                    .is_some_and(|text| text.starts_with('-'));
            if let Some(InnerToken::T_NormalWord(parts)) = words.get(name).map(|word| &*word.inner)
                && is_behind_an_option
            {
                let is_output = |part: &&Token| {
                    matches!(
                        &*part.inner,
                        InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_)
                    )
                };
                for part in parts.iter().filter(is_output) {
                    warn(
                        out,
                        part.id(),
                        2046,
                        "Quote this to prevent word splitting.",
                    );
                }
            }
        });
    }));
    difference
}

/// The words of the command that has `word` as an argument.
fn command_of<'a>(params: &'a Parameters, word: &Token) -> Option<&'a [Token]> {
    match &*params.parent(word)?.inner {
        InnerToken::T_SimpleCommand { words, .. } => {
            let is_it = |other: &Token| other.id() == word.id();
            words.iter().any(is_it).then_some(&words[..])
        }
        _ => None,
    }
}

/// The variables whose assignment upstream doesn't see.
fn own_assignments(params: &Parameters) -> HashSet<String> {
    let flow = params.variable_flow.iter();
    flow.filter_map(|data| match data {
        StackData::Assignment(base, word, name, _) if !upstream_sets(base, word, name) => {
            Some(name.clone())
        }
        _ => None,
    })
    .collect()
}

/// The same script, with only the variables that upstream finds in the words of a command.
fn with_the_flow_of_upstream(params: &Parameters) -> Parameters {
    let mut other = make_parameters_as(
        params.root.clone(),
        params.token_positions.clone(),
        Some(params.dialect),
        None,
        Some(ExtendedAnalysisMode::None),
    );
    let mut flow = Vec::new();
    for data in &params.variable_flow {
        match data {
            StackData::Assignment(base, word, name, _) if !upstream_sets(base, word, name) => {}
            StackData::Reference(_, word, name)
                if command_of(params, word)
                    .is_some_and(|words| !upstream_exports(words, word, name)) => {}
            StackData::Assignment(base, word, name, value) => {
                // Of these, upstream takes only `declare` and `typeset` with `-a` for an array.
                let is_text =
                    matches!(name_of_command(base).as_deref(), Some("local" | "readonly"))
                        && !matches!(&*word.inner, InnerToken::T_Assignment { value, .. }
                    if matches!(&*value.inner, InnerToken::T_Array(_)));
                let value = match value {
                    DataType::DataArray(source) if is_text => DataType::DataString(source.clone()),
                    value => value.clone(),
                };
                flow.push(StackData::Assignment(
                    base.clone(),
                    word.clone(),
                    name.clone(),
                    value,
                ));
                // It doesn't know `read -d x`, and takes all words at the end for names.
                if name_of_command(base).as_deref() == Some("read") {
                    flow.extend(words_behind_a_delimiter(base).map(|(word, name)| {
                        let value = DataType::DataString(DataSource::SourceExternal);
                        StackData::Assignment(base.clone(), word, name, value)
                    }));
                }
            }
            data => flow.push(data.clone()),
        }
    }
    params.root.visit_preorder(&mut |t| {
        if let Some(command) = with_the_first_part_as_name(t)
            && let InnerToken::T_SimpleCommand { words, .. } = &*command.inner
        {
            let sets = get_modified_variable_command(params.dialect, &command, words);
            let sets = sets
                .into_iter()
                .filter(|(base, word, name, _)| upstream_sets(base, word, name));
            flow.extend(
                sets.map(|(base, word, name, value)| {
                    StackData::Assignment(base, word, name, value)
                }),
            );
        }
    });
    other.variable_flow = flow;
    other
}

/// The command as upstream sees it, which takes the letters before the first expansion or bracket for
/// its name: `read` in `read[ x`. `None` where they are the whole name.
fn with_the_first_part_as_name(t: &Token) -> Option<Token> {
    let InnerToken::T_SimpleCommand { assignments, words } = &*t.inner else {
        return None;
    };
    let InnerToken::T_NormalWord(parts) = &*words.first()?.inner else {
        return None;
    };
    let (first, behind) = parts.split_first()?;
    let is_name = matches!(&*first.inner, InnerToken::T_Literal(_)) && !behind.is_empty();
    is_name.then(|| {
        let mut words = words.clone();
        words[0] = Token::new(words[0].id(), InnerToken::T_NormalWord(vec![first.clone()]));
        let assignments = assignments.clone();
        Token::new(t.id(), InnerToken::T_SimpleCommand { assignments, words })
    })
}

/// The name of the command `base` behind each `builtin`, or none behind `command`.
fn name_of_command(base: &Token) -> Option<String> {
    let InnerToken::T_SimpleCommand { words, .. } = &*base.inner else {
        return None;
    };
    let mut names = words.iter().map(get_literal_string);
    names.find(|name| name.as_deref() != Some("builtin"))?
}

/// Whether `getModifiedVariableCommand` says that the word sets the variable `name`.
fn upstream_sets(base: &Token, word: &Token, name: &str) -> bool {
    let has_words =
        matches!(&*base.inner, InnerToken::T_SimpleCommand { words, .. } if !words.is_empty());
    if !has_words || matches!(&*word.inner, InnerToken::T_Assignment { .. }) {
        return !has_words || name_of_command(base).as_deref() != Some("command");
    }
    match name_of_command(base).as_deref() {
        Some("command" | "test") => false,
        Some("declare" | "typeset" | "local" | "export" | "readonly" | "read" | "getopts") => {
            word.id() == base.id() || get_literal_string(word).as_deref() == Some(name)
        }
        _ => true,
    }
}

/// Whether `getReferencedVariableCommand` says that a command with these words uses `name`.
fn upstream_exports(words: &[Token], word: &Token, name: &str) -> bool {
    let first = words.first().and_then(get_literal_string);
    let is_plain = match &*word.inner {
        InnerToken::T_Assignment { .. } => true,
        InnerToken::T_NormalWord(parts) => matches!(
            parts.as_slice(),
            [part] if matches!(&*part.inner, InnerToken::T_Literal(text) if text == name)
        ),
        _ => return true,
    };
    is_plain && !matches!(first.as_deref(), Some("builtin" | "command" | "test"))
}

/// The words at the end of a `read` with `-d`, each with its text.
fn words_behind_a_delimiter(base: &Token) -> impl Iterator<Item = (Token, String)> {
    let words = match &*base.inner {
        InnerToken::T_SimpleCommand { words, .. } => &words[..],
        _ => &[],
    };
    let texts: Vec<_> = words.iter().map(get_literal_string).collect();
    let is_a_flag = |text: &&Option<String>| {
        let text = text.as_deref().unwrap_or_default();
        text.starts_with('-') && text.contains('d')
    };
    let has_one = texts.iter().any(|text| is_a_flag(&text));
    let mut last: Vec<_> = std::iter::zip(words, texts)
        .rev()
        .filter(|_| has_one)
        .map_while(|(word, text)| Some((word.clone(), text?)))
        .take_while(|(_, text)| !text.starts_with('-') && text != "read")
        .collect();
    last.reverse();
    last.into_iter()
}
