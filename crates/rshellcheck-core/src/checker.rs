//! Port of `ShellCheck.Checker`: the parse -> analyze -> resolve -> filter ->
//! sort pipeline that turns a [`CheckSpec`] into a [`CheckResult`].

use crate::checks::optional;
use crate::checks::registry;
use crate::facts::context::Parameters;
use crate::facts::context::get_enable_directives;
use crate::facts::context::make_parameters_as;
use crate::interface::CheckResult;
use crate::interface::CheckSpec;
use crate::interface::Code;
use crate::interface::Comment;
use crate::interface::NoExternalSources;
use crate::interface::Position;
use crate::interface::PositionedComment;
use crate::interface::Severity;
use crate::interface::System;
use crate::interface::TokenComment;
use crate::report::codes_per_shell;
use crate::script::parser::DetailedParse;
use crate::script::parser::ParseNote;
use crate::script::parser::ParseOutput;
use crate::script::parser::ParseSpec;
use crate::script::parser::parse_script_as;
use crate::script::parser::refusals_of_bash;
use crate::script::syntax_error::SyntaxError;
use crate::script::tree::Id;
use crate::script::which_shell::determine_dialect;
use crate::script::which_shell::shell_from_filename;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use std::rc::Rc;

/// `checkScript` with the default interface: no sourced file is ever read, and
/// the refusal is worded as the CLI words it without `-x`.
#[must_use]
pub fn check_script(spec: &CheckSpec) -> CheckResult {
    check_script_with(Rc::new(NoExternalSources), spec)
}

/// `checkScript`, with the interface a sourced file is read through.
///
/// Upstream every caller passes a `SystemInterface`; here [`check_script`]
/// supplies a default so that an embedder that never sources anything does not
/// have to.
pub fn check_script_with(sys: Rc<dyn System>, spec: &CheckSpec) -> CheckResult {
    check_script_as(sys, spec, spec.shell_type_override.map(Dialect::from))
}

/// [`check_script_with`], checked as `dialect` in place of
/// `spec.shell_type_override`.
pub fn check_script_as(
    sys: Rc<dyn System>,
    spec: &CheckSpec,
    dialect: Option<Dialect>,
) -> CheckResult {
    ParsedScript::parse_as(sys, spec, dialect).check()
}

/// A parsed script, ready for [`check`](Self::check).
///
/// It serves a caller that wants the syntax error or the tree as well as the
/// comments: the script is parsed once. [`check_script`] is the shorthand for a
/// caller that wants only the comments.
pub struct ParsedScript<'spec> {
    spec: &'spec CheckSpec,
    dialect: Option<Dialect>,
    parsed: DetailedParse,
}

impl<'spec> ParsedScript<'spec> {
    /// Parse as [`check_script`] does.
    #[must_use]
    pub fn parse(spec: &'spec CheckSpec) -> Self {
        let dialect = spec.shell_type_override.map(Dialect::from);
        Self::parse_as(Rc::new(NoExternalSources), spec, dialect)
    }

    /// Parse as [`check_script_as`] does.
    pub fn parse_as(sys: Rc<dyn System>, spec: &'spec CheckSpec, dialect: Option<Dialect>) -> Self {
        let mut parsed = parse_script_as(
            &ParseSpec {
                filename: spec.filename.clone(),
                script: spec.script.clone(),
                check_sourced: spec.check_sourced,
                shell_flag_specified: dialect.is_some(),
                shell_hint: shell_from_filename(&spec.filename),
                rc: spec.rc.as_deref().cloned().unwrap_or_default(),
                sys,
            },
            dialect,
        );
        let refusals_are_known = parsed.output.root.as_ref().is_some_and(|root| {
            let fallback = shell_from_filename(&spec.filename);
            dialect
                .unwrap_or_else(|| determine_dialect(fallback, root))
                .has(Feature::RefusalsAreKnown)
        });
        if refusals_are_known {
            let mut errors = Vec::from_iter(parsed.syntax_error.take());
            for refusal in refusals_of_bash(&spec.script, &parsed) {
                parsed.output.notes.push(refusal.note);
                errors.push(refusal.error);
            }
            parsed.syntax_error = errors
                .into_iter()
                .min_by_key(|error| error.byte_range.start);
        }
        Self {
            spec,
            dialect,
            parsed,
        }
    }

    /// The first syntax error: the one that stopped the parser, or for a bash script the text that
    /// the parser accepts and bash refuses (SC9003).
    #[must_use]
    pub const fn syntax_error(&self) -> Option<&SyntaxError> {
        self.parsed.syntax_error.as_ref()
    }

    /// The tree, the parse notes and the token positions.
    #[must_use]
    pub const fn output(&self) -> &ParseOutput {
        &self.parsed.output
    }

    /// Run the checks on the tree, and collect the comments of the parse and of the
    /// checks.
    #[must_use]
    pub fn check(self) -> CheckResult {
        let Self {
            spec,
            dialect,
            parsed: DetailedParse {
                output: mut parse, ..
            },
        } = self;

        // Keep upstream-compatible wording by default; callers can opt into more
        // useful fatal-error context without changing diagnostic codes or spans.
        let clarify = optional::clarify_parse_errors_enabled;
        let clarify_enabled = spec.optional_checks.iter().any(|name| clarify(name))
            || spec.rc.as_ref().is_some_and(|rc| {
                rc.annotations.iter().any(
                    |a| matches!(a, crate::script::tree::Annotation::EnableComment(name) if clarify(name)),
                )
            });
        if clarify_enabled {
            clarify_parse_errors(&mut parse.notes);
        }

        // Parse comments (SC1xxx): already positioned.
        let mut positioned: Vec<PositionedComment> =
            parse.notes.iter().map(note_to_positioned).collect();

        // Analysis comments (SC2xxx/SC3xxx): resolved from ids via the position map.
        let dataflow_error = if let Some(root) = parse.root {
            // `asOptionalChecks = getEnableDirectives root ++ csOptionalChecks spec`
            let mut optional = get_enable_directives(&root);
            optional.extend(spec.optional_checks.iter().cloned());
            let fallback = shell_from_filename(&spec.filename);
            let checked_as = dialect.unwrap_or_else(|| determine_dialect(fallback, &root));
            let params = make_parameters_as(
                root,
                parse.positions,
                dialect,
                fallback,
                spec.extended_analysis,
            );
            let analysis = registry::analyze_with(&params, &optional);
            let policy = codes_per_shell::Policy::of(checked_as, &params.root);
            let mut silencers = Silencers::default();
            for tc in analysis {
                if annotation_ignores(
                    &params,
                    &mut silencers,
                    tc.id,
                    tc.comment.code,
                    spec.check_sourced,
                ) || !policy.shows(checked_as, tc.comment.code)
                {
                    continue;
                }
                positioned.push(token_to_position(&tc, &params.token_positions));
            }
            params.dataflow_error
        } else {
            None
        };

        // Filter by severity / include / exclude.
        positioned.retain(|pc| should_include(pc, spec));
        withhold_refusals_with_another_error(&mut positioned);

        // Sort by (file, line, column, severity, code, message), then nub away
        // exact duplicates and preserve the first occurrence. Upstream nubs
        // first, with the same result. Duplicates share a key, and the stable
        // sort leaves each run of one key in its original order.
        positioned.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
        positioned = nub_sorted(positioned);

        CheckResult {
            filename: spec.filename.clone(),
            comments: positioned,
            dataflow_error,
            sources: parse.sources,
        }
    }
}

/// Drop an SC9003 where another error already covers its text. SC2148 stands at the start of any
/// script without a shebang.
fn withhold_refusals_with_another_error(comments: &mut Vec<PositionedComment>) {
    let errors: Vec<(Position, Position)> = comments
        .iter()
        .filter(|other| {
            other.comment.severity == Severity::ErrorC
                && other.comment.code != 9003
                && other.comment.code != 2148
        })
        .map(|other| (other.start.clone(), other.end.clone()))
        .collect();
    comments.retain(|refusal| {
        refusal.comment.code != 9003
            || !errors
                .iter()
                .any(|(start, end)| *start <= refusal.start && refusal.start <= *end)
    });
}

/// Improve presentation only: diagnostic positions and parsing decisions stay
/// unchanged, and no new finding is introduced by this optional check.
fn clarify_parse_errors(notes: &mut Vec<ParseNote>) {
    let failed_at: Vec<_> = notes
        .iter()
        .filter(|n| n.code == 1073)
        .map(|n| n.start.clone())
        .collect();
    // Failed alternatives can leave two context frames at the same opening
    // token. Naming a nonexistent enclosing command is less useful than just
    // showing the actual failing construct there.
    notes.retain(|n| n.code != 1009 || !failed_at.contains(&n.start));
    let arithmetic = notes.iter().any(|n| {
        n.code == 1073 && (n.message.contains("arithmetic") || n.message.contains("((..))"))
    });
    for note in notes {
        if note.code == 1073 {
            note.message = note.message.replace(
                "ksh-style ${ ..; } command expansion",
                "${ ..; } command expansion (commands followed by '; }')",
            );
        }
        // Neither names what was unexpected.
        let is_empty = matches!(
            note.message.trim(),
            "Fix any mentioned problems and try again."
                | "Unexpected . Fix any mentioned problems and try again."
        );
        if note.code == 1072 && is_empty {
            note.message = if arithmetic {
                "Incomplete arithmetic expression. Check for a missing operand or closing parenthesis."
            } else {
                "Unexpected token or end of input. Check the syntax of the construct identified above."
            }.into();
        }
    }
}

/// Port of `filterByAnnotation` / `isAnnotationIgnoringCode`: a comment is
/// ignored if any ancestor `T_Annotation` disables its code -- or if it comes
/// from inside a sourced file (`T_Include`) and `--check-sourced` was not given
/// (`shouldIgnoreFor _ T_Include {} = not $ asCheckSourced asSpec`).
fn annotation_ignores(
    params: &Parameters,
    silencers: &mut Silencers,
    id: Id,
    code: Code,
    check_sourced: bool,
) -> bool {
    use crate::script::tree::Annotation;
    use crate::script::tree::InnerToken;
    // Walk from the comment's token up to the root via the parent map, checking
    // each ancestor token (getPath semantics). Only annotations and includes
    // can decide, and the walk visits only those.
    let mut at = silencers.nearest(params, id);
    while let Some(sid) = at {
        if let Some(tok) = params.id_map.get(&sid) {
            if !check_sourced && matches!(&*tok.inner, InnerToken::T_Include(_)) {
                return true;
            }
            if let InnerToken::T_Annotation { annotations, .. } = &*tok.inner {
                for a in annotations {
                    if let Annotation::DisableComment(from, to) = a
                        && code >= *from
                        && code < *to
                    {
                        return true;
                    }
                }
            }
        }
        at = silencers.nearest(params, sid);
    }
    false
}

/// Maps an id to its nearest strict ancestor that is a `T_Annotation` or a
/// `T_Include`. [`annotation_ignores`] asks only about those tokens.
/// Lookups fill the map, and every token a lookup passes gets the same
/// answer.
#[derive(Default)]
struct Silencers(crate::idhash::IdMap<Id, Option<Id>>);

impl Silencers {
    fn nearest(&mut self, params: &Parameters, id: Id) -> Option<Id> {
        use crate::script::tree::InnerToken;
        let silences = |pid: &Id| {
            params.id_map.get(pid).is_some_and(|t| {
                matches!(
                    &*t.inner,
                    InnerToken::T_Annotation { .. } | InnerToken::T_Include(_)
                )
            })
        };
        let mut climbed = Vec::new();
        let mut cur = id;
        let answer = loop {
            if let Some(&known) = self.0.get(&cur) {
                break known;
            }
            climbed.push(cur);
            match params.parent_map.get(&cur) {
                None => break None,
                Some(pid) if silences(pid) => break Some(*pid),
                Some(&pid) => cur = pid,
            }
        };
        for c in climbed {
            self.0.insert(c, answer);
        }
        answer
    }
}

fn note_to_positioned(n: &ParseNote) -> PositionedComment {
    PositionedComment {
        start: n.start.clone(),
        end: n.end.clone(),
        comment: Comment {
            severity: n.severity,
            code: n.code,
            message: n.message.clone(),
        },
        fix: None,
    }
}

/// The findings of `check`, with their places in the script.
pub(crate) fn findings_of(
    params: &crate::facts::context::Parameters,
    check: impl FnOnce(&mut crate::checks::finding::Out),
) -> Vec<PositionedComment> {
    let mut out = Vec::new();
    check(&mut out);
    out.iter()
        .map(|tc| token_to_position(tc, &params.token_positions))
        .collect()
}

pub(crate) fn token_to_position(
    tc: &TokenComment,
    positions: &std::collections::BTreeMap<Id, (Position, Position)>,
) -> PositionedComment {
    let (start, end) = positions.get(&tc.id).cloned().unwrap_or_default();
    PositionedComment {
        start,
        end,
        comment: tc.comment.clone(),
        fix: tc.fix.clone(),
    }
}

fn should_include(pc: &PositionedComment, spec: &CheckSpec) -> bool {
    let code = pc.comment.code;
    let severity = pc.comment.severity;
    if severity > spec.min_severity {
        return false;
    }
    spec.included_warnings.as_ref().map_or_else(
        || !spec.excluded_warnings.contains(&code),
        |included| included.contains(&code),
    )
}

/// `nub` for comments sorted by [`order_key`]. A duplicate can only follow
/// its first occurrence inside their run of equal keys.
fn nub_sorted(v: Vec<PositionedComment>) -> Vec<PositionedComment> {
    let mut out: Vec<PositionedComment> = Vec::with_capacity(v.len());
    // The index in `out` where the run of the last comment's key begins.
    let mut run = 0;
    for pc in v {
        if out
            .get(run)
            .is_some_and(|first| order_key(first) != order_key(&pc))
        {
            run = out.len();
        }
        if !out[run..].iter().any(|x| x == &pc) {
            out.push(pc);
        }
    }
    out
}

type OrderKey<'a> = (&'a str, i64, i64, Severity, Code, &'a str);

fn order_key(pc: &PositionedComment) -> OrderKey<'_> {
    (
        &pc.start.file,
        pc.start.line,
        pc.start.column,
        pc.comment.severity,
        pc.comment.code,
        &pc.comment.message,
    )
}

#[cfg(test)]
#[allow(non_snake_case)]
mod source_tests {
    //! The properties of `ShellCheck.Checker`, which upstream runs against
    //! `mockedSystemInterface`.
    use super::*;
    use crate::interface::ErrorMessage;
    use crate::interface::ExtendedAnalysisMode;
    use crate::interface::MockSystem;
    use crate::interface::Shell;
    use crate::script::parser::parse_config;
    use std::cell::RefCell;

    /// `getErrors`: the codes, sorted.
    fn errors(sys: Rc<dyn System>, spec: &CheckSpec) -> Vec<i64> {
        codes_of(&check_script_with(sys, spec))
    }

    fn codes_of(result: &CheckResult) -> Vec<i64> {
        let mut codes: Vec<i64> = result.comments.iter().map(|c| c.comment.code).collect();
        codes.sort_unstable();
        codes
    }

    fn check_as(script: &str, dialect: Dialect) -> Vec<i64> {
        let spec = CheckSpec {
            script: script.to_string(),
            ..CheckSpec::default()
        };
        codes_of(&check_script_as(
            Rc::new(MockSystem::new(&[])),
            &spec,
            Some(dialect),
        ))
    }

    /// `checkWithIncludes`: SC2148 excluded, sources read from the mock.
    fn check_with_includes(includes: &[(&str, &str)], script: &str) -> Vec<i64> {
        errors(
            Rc::new(MockSystem::new(includes)),
            &CheckSpec {
                script: script.to_string(),
                excluded_warnings: vec![2148],
                ..CheckSpec::default()
            },
        )
    }

    /// `checkRecursive`: as above with `csCheckSourced`.
    fn check_recursive(includes: &[(&str, &str)], script: &str) -> Vec<i64> {
        errors(
            Rc::new(MockSystem::new(includes)),
            &CheckSpec {
                script: script.to_string(),
                excluded_warnings: vec![2148],
                check_sourced: true,
                ..CheckSpec::default()
            },
        )
    }

    /// `check`: no includes at all, so every source fails to resolve.
    fn check(script: &str) -> Vec<i64> {
        check_with_includes(&[], script)
    }

    fn sources(includes: &[(&str, &str)], script: &str) -> Vec<String> {
        check_script_with(
            Rc::new(MockSystem::new(includes)),
            &CheckSpec {
                script: script.to_string(),
                ..CheckSpec::default()
            },
        )
        .sources
    }

    #[test]
    fn sources_lists_each_read_file_once_in_read_order() {
        let includes = [
            ("a.sh", ". b.sh\n. c.sh\n"),
            ("b.sh", "v=1\n"),
            ("c.sh", "w=2\n"),
            ("broken.sh", "if true\n"),
        ];
        assert_eq!(
            sources(
                &includes,
                ". a.sh\n. c.sh\n. /dev/null\n. missing.sh\n. \"$dyn\"\n"
            ),
            ["a.sh", "b.sh", "c.sh"]
        );
        assert_eq!(sources(&includes, ". broken.sh\n"), ["broken.sh"]);
        assert_eq!(sources(&includes, "echo hi\n"), [] as [&str; 0]);
    }

    #[test]
    fn sources_read_inside_sub_parsed_fragments_are_listed() {
        let includes = [("b.sh", "v=1\n"), ("c.sh", "w=2\n"), ("d.sh", "x=3\n")];
        assert_eq!(sources(&includes, "echo `. b.sh`\n"), ["b.sh"]);
        assert_eq!(sources(&includes, "cat <<EOF\n$(. b.sh)\nEOF\n"), ["b.sh"]);
        assert_eq!(sources(&includes, "let \"$(. b.sh)\"\n"), ["b.sh"]);
        assert_eq!(
            sources(&includes, "declare -A m\nm[$(. b.sh)]=1\n"),
            ["b.sh"]
        );
        assert_eq!(
            sources(&includes, "echo `. b.sh` <<EOF\n$(. c.sh)\nEOF\n. d.sh\n"),
            ["b.sh", "c.sh", "d.sh"]
        );
    }

    #[test]
    fn the_sources_of_a_script_that_does_not_parse_are_listed() {
        let includes = [("b.sh", "v=1\n")];
        let out = check_script_with(
            Rc::new(MockSystem::new(&includes)),
            &CheckSpec {
                script: "#!/bin/bash\n! # comment\n. b.sh\nfi\n".to_string(),
                ..CheckSpec::default()
            },
        );
        assert_eq!(out.sources, ["b.sh"]);
        assert_eq!(
            out.comments
                .iter()
                .map(|c| c.comment.code)
                .collect::<Vec<_>>(),
            [1089]
        );
    }

    #[test]
    fn unchecked_cd_is_not_hidden_by_a_final_compound_command() {
        for body in [
            "if true; then cd /missing; echo continued; fi",
            "case x in x) cd /missing; echo continued;; esac",
            "for x in a b; do cd /missing; echo continued; done",
            "for x in a b; do cd /missing; done",
            "select x in a b; do cd /missing; done",
            "! cd /missing",
            "coproc { cd /missing; }",
            "cd /missing & :",
            "cd /missing | cat",
            "cd /missing | cat | cat",
            "printf x | cd /missing; echo continued",
            "while true; do cd /missing; echo continued; done",
            "until false; do cd /missing; echo continued; done",
            "{ cd /missing; echo continued; }",
            "case x in x) cd /missing;& y) echo continued;; esac",
            "if true; then if true; then cd /missing; fi; echo continued; fi",
            "if true; then cd /missing; echo continued; fi; return",
            "if true; then cd /missing; echo continued; fi; exit $?",
            "x=$(cd /missing; pwd)",
            "x=$(cd /missing)$(true)",
            "x=$(cd /missing) y=$(true)",
            "x=$(cd /missing)${y:-$(true)}",
            "x=$(cd /missing)$((1 + $(echo 1)))",
            "x=($(cd /missing) $(true))",
            "x[$(true)]=$(cd /missing)",
            "local x=$(cd /missing)",
            "export x=$(cd /missing)",
            "x=$(cd /missing) true",
            "echo $(cd /missing)",
            "x=$(cd /missing | cat)",
            "x=$(! cd /missing)",
        ] {
            let script = format!("#!/bin/bash\nf() {{ {body}; }}\n");
            assert!(check(&script).contains(&2164), "{script}");
        }
    }

    #[test]
    fn a_function_can_return_an_unchecked_cd_failure() {
        for body in [
            "cd /missing",
            "if true; then cd /missing; fi",
            "if true; then :; else cd /missing; fi",
            "case x in x) cd /missing;; esac",
            "{ cd /missing; }",
            "( cd /missing )",
            "time cd /missing",
            "time -p cd /missing",
            "printf x | cd /missing",
            "printf x | cat | cd /missing",
            "set -o pipefail; printf x | cd /missing",
            "cd /missing || return 1; echo continued",
            "if cd /missing; then echo succeeded; fi",
            // An assignment without a command returns the status of its last command
            // substitution: 1 in bash and 2 in dash for each of these.
            "x=$(cd /missing)",
            "x=`cd /missing`",
            "x=\"$(cd /missing)\"",
            "x=a$(cd /missing)b",
            "x=$(true)$(cd /missing)",
            "x=$(true) y=$(cd /missing)",
            "x=$(cd /missing) y=1",
            "x=$(echo a; cd /missing)",
            "x=$( (cd /missing) )",
            "x=$(if true; then cd /missing; fi)",
            "x=$(cd /missing) >/dev/null",
            "x=$(x=$(cd /missing))",
            "if true; then x=$(cd /missing); fi",
        ] {
            let script = format!("#!/bin/bash\nf() {{ {body}; }}\n");
            assert!(!check(&script).contains(&2164), "{script}");
        }
    }

    /// `f` returns the failure of the `cd` in bash, ksh93, zsh and yash, as far as they read the
    /// script. Mksh returns 0 for an array.
    #[test]
    fn the_status_of_a_cd_goes_through_any_part_of_an_assignment() {
        for (command, warns, in_mksh) in [
            ("a[0]=$(cd /missing)", false, false),
            ("a[$(cd /missing)]=1", false, false),
            ("x=$(cd /missing) y=<(true)", false, false),
            ("a=($(cd /missing))", false, true),
            ("a=(b \"$(cd /missing)\")", false, true),
            ("a=([0]=$(cd /missing))", false, true),
            ("a+=($(true) $(cd /missing))", false, true),
            ("x=${y:-$(cd /missing)}", false, false),
            ("x=\"${y#$(cd /missing)}\"", false, false),
            ("x=$(( $(cd /missing) + 1 ))", false, false),
            // The `true` runs last.
            ("a[$(true)]=$(cd /missing)", true, true),
            ("a=($(cd /missing) $(true))", true, true),
            ("x=$(cd /missing) a=($(true))", true, true),
            ("x=${y:-$(cd /missing)}$(true)", true, true),
        ] {
            for (shell, warns) in [("bash", warns), ("mksh", in_mksh)] {
                let script = format!("# shellcheck shell={shell}\nf() {{ {command}; }}\n");
                assert_eq!(check(&script).contains(&2164), warns, "{script}");
            }
        }
        // Ksh93 runs the substitution of the index first.
        let codes = check("#!/bin/ksh\nf() { a[$(true)]=$(cd /missing); }\n");
        assert!(!codes.contains(&2164), "{codes:?}");
    }

    /// Bash and dash return the status of the last substitution only, for each of these.
    #[test]
    fn only_the_last_cd_of_an_assignment_gives_its_status() {
        for (command, warnings) in [
            ("x=$(cd /a)$(cd /b)$(cd /c)", 2),
            ("x=\"$(cd /a) $(cd /b)\" y=$(cd /c)", 2),
            ("x=$(cd /a)$(cd /b) y=$(true)", 2),
            ("x=$(cd /a)$(cd /b); y=$(cd /c)$(cd /d)", 3),
        ] {
            let script = format!("#!/bin/bash\nf() {{ {command}; }}\n");
            let codes = check(&script);
            let found = codes.iter().filter(|&&code| code == 2164).count();
            assert_eq!(found, warnings, "{script}");
        }
    }

    /// Bash, ksh93 and yash run the substitution of a redirection last and return its status, 0,
    /// from `f`. Dash, busybox, mksh, oksh, loksh, zsh and posh return the failure of the `cd`.
    /// The others follow ShellCheck: `sh` is bash on one system and dash on the next, and the
    /// rest were not run.
    #[test]
    fn a_redirection_that_runs_a_command_loses_the_status_of_an_assignment() {
        for function in [
            "f() { x=$(cd /missing) >$(echo /dev/null); }",
            "f() { x=$(cd /missing) 2>`echo /dev/null`; }",
            "f() { x=$(cd /missing) > \"${n:-$(echo /dev/null)}\"; }",
            "f() { x=$(cd /missing) <<EOF\n$(true)\nEOF\n}",
        ] {
            for dialect in Dialect::ALL {
                let script = format!("# shellcheck shell={}\n{function}\n", dialect.name());
                assert_eq!(
                    check(&script).contains(&2164),
                    matches!(dialect, Dialect::Bash | Dialect::Ksh | Dialect::Yash),
                    "{script}"
                );
            }
        }
        // Dash cannot read these.
        for function in [
            "f() { x=$(cd /missing) <<<$(true); }",
            "f() { x=$(cd /missing) <<<\"$(true)\"; }",
            "f() { x=$(cd /missing) >$(echo /dev/null) 2> >(cat); }",
            "f() { x=$(cd /missing) 2> >(cat) >$(echo /dev/null); }",
        ] {
            assert!(
                check(&format!("#!/bin/bash\n{function}\n")).contains(&2164),
                "{function}"
            );
        }
        // No command runs for these, and bash returns 1.
        for function in [
            "f() { x=$(cd /missing) >/dev/null 2>&1; }",
            "f() { x=$(cd /missing) >\"${nul:-/dev/null}\"; }",
            "f() { x=$(cd /missing) <<EOF\nplain\nEOF\n}",
            "f() { { x=$(cd /missing); } >$(echo /dev/null); }",
        ] {
            assert!(
                !check(&format!("#!/bin/bash\n{function}\n")).contains(&2164),
                "{function}"
            );
        }
    }

    /// Ksh93 returns 0 from `f` for a process substitution in either direction. Bash returns 1
    /// for `>(...)`, and for `<(...)` up to 4.4. From 5.0 on it returns 0 for `<(...)`, so the
    /// port follows ShellCheck there: silence for braces and SC2164 for a subshell.
    #[test]
    fn a_process_substitution_in_a_redirection_loses_the_status_only_where_a_run_showed_it() {
        for (redirection, subshell_warns_in_bash) in [
            ("2> >(cat >&2)", false),
            ("> >(echo $(true))", false),
            ("< <(true)", true),
            ("< <(true) 2> >(cat)", true),
        ] {
            for (shell, brace_warns, subshell_warns) in [
                ("ksh", true, true),
                ("bash", false, subshell_warns_in_bash),
                ("zsh", false, false),
                ("busybox", false, false),
                ("sh", false, true),
            ] {
                for (open, close, warns) in [("{", "; }", brace_warns), ("(", " )", subshell_warns)]
                {
                    let script = format!(
                        "# shellcheck shell={shell}\nf() {open} x=$(cd /missing) {redirection}{close}\n"
                    );
                    assert_eq!(check(&script).contains(&2164), warns, "{script}");
                }
            }
        }
    }

    /// ShellCheck warns for a body that is a subshell. The port is silent only where a run
    /// showed that `f` returns the failure of the `cd`.
    #[test]
    fn a_subshell_body_keeps_the_warning_where_the_status_is_unknown() {
        for dialect in Dialect::ALL {
            let script = format!(
                "# shellcheck shell={}\nf() ( x=$(cd /missing) >$(echo /dev/null) )\n",
                dialect.name()
            );
            assert_eq!(
                check(&script).contains(&2164),
                !matches!(
                    dialect,
                    Dialect::Dash
                        | Dialect::BusyboxSh
                        | Dialect::Mksh
                        | Dialect::Oksh
                        | Dialect::Loksh
                        | Dialect::Zsh
                        | Dialect::Posh
                ),
                "{script}"
            );
        }
    }

    /// A substitution behind the `cd` may take its status, and only the shell knows whether it runs.
    /// Bash returns 0 from `f` for each of these.
    #[test]
    fn a_later_substitution_may_take_the_status_of_an_assignment() {
        for script in [
            "f() { x=$(cd /missing)${n:-$(true)}; }; f",
            "shopt -s 'localvar_inherit'; n=a; f() { local n; x=$(cd /missing)${n:+$(true)}; }; f",
            "g() { local n </dev/null/x; n=a; }; f() { local n=; g; x=$(cd /missing)${n:+$(true)}; }; f",
            "n=; set -- '%n' n; printf -- \"$@\"; f() { x=$(cd /missing)${n:+$(true)}; }; f",
        ] {
            assert!(
                check(&format!("#!/bin/bash\n{script}\n")).contains(&2164),
                "{script}"
            );
        }
    }

    /// A subshell as the body returns the status of its last command as braces do: 1 in bash
    /// and 2 in dash for each of the first list. ShellCheck gives SC2164 for them.
    #[test]
    fn a_subshell_as_the_function_body_returns_the_status_of_its_last_cd() {
        for function in [
            "f() ( cd /missing )",
            "f() ( true; cd /missing )",
            "f() ( { cd /missing; } )",
            "f() ( if true; then cd /missing; fi )",
            "f() ( false || cd /missing )",
            "f() ( x=$(cd /missing) )",
            "f() ( cd /missing ) >/dev/null",
        ] {
            assert!(
                !check(&format!("#!/bin/bash\n{function}\n")).contains(&2164),
                "{function}"
            );
        }
        for function in [
            "f() ( cd /missing; echo continued )",
            "f() ( cd /missing | cat )",
            "f() ( x=$(cd /missing) >$(echo /dev/null) )",
        ] {
            assert!(
                check(&format!("#!/bin/bash\n{function}\n")).contains(&2164),
                "{function}"
            );
        }
    }

    #[test]
    fn completed_statement_notes_survive_later_failures() {
        for script in ["echo $10\nif\n", "echo $10; if", "echo $arr[0]\nif\n"] {
            let found = check(script);
            assert!(found.contains(&1072), "{script}: {found:?}");
            assert!(
                found.contains(&1037) || found.contains(&1087),
                "{script}: {found:?}"
            );
        }
        for script in [
            "if true; then echo $10; if",
            "echo $(echo $10; if)",
            "echo $10 | if",
            "# shellcheck disable=SC1037\necho $10\nif\n",
            "cat <<EOF $10\n",
        ] {
            assert!(!check(script).contains(&1037), "{script}");
        }
    }

    #[test]
    fn clearer_parse_errors_are_opt_in() {
        for script in ["${ ", "((())"] {
            let mut spec = CheckSpec {
                filename: "test.bash".into(),
                script: script.into(),
                ..CheckSpec::default()
            };
            let baseline = check_script(&spec);
            spec.optional_checks.push("clarify-parse-errors".into());
            let improved = check_script(&spec);
            assert!(baseline.comments.iter().any(|c| c.comment.code == 1009));
            assert!(!improved.comments.iter().any(|c| c.comment.code == 1009));
            assert!(improved.comments.iter().any(|c| c.comment.code == 1072));
            for finding in &improved.comments {
                assert!(
                    baseline
                        .comments
                        .iter()
                        .any(|old| old.comment.code == finding.comment.code
                            && old.start == finding.start
                            && old.end == finding.end)
                );
            }
            assert!(
                !improved
                    .comments
                    .iter()
                    .any(|c| c.comment.message.starts_with(" Fix"))
            );
        }
    }

    #[test]
    fn unicode_arithmetic_minus_gets_the_relevant_error() {
        for script in [
            "echo $((1 – 2))",
            "echo $((1–2))",
            "echo $((−2))",
            "((1 — 2))",
        ] {
            let found = check(script);
            assert!(found.contains(&1100), "{script}: {found:?}");
            assert!(
                !found.contains(&1102) && !found.contains(&2005),
                "{found:?}"
            );
        }
        assert!(!check("echo '1 – 2'").contains(&1100));
    }

    /// Bash takes any text for the index of an associative array, and a script can declare one where
    /// the parser does not see it.
    #[test]
    fn a_unicode_dash_in_the_index_of_an_assignment_is_no_minus() {
        for (script, expected) in [
            ("a[x – 1]=2", 0),
            ("a[–x]=2", 0),
            ("a[x–1]+=2", 0),
            ("a=([(x – 1)]=2)", 0),
            ("declare -A m; m[x – 1]=2", 0),
            ("a[$((x – 1))]=2", 1),
            ("a[$((b[x – 1]))]=2", 1),
            ("((a[x – 1] = 2))", 1),
        ] {
            let found = check(script);
            let count = found.iter().filter(|&&code| code == 1100).count();
            assert_eq!(count, expected, "{script}: {found:?}");
        }
    }

    #[test]
    fn upstream_crash_inputs_do_not_crash_the_port() {
        // Upstream v0.12.0 dies on the first two ("Prelude.chr: bad argument"
        // and "Prelude.read: no parse"). The previous pin, 919d37c4, also died
        // on the coproc in a command substitution. The surrogate escapes are
        // regression inputs.
        for script in [
            r"echo $'\U110000'",
            "exit \"\"",
            "x=$(coproc foo)",
            r"echo $'\uD800'",
            r"echo $'\uDFFF'",
        ] {
            let found = check(script);
            assert!(!found.contains(&1072), "{script}: {found:?}");
        }
    }

    #[test]
    fn unchecked_cd_pipeline_and_select_fuzz_regressions() {
        for (script, warns) in [
            (r#"b(){cd|"";}"#, true),
            ("function a{cd|t;}", true),
            ("f(){select x in do cd \"\"''$;done\n}", true),
            ("c(){]|cd;}", false),
        ] {
            assert_eq!(check(script).contains(&2164), warns, "{script}");
        }
    }

    /// `checkWithSpec`.
    fn check_with_spec(includes: &[(&str, &str)], spec: &CheckSpec) -> Vec<i64> {
        errors(Rc::new(MockSystem::new(includes)), spec)
    }

    /// `checkOptionIncludes`.
    fn check_option_includes(includes: Option<&[i64]>, script: &str) -> Vec<i64> {
        check_with_spec(
            &[],
            &CheckSpec {
                script: script.to_string(),
                included_warnings: includes.map(<[i64]>::to_vec),
                check_sourced: true,
                ..CheckSpec::default()
            },
        )
    }

    /// A mock whose `siFindSource` is a caller-supplied function, recording what
    /// it was asked -- `checkWithIncludesAndSourcePath`, whose mapper is a
    /// pattern match that fails the test when the arguments are unexpected.
    /// What one `siFindSource` call was given: script, external-sources hint,
    /// source paths, name.
    type FindArgs = (String, Option<bool>, Vec<String>, String);

    /// The mapper `checkWithIncludesAndSourcePath` is given.
    type Finder = dyn Fn(&str, Option<bool>, &[String], &str) -> String;

    struct FindSourceMock {
        files: MockSystem,
        find: Box<Finder>,
        asked: RefCell<Vec<FindArgs>>,
    }

    impl System for FindSourceMock {
        fn read_file(
            &self,
            external_sources: Option<bool>,
            file: &str,
        ) -> Result<String, ErrorMessage> {
            self.files.read_file(external_sources, file)
        }

        fn find_source(
            &self,
            current_script: &str,
            external_sources: Option<bool>,
            source_paths: &[String],
            name: &str,
        ) -> String {
            self.asked.borrow_mut().push((
                current_script.to_string(),
                external_sources,
                source_paths.to_vec(),
                name.to_string(),
            ));
            (self.find)(current_script, external_sources, source_paths, name)
        }
    }

    #[test]
    fn prop_canParseDevNull() {
        assert_eq!(check("source /dev/null"), Vec::<i64>::new());
    }

    #[test]
    fn prop_failsWhenNotSourcing() {
        assert_eq!(check("source lol; echo \"$bar\""), vec![1091, 2154]);
    }

    #[test]
    fn prop_worksWhenSourcing() {
        assert_eq!(
            check_with_includes(&[("lib", "bar=1")], "source lib; echo \"$bar\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_worksWhenSourcingWithDashDash() {
        assert_eq!(
            check_with_includes(&[("lib", "bar=1")], "source -- lib; echo \"$bar\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_worksWhenSourcingWithDashP() {
        assert_eq!(
            check_with_includes(
                &[("lib", "bar=1")],
                "source -p \"$MYPATH\" lib; echo \"$bar\""
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_worksWhenDotting() {
        assert_eq!(
            check_with_includes(&[("lib", "bar=1")], ". lib; echo \"$bar\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_noInfiniteSourcing() {
        // The recursion guard stops at the second frame, and SC1093 is squashed
        // without --check-sourced (upstream's FIXME).
        assert_eq!(
            check_with_includes(&[("lib", "source lib")], "source lib"),
            Vec::<i64>::new()
        );
        assert_eq!(
            check_recursive(&[("lib", "source lib")], "source lib"),
            vec![1093]
        );
    }

    #[test]
    fn prop_canSourceBadSyntax() {
        assert_eq!(
            check_with_includes(&[("lib", "for f; do")], "source lib; echo $1"),
            vec![1094, 2086]
        );
    }

    #[test]
    fn prop_cantSourceDynamic() {
        assert_eq!(check_with_includes(&[("lib", "")], ". \"$1\""), vec![1090]);
    }

    #[test]
    fn prop_cantSourceDynamic2() {
        assert_eq!(
            check_with_includes(&[("lib", "")], "source ~/foo"),
            vec![1090]
        );
    }

    #[test]
    fn prop_canStripPrefixAndSource() {
        assert_eq!(
            check_with_includes(&[("./lib", "")], "source \"$MYDIR/lib\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_canStripPrefixAndSource2() {
        assert_eq!(
            check_with_includes(
                &[("./utils.sh", "")],
                "source \"$(dirname \"${BASH_SOURCE[0]}\")/utils.sh\""
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_canSourceDynamicWhenRedirected() {
        assert_eq!(
            check_with_includes(&[("lib", "")], "#shellcheck source=lib\n. \"$1\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_canRedirectWithSpaces() {
        assert_eq!(
            check_with_includes(
                &[("my file", "")],
                "#shellcheck source=\"my file\"\n. \"$1\""
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_recursiveAnalysis() {
        assert_eq!(
            check_recursive(&[("lib", "echo $1")], "source lib"),
            vec![2086]
        );
    }

    #[test]
    fn prop_recursiveParsing() {
        assert_eq!(
            check_recursive(&[("lib", "echo \"$10\"")], "source lib"),
            vec![1037]
        );
    }

    #[test]
    fn prop_nonRecursiveAnalysis() {
        assert_eq!(
            check_with_includes(&[("lib", "echo $1")], "source lib"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_nonRecursiveParsing() {
        assert_eq!(
            check_with_includes(&[("lib", "echo \"$10\"")], "source lib"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_sourceDirectiveDoesntFollowFile() {
        // The directive applies to the `.` it precedes, not to the `source bar`
        // inside the file it names, so `baz` is never defined.
        assert_eq!(
            check_with_includes(
                &[("foo", "source bar"), ("bar", "baz=3")],
                "#shellcheck source=foo\n. \"$1\"; echo \"$baz\""
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_sourcePartOfOriginalScript() {
        // #1181: following a source must not disable the posix warning on the
        // `source` keyword itself.
        assert!(
            check_with_includes(
                &[("./saywhat.sh", "echo foo")],
                "#!/bin/sh\nsource ./saywhat.sh"
            )
            .contains(&3046)
        );
    }

    #[test]
    fn prop_sourcedFileUsesOriginalShellExtension() {
        // The dialect comes from the script being checked, not from the name of
        // the file it sources.
        assert_eq!(
            errors(
                Rc::new(MockSystem::new(&[("file.ksh", "(( 3.14 ))")])),
                &CheckSpec {
                    filename: "file.bash".to_string(),
                    script: "source file.ksh".to_string(),
                    check_sourced: true,
                    ..CheckSpec::default()
                }
            ),
            vec![2079]
        );
    }

    #[test]
    fn prop_sourcedCommandInExpansionDoesntCrash() {
        assert_eq!(
            errors(
                Rc::new(MockSystem::new(&[("lib.sh", "echo hello")])),
                &CheckSpec {
                    filename: "file.bash".to_string(),
                    script: "x=$(source lib.sh)".to_string(),
                    check_sourced: true,
                    ..CheckSpec::default()
                }
            ),
            vec![2034]
        );
    }

    #[test]
    fn prop_sourceWithHereDocWorks() {
        // The sourced file is read between the `<<` and its body, and the
        // caller's pending here document survives that.
        assert_eq!(
            check_with_includes(&[("bar", "true\n")], "source bar << eof\nlol\neof"),
            Vec::<i64>::new()
        );
    }

    /// bash runs each file with the value of `key`, and ShellCheck finds the same as the port.
    #[test]
    fn a_here_document_in_an_index_of_a_sourced_file_is_analysed() {
        let main = "#!/bin/bash\nkey=7\n. ./lib";
        for lib in [
            "a[$(cat <<E\n$key\nE\n)]=hit\ndeclare -p a",
            "a[`cat <<E\n$key\nE\n`]=hit\ndeclare -p a",
            "declare -a a=([$(cat <<E\n$key\nE\n)]=hit)\ndeclare -p a",
            "declare -A a\na[\"$(cat <<E\n$key\nE\n)\"]=hit\ndeclare -p a",
            "cat <<F\n$(cat <<E\n$key\nE\n)\nF",
        ] {
            assert_eq!(
                check_with_includes(&[("./lib", lib)], main),
                [0; 0],
                "{lib}"
            );
            let lib = lib.replace("$key", "$undefined");
            let mut found = check_recursive(&[("./lib", &lib)], main);
            found.retain(|code| *code != 2006);
            assert_eq!(found, [2034, 2154], "{lib}");
        }
    }

    #[test]
    fn prop_sourcePathRedirectsName() {
        let sys = Rc::new(FindSourceMock {
            files: MockSystem::new(&[("foo/lib", "echo $1")]),
            find: Box::new(|_, _, _, name| {
                assert_eq!(name, "lib");
                "foo/lib".to_string()
            }),
            asked: RefCell::new(Vec::new()),
        });
        let codes = errors(
            Rc::clone(&sys) as Rc<dyn System>,
            &CheckSpec {
                filename: "dir/myscript".to_string(),
                script: "#!/bin/bash\nsource lib".to_string(),
                check_sourced: true,
                ..CheckSpec::default()
            },
        );
        assert_eq!(codes, vec![2086]);
        // `f "dir/myscript" _ _ "lib"`: the script the check started from, not
        // the file the `source` was written in.
        assert_eq!(sys.asked.borrow()[0].0, "dir/myscript");
    }

    #[test]
    fn prop_sourcePathAddsAnnotation() {
        let sys = Rc::new(FindSourceMock {
            files: MockSystem::new(&[("foo/lib", "echo $1")]),
            find: Box::new(|_, _, paths, _| {
                assert_eq!(paths, ["mypath".to_string()]);
                "foo/lib".to_string()
            }),
            asked: RefCell::new(Vec::new()),
        });
        assert_eq!(
            errors(
                sys,
                &CheckSpec {
                    filename: "dir/myscript".to_string(),
                    script: "#!/bin/bash\n# shellcheck source-path=mypath\nsource lib".to_string(),
                    check_sourced: true,
                    ..CheckSpec::default()
                }
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_sourcePathWorksWithSpaces() {
        let sys = Rc::new(FindSourceMock {
            files: MockSystem::new(&[("foo/lib", "echo $1")]),
            find: Box::new(|_, _, paths, _| {
                assert_eq!(paths, ["my path".to_string()]);
                "foo/lib".to_string()
            }),
            asked: RefCell::new(Vec::new()),
        });
        assert_eq!(
            errors(
                sys,
                &CheckSpec {
                    filename: "dir/myscript".to_string(),
                    script: "#!/bin/bash\n# shellcheck source-path='my path'\nsource lib"
                        .to_string(),
                    check_sourced: true,
                    ..CheckSpec::default()
                }
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_sourcePathRedirectsDirective() {
        // The `source=` directive names what is looked up; the resolver still
        // gets a say in where it comes from.
        let sys = Rc::new(FindSourceMock {
            files: MockSystem::new(&[("foo/lib", "echo $1")]),
            find: Box::new(|_, _, _, name| {
                if name == "lib" {
                    "foo/lib".to_string()
                } else {
                    "/dev/null".to_string()
                }
            }),
            asked: RefCell::new(Vec::new()),
        });
        assert_eq!(
            errors(
                sys,
                &CheckSpec {
                    filename: "dir/myscript".to_string(),
                    script: "#!/bin/bash\n# shellcheck source=lib\nsource kittens".to_string(),
                    check_sourced: true,
                    ..CheckSpec::default()
                }
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_fileCannotEnableExternalSources() {
        // `external-sources=true` in a script is refused (SC1144) and, with the
        // annotation dropped, the source is not followed either.
        let sys = Rc::new(FindSourceMock {
            files: MockSystem::new(&[("foo", "true")]),
            find: Box::new(|_, external, _, name| {
                assert_eq!(
                    external, None,
                    "the refused annotation must not reach the resolver"
                );
                name.to_string()
            }),
            asked: RefCell::new(Vec::new()),
        });
        assert_eq!(
            errors(
                sys,
                &CheckSpec {
                    filename: "dir/myscript".to_string(),
                    script: "#!/bin/bash\n# shellcheck external-sources=true\nsource foo"
                        .to_string(),
                    check_sourced: true,
                    ..CheckSpec::default()
                }
            ),
            vec![1144]
        );
    }

    #[test]
    fn a_file_can_disable_external_sources() {
        // The other half of `external-sources`: `false` does reach the
        // interface, which is how the refusal is worded differently.
        let sys = Rc::new(FindSourceMock {
            files: MockSystem::new(&[]),
            find: Box::new(|_, external, _, name| {
                assert_eq!(external, Some(false));
                name.to_string()
            }),
            asked: RefCell::new(Vec::new()),
        });
        let result = check_script_with(
            sys,
            &CheckSpec {
                filename: "dir/myscript".to_string(),
                script: "#!/bin/bash\n# shellcheck external-sources=false\nsource foo".to_string(),
                ..CheckSpec::default()
            },
        );
        let sc1091 = result
            .comments
            .iter()
            .find(|c| c.comment.code == 1091)
            .expect("SC1091");
        assert_eq!(
            sc1091.comment.message,
            "Not following: File not included in mock."
        );
    }

    #[test]
    fn the_default_interface_refuses_as_the_cli_does_without_x() {
        // What `check_script` (no interface) reports, and what the conformance
        // harness therefore compares against `shellcheck` with no `-x`.
        let result = check_script(&CheckSpec {
            filename: "s.sh".to_string(),
            script: "#!/bin/sh\n. ./lib.sh\n".to_string(),
            ..CheckSpec::default()
        });
        let sc1091 = result
            .comments
            .iter()
            .find(|c| c.comment.code == 1091)
            .expect("SC1091");
        assert_eq!(
            sc1091.comment.message,
            "Not following: ./lib.sh was not specified as input (see shellcheck -x)."
        );
    }

    #[test]
    fn a_followed_source_becomes_a_source_command_node() {
        // The AST shape the checks match on: `T_SourceCommand includer
        // (T_Include script)`, with the sourced file's positions under its own
        // resolved name.
        use crate::script::tree::InnerToken;
        let parse = crate::script::parser::parse_script_spec(&crate::script::parser::ParseSpec {
            filename: "main.sh".to_string(),
            script: "source lib\n".to_string(),
            check_sourced: true,
            sys: Rc::new(MockSystem::new(&[("lib", "echo $x\n")])),
            ..crate::script::parser::ParseSpec::default()
        });
        let root = parse.root.expect("parses");
        let mut found = None;
        root.visit_preorder(&mut |t| {
            if let InnerToken::T_SourceCommand { includer, included } = &*t.inner {
                found = Some((includer.id(), included.clone()));
            }
        });
        let (includer_id, included) = found.expect("T_SourceCommand");
        // Both wrappers copy the span of the command they replace.
        assert_eq!(
            parse.positions[&includer_id],
            parse.positions[&included.id()]
        );
        let InnerToken::T_Include(script) = &*included.inner else {
            panic!("T_Include");
        };
        // The sourced script's own tokens are positioned in the sourced file.
        let mut files = Vec::new();
        script.visit_preorder(&mut |t| {
            if let Some((start, _)) = parse.positions.get(&t.id()) {
                files.push(start.file.clone());
            }
        });
        assert!(files.iter().all(|f| f == "lib"), "got {files:?}");
        assert_ne!(files, Vec::<String>::new());
    }

    #[test]
    fn a_sourced_dev_null_is_still_a_source_command() {
        // SC3051 matches `T_SourceCommand`, so it can only fire once /dev/null
        // is actually followed.
        let codes = errors(
            Rc::new(MockSystem::new(&[])),
            &CheckSpec {
                script: "source /dev/null".to_string(),
                shell_type_override: Some(Shell::Sh),
                ..CheckSpec::default()
            },
        );
        assert_eq!(codes, vec![3046, 3051]);
    }

    #[test]
    fn prop_findsParseIssue() {
        assert_eq!(check("echo \"$12\""), vec![1037]);
    }

    // 'local' still does data-flow analysis within a file...
    #[test]
    fn prop_localKeepsIntraFileDfa() {
        let result = errors(
            Rc::new(MockSystem::new(&[])),
            &CheckSpec {
                script: "#!/bin/sh\nexit; foo;".to_string(),
                extended_analysis: Some(ExtendedAnalysisMode::Local),
                ..CheckSpec::default()
            },
        );
        assert!(result.contains(&2317), "{result:?}");
    }

    // ...but treats sourced files as boundaries, so it does not use data flow
    // from a sourced file (here: that f() always exits) the way 'full' does.
    #[test]
    fn prop_localTreatsSourcesAsBoundary() {
        let result = errors(
            Rc::new(MockSystem::new(&[("lib", "f() { exit 1; }")])),
            &CheckSpec {
                script: "#!/bin/sh\nsource lib\nf\nfoo".to_string(),
                check_sourced: true,
                extended_analysis: Some(ExtendedAnalysisMode::Local),
                ..CheckSpec::default()
            },
        );
        assert!(!result.contains(&2317), "{result:?}");
    }

    #[test]
    fn prop_localDirectiveTreatsSourcesAsBoundary() {
        let result = errors(
            Rc::new(MockSystem::new(&[("lib", "f() { exit 1; }")])),
            &CheckSpec {
                script: "#!/bin/sh\n# shellcheck extended-analysis=local\nsource lib\nf\nfoo"
                    .to_string(),
                check_sourced: true,
                ..CheckSpec::default()
            },
        );
        assert!(!result.contains(&2317), "{result:?}");
    }

    #[test]
    fn prop_fullFollowsDataFlowIntoSources() {
        let result = errors(
            Rc::new(MockSystem::new(&[("lib", "f() { exit 1; }")])),
            &CheckSpec {
                script: "#!/bin/sh\nsource lib\nf\nfoo".to_string(),
                check_sourced: true,
                extended_analysis: Some(ExtendedAnalysisMode::Full),
                ..CheckSpec::default()
            },
        );
        assert!(result.contains(&2317), "{result:?}");
    }

    #[test]
    fn prop_kshCoprocessRead() {
        assert_eq!(
            check(
                "#!/bin/ksh\nprintf '%s\\n' data |&\nread -pr record\nprintf '%s\\n' \"$record\""
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessReadWithoutSpaces() {
        assert_eq!(
            check(
                "#!/bin/ksh\nprintf '%s\\n' data|&read -r record <&p\nprintf '%s\\n' \"$record\""
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessAssignmentScope() {
        assert_eq!(
            check(
                "#!/bin/ksh\nvalue=parent\nvalue=child && : |&\nwait \"$!\"\nprintf '%s\\n' \"$value\""
            ),
            vec![2030, 2031]
        );
    }

    #[test]
    fn prop_kshCoprocessEof() {
        assert_eq!(check("#!/bin/ksh\ntrue|&"), Vec::<i64>::new());
    }

    #[test]
    fn prop_kshCoprocessFilename() {
        assert_eq!(check_file("example.ksh", "true|&"), Vec::<i64>::new());
    }

    #[test]
    fn prop_kshCoprocessDirective() {
        assert_eq!(
            check("#!/bin/bash\n#shellcheck shell=ksh\ntrue|&"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessOverride() {
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    shell_type_override: Some(Shell::Ksh),
                    script: "#!/bin/bash\ntrue|&".to_string(),
                    ..CheckSpec::default()
                }
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessInSourcedCode() {
        assert_eq!(
            check_with_includes(
                &[("helper", "#!/bin/bash\ntrue |&")],
                "#!/bin/ksh\n. helper"
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_bashStderrPipe() {
        assert_eq!(
            check("#!/bin/bash\nprintf '%s\\n' data |&\ncat"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_bashOverrideKeepsStderrPipe() {
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    shell_type_override: Some(Shell::Bash),
                    script: "#!/bin/ksh\n#shellcheck shell=ksh\ntrue|&".to_string(),
                    ..CheckSpec::default()
                }
            ),
            vec![1072]
        );
    }

    #[test]
    fn prop_shStderrPipe() {
        assert_eq!(check("#!/bin/sh\nprintf '%s\\n' data |& cat"), vec![3029]);
    }

    #[test]
    fn prop_commentDisablesParseIssue1() {
        assert_eq!(
            check("#shellcheck disable=SC1037\necho \"$12\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_commentDisablesParseIssue2() {
        assert_eq!(
            check("#shellcheck disable=SC1037\n#lol\necho \"$12\""),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_findsAnalysisIssue() {
        assert_eq!(check("echo $1"), vec![2086]);
    }

    #[test]
    fn prop_commentDisablesAnalysisIssue1() {
        assert_eq!(
            check("#shellcheck disable=SC2086\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_commentDisablesAnalysisIssue2() {
        assert_eq!(
            check("#shellcheck disable=SC2086\n#lol\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_optionDisablesIssue1() {
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    script: "echo $1".to_string(),
                    excluded_warnings: vec![2148, 2086],
                    ..CheckSpec::default()
                }
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_optionDisablesIssue2() {
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    script: "echo \"$10\"".to_string(),
                    excluded_warnings: vec![2148, 1037],
                    ..CheckSpec::default()
                }
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_wontParseBadShell() {
        assert_eq!(check("#!/usr/bin/python\ntrue $1\n"), vec![1071]);
    }

    #[test]
    fn the_shebang_of_an_added_dialect_decides() {
        assert_eq!(check("#!/bin/zsh\necho $x\n"), vec![2154]);
        assert_eq!(check("#!/bin/posh\n[[ -n $1 ]]\n"), vec![3010]);
        assert_eq!(check("#!/bin/yash\n[[ -n $1 ]]\n"), Vec::<i64>::new());
        assert_eq!(check("#!/bin/mksh\n[[ -n $1 ]]\n"), Vec::<i64>::new());
        assert_eq!(check("#!/bin/tcsh\necho $x\n"), vec![1071]);
        assert_eq!(
            check_as("#!/bin/zsh\n[[ -n $1 ]]\n", Dialect::Posh),
            vec![3010]
        );
    }

    #[test]
    fn a_code_the_matrix_records_absent_for_a_dialect_is_dropped() {
        let script = "#!/bin/zsh\nx=\"a b\"; echo $x\n";
        assert_eq!(check(script), Vec::<i64>::new());
        assert_eq!(check("#!/bin/bash\nx=\"a b\"; echo $x\n"), vec![2086]);
        assert_eq!(check_as(script, Dialect::Zsh), Vec::<i64>::new());
        assert_eq!(check_as(script, Dialect::Bash), vec![2086]);
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    script: script.to_string(),
                    shell_type_override: Some(Shell::Bash),
                    ..CheckSpec::default()
                }
            ),
            vec![2086]
        );
    }

    #[test]
    fn a_zsh_script_that_enables_word_splitting_keeps_sc2086() {
        let assignment = "#!/bin/zsh\noptions[shwordsplit]=on\nx=\"a b\"; printf '<%s>\\n' $x\n";
        assert!(check(assignment).contains(&2086));
        assert!(check_as(assignment, Dialect::Zsh).contains(&2086));
        assert_eq!(
            check("#!/bin/zsh\nsetopt SH_WORD_SPLIT\nx=\"a b\"; printf '<%s>\\n' $x\n"),
            vec![2086]
        );
        assert_eq!(
            check("#!/bin/zsh\nset -y\nx=\"a b\"; printf '<%s>\\n' $x\n"),
            vec![2086]
        );
        assert_eq!(
            check("#!/usr/bin/env -S zsh -y\nx=\"a b\"; printf '<%s>\\n' $x\n"),
            vec![2086]
        );
        assert_eq!(
            check("#!/bin/zsh\nset -- a b\nx=\"a b\"; printf '<%s>\\n' $x\n"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn dynamically_defined_zsh_functions_keep_sc2086() {
        for parameter in ["functions", "aliases"] {
            let script = format!(
                "#!/bin/zsh\nzmodload zsh/parameter\n{parameter}[split]='setopt SH_WORD_SPLIT'\nsplit\nx='a b'; printf '%s\\n' $x\n"
            );
            assert!(check(&script).contains(&2086), "{parameter}");
            assert!(
                check_as(&script, Dialect::Zsh).contains(&2086),
                "{parameter}"
            );
        }
    }

    #[test]
    fn autoloaded_zsh_functions_keep_sc2086() {
        for setup in [
            "autoload split",
            "autoload -Uz split",
            "builtin autoload split",
            "functions -u split",
            "functions -U split",
            "typeset -fu split",
            "typeset -f -u split",
            "typeset -u -f split",
            "declare -fU split",
        ] {
            let script = format!("#!/bin/zsh\n{setup}; split; x='a b'; printf '%s\\n' $x\n");
            assert!(check(&script).contains(&2086), "{setup}");
            assert!(check_as(&script, Dialect::Zsh).contains(&2086), "{setup}");
        }
    }

    #[test]
    fn a_zsh_eval_that_enables_word_splitting_keeps_sc2086() {
        for setup in [
            "eval 'setopt SH_WORD_SPLIT'",
            "builtin eval 'setopt SH_WORD_SPLIT'",
            "command='setopt SH_WORD_SPLIT'; eval \"$command\"",
        ] {
            let script = format!("#!/bin/zsh\n{setup}; x='a b'; printf '<%s>\\n' $x\n");
            assert!(check(&script).contains(&2086), "{script}");
            assert!(check_as(&script, Dialect::Zsh).contains(&2086), "{script}");
        }
    }

    #[test]
    fn a_zsh_source_that_enables_word_splitting_keeps_sc2086() {
        for setup in [
            ". <(printf 'setopt SH_WORD_SPLIT\\n')",
            "source <(printf 'setopt SH_WORD_SPLIT\\n')",
            "builtin source \"$path\"",
        ] {
            let script = format!("#!/bin/zsh\n{setup}; x='a b'; printf '<%s>\\n' $x\n");
            assert!(check(&script).contains(&2086), "{script}");
            assert!(check_as(&script, Dialect::Zsh).contains(&2086), "{script}");
        }
    }

    #[test]
    fn attached_env_split_strings_preserve_zsh_option_flags() {
        for shebang in [
            "#!/usr/bin/env -Szsh -y",
            "#!/usr/bin/env -SLC_ALL=C zsh -y",
        ] {
            let script = format!("{shebang}\nx='a b'; printf '<%s>\\n' $x\n");
            assert!(check(&script).contains(&2086), "{script}");
            assert!(check_as(&script, Dialect::Zsh).contains(&2086), "{script}");
        }
        let script = "#!/usr/bin/env -Szsh\nx='a b'; printf '<%s>\\n' $x\n";
        assert!(!check(script).contains(&2086));
    }

    #[test]
    fn quoted_env_interpreters_use_the_zsh_policy() {
        for interpreter in ["'zsh'", "\"zsh\"", "z's'h", "'/bin/zsh'"] {
            for options in ["", " -y"] {
                let script = format!(
                    "#!/usr/bin/env -S {interpreter}{options}\nx='a b'; printf '<%s>\\n' $x\n"
                );
                let codes = check(&script);
                assert!(!codes.contains(&1008), "{script}");
                assert_eq!(codes.contains(&2086), !options.is_empty(), "{script}");
            }
        }
    }

    #[test]
    fn quoted_env_split_flags_keep_zsh_floor_diagnostics() {
        for shebang in [
            "#!/usr/bin/env -S zsh '-y'",
            "#!/usr/bin/env -S zsh \"-y\"",
            "#!/usr/bin/env -Szsh -'y'",
            "#!/usr/bin/env --split-string=zsh '-y'",
        ] {
            let script = format!("{shebang}\nx='a b'; printf '<%s>\\n' $x\n");
            assert!(check(&script).contains(&2086), "{script}");
            assert!(check_as(&script, Dialect::Zsh).contains(&2086), "{script}");
        }
    }

    #[test]
    fn a_zsh_alias_that_enables_word_splitting_keeps_sc2086() {
        for definition in [
            "alias split='setopt SH_WORD_SPLIT'",
            "builtin alias split='setopt SH_WORD_SPLIT'",
        ] {
            let script = format!("#!/bin/zsh\n{definition}\nsplit\nx='a b'; printf '<%s>\\n' $x\n");
            assert!(check(&script).contains(&2086), "{script}");
            assert!(check_as(&script, Dialect::Zsh).contains(&2086), "{script}");
        }
    }

    #[test]
    fn prop_optionDisablesBadShebang() {
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    script: "#!/usr/bin/python\ntrue\n".to_string(),
                    shell_type_override: Some(Shell::Sh),
                    ..CheckSpec::default()
                }
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_annotationDisablesBadShebang() {
        assert_eq!(
            check("#!/usr/bin/python\n# shellcheck shell=sh\ntrue\n"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotationBase() {
        assert_eq!(check("#!/bin/sh\necho $1"), vec![2086]);
    }

    #[test]
    fn prop_filewideAnnotation1() {
        assert_eq!(
            check("#!/bin/sh\n# shellcheck disable=2086\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotation2() {
        assert_eq!(
            check("#!/bin/sh\n# shellcheck disable=2086\ntrue\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotation3() {
        assert_eq!(
            check("#!/bin/sh\n#unrelated\n# shellcheck disable=2086\ntrue\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotation4() {
        assert_eq!(
            check("#!/bin/sh\n# shellcheck disable=2086\n#unrelated\ntrue\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotation5() {
        assert_eq!(
            check("#!/bin/sh\n\n\n\n#shellcheck disable=2086\ntrue\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotation6() {
        assert_eq!(
            check("#shellcheck shell=sh\n#unrelated\n#shellcheck disable=2086\ntrue\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotation7() {
        assert_eq!(
            check("#!/bin/sh\n# shellcheck disable=2086\n#unrelated\ntrue\necho $1"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_filewideAnnotationBase2() {
        assert_eq!(check("true\n[ $? == 0 ] && echo $1"), vec![2086, 2181]);
    }

    #[test]
    fn prop_filewideAnnotation8() {
        assert_eq!(
            check(
                "# Disable $? warning\n#shellcheck disable=SC2181\n# Disable quoting warning\n#shellcheck disable=2086\ntrue\n[ $? == 0 ] && echo $1"
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_spinBug1413() {
        assert_eq!(
            check("fun() {\n# shellcheck disable=SC2188\n> /dev/null\n}\n"),
            Vec::<i64>::new()
        );
    }

    /// `checkWithRcIncludesAndSourcePath`. `mockRcFile` is never read when
    /// `csIgnoreRC` is set, so neither is `rc`.
    fn check_with_rc_includes(
        rc: impl FnOnce() -> &'static str,
        includes: &[(&str, &str)],
        find: impl Fn(&str, Option<bool>, &[String], &str) -> String + 'static,
        mut spec: CheckSpec,
    ) -> Vec<i64> {
        if !spec.ignore_rc {
            spec.rc = Some(Box::new(parse_config(".shellcheckrc", rc())));
        }
        let sys = FindSourceMock {
            files: MockSystem::new(includes),
            find: Box::new(find),
            asked: RefCell::new(Vec::new()),
        };
        errors(Rc::new(sys), &spec)
    }

    /// `checkWithRc`.
    fn check_with_rc(rc: impl FnOnce() -> &'static str, spec: CheckSpec) -> Vec<i64> {
        check_with_rc_includes(rc, &[], |_, _, _, name| name.to_string(), spec)
    }

    fn script(s: &str) -> CheckSpec {
        CheckSpec {
            script: s.to_string(),
            ..CheckSpec::default()
        }
    }

    fn sourcing(s: &str) -> CheckSpec {
        CheckSpec {
            filename: "dir/myscript".to_string(),
            check_sourced: true,
            ..script(s)
        }
    }

    #[test]
    fn prop_readsRcFile() {
        assert_eq!(
            check_with_rc(|| "disable=2086", script("#!/bin/sh\necho $1")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessRc() {
        assert_eq!(
            check_with_rc(|| "shell=ksh\n", script("#!/bin/bash\ntrue|&")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_kshCoprocessDirectiveOverridesRc() {
        assert_eq!(
            check_with_rc(
                || "shell=bash\n",
                script("#!/bin/bash\n#shellcheck shell=ksh\ntrue|&")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_canUseNoRC() {
        let spec = CheckSpec {
            ignore_rc: true,
            ..script("#!/bin/sh\necho $1")
        };
        assert_eq!(check_with_rc(|| "disable=2086", spec), vec![2086]);
    }

    #[test]
    fn prop_NoRCWontLookAtFile() {
        let spec = CheckSpec {
            ignore_rc: true,
            ..script("#!/bin/sh\necho $1")
        };
        assert_eq!(check_with_rc(|| panic!("Fail"), spec), vec![2086]);
    }

    #[test]
    fn prop_brokenRcGetsWarning() {
        assert_eq!(
            check_with_rc(|| "rofl", script("#!/bin/sh\necho $1")),
            vec![1134, 2086]
        );
    }

    #[test]
    fn prop_unknownRcDirectiveGetsWarning() {
        assert_eq!(
            check_with_rc(|| "foo=bar", script("#!/bin/sh\necho $1")),
            vec![1107, 2086]
        );
    }

    #[test]
    fn a_script_level_disable_drops_rc_notes_and_problems() {
        // `isScriptLevelDisabled`: the rc file's own `disable=` and the
        // script's both cover what the rc file reported.
        assert_eq!(
            check_with_rc(|| "disable=SC1107\nfoo=bar", script("#!/bin/sh\necho $1")),
            vec![2086]
        );
        assert_eq!(
            check_with_rc(
                || "foo=bar",
                script("#!/bin/sh\n# shellcheck disable=SC1107\necho $1")
            ),
            vec![2086]
        );
        assert_eq!(
            check_with_rc(
                || "foo bar",
                script("#!/bin/sh\n# shellcheck disable=SC1134\necho $1")
            ),
            vec![2086]
        );
        // A script that does not parse drops the notes but no problem.
        assert_eq!(
            check_with_rc(|| "foo=bar", script("#!/bin/sh\necho $1\nif\n")),
            vec![1072, 1073]
        );
        assert_eq!(
            check_with_rc(|| "disable=SC1017\r\n", script("#!/bin/sh\necho $1\nif\n")),
            vec![1017, 1072, 1073]
        );
    }

    #[test]
    fn prop_canEnableOptionalsWithRc() {
        assert_eq!(
            check_with_rc(
                || "enable=avoid-nullary-conditions",
                script("#!/bin/sh\n[ \"$1\" ]")
            ),
            vec![2244]
        );
    }

    #[test]
    fn prop_rcCanAllowExternalSources() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=true",
                &[("resolved/mylib", "echo $1")],
                |script, external, _, name| {
                    assert_eq!(
                        (script, external, name),
                        ("dir/myscript", Some(true), "mylib")
                    );
                    "resolved/mylib".to_string()
                },
                sourcing("#!/bin/bash\nsource mylib"),
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_rcCanDenyExternalSources() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=false",
                &[("resolved/mylib", "echo $1")],
                |script, external, _, name| {
                    assert_eq!(
                        (script, external, name),
                        ("dir/myscript", Some(false), "mylib")
                    );
                    "resolved/mylib".to_string()
                },
                sourcing("#!/bin/bash\nsource mylib"),
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_rcCanLeaveExternalSourcesUnspecified() {
        assert_eq!(
            check_with_rc_includes(
                || "",
                &[("resolved/mylib", "echo $1")],
                |script, external, _, name| {
                    assert_eq!((script, external, name), ("dir/myscript", None, "mylib"));
                    "resolved/mylib".to_string()
                },
                sourcing("#!/bin/bash\nsource mylib"),
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_fileCanDisableExternalSources() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=true",
                &[("withExternal", "echo $1"), ("withoutExternal", "_=`foo`")],
                |script, external, _, name| {
                    match (script, external, name) {
                        ("dir/myscript", Some(true), "withExternal")
                        | ("dir/myscript", Some(false), "withoutExternal") => name.to_string(),
                        unexpected => panic!("Unexpected {unexpected:?}"),
                    }
                },
                sourcing(
                    "#!/bin/bash\ntrue\nsource withExternal\n# shellcheck external-sources=false\nsource withoutExternal"
                ),
            ),
            vec![2006, 2086]
        );
    }

    #[test]
    fn prop_fileCannotEnableExternalSources2() {
        assert_eq!(
            check_with_rc_includes(
                || "external-sources=false",
                &[("foo", "true")],
                |script, external, _, name| {
                    assert_eq!(
                        (script, external, name),
                        ("dir/myscript", Some(false), "foo")
                    );
                    "foo".to_string()
                },
                sourcing("#!/bin/bash\n# shellcheck external-sources=true\nsource foo"),
            ),
            vec![1144]
        );
    }

    #[test]
    fn prop_rcCanSuppressEarlyProblems1() {
        assert_eq!(
            check_with_rc(|| "disable=1071", script("#!/usr/bin/python\necho $1")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_rcCanSuppressEarlyProblems2() {
        assert_eq!(
            check_with_rc(|| "disable=1104", script("!/bin/bash\necho 'hello world'")),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_rcCanSuppressDfa() {
        assert_eq!(
            check_with_rc(
                || "extended-analysis=false",
                script("#!/bin/sh\nexit; foo;")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_fileCanSuppressDfa() {
        assert_eq!(
            check_with_rc(
                || "",
                script("#!/bin/sh\n# shellcheck extended-analysis=false\nexit; foo;")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_fileWinsWhenSuppressingDfa1() {
        assert_eq!(
            check_with_rc(
                || "extended-analysis=true",
                script("#!/bin/sh\n# shellcheck extended-analysis=false\nexit; foo;")
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_fileWinsWhenSuppressingDfa2() {
        assert_eq!(
            check_with_rc(
                || "extended-analysis=false",
                script("#!/bin/sh\n# shellcheck extended-analysis=true\nexit; foo;")
            ),
            vec![2317]
        );
    }

    #[test]
    fn prop_flagWinsWhenSuppressingDfa1() {
        let spec = CheckSpec {
            extended_analysis: Some(ExtendedAnalysisMode::Full),
            ..script("#!/bin/sh\n# shellcheck extended-analysis=none\nexit; foo;")
        };
        assert_eq!(
            check_with_rc(|| "extended-analysis=false", spec),
            vec![2317]
        );
    }

    #[test]
    fn prop_flagWinsWhenSuppressingDfa2() {
        let spec = CheckSpec {
            extended_analysis: Some(ExtendedAnalysisMode::None),
            ..script("#!/bin/sh\n# shellcheck extended-analysis=full\nexit; foo;")
        };
        assert_eq!(
            check_with_rc(|| "extended-analysis=true", spec),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn shell_accepts_an_added_dialect() {
        assert_eq!(
            check_with_rc(|| "shell=posh", script("[[ -n $1 ]]")),
            vec![3010]
        );
        assert_eq!(
            check_with_rc(|| "shell=bash", script("[[ -n $1 ]]")),
            Vec::<i64>::new()
        );
    }

    fn check_file(filename: &str, script: &str) -> Vec<i64> {
        check_with_spec(
            &[],
            &CheckSpec {
                filename: filename.to_string(),
                script: script.to_string(),
                ..CheckSpec::default()
            },
        )
    }

    #[test]
    fn prop_deducesTypeFromExtension() {
        assert_eq!(check_file("file.ksh", "(( 3.14 ))"), Vec::<i64>::new());
    }

    #[test]
    fn prop_deducesTypeFromExtension2() {
        assert_eq!(check_file("file.bash", "(( 3.14 ))"), vec![2079]);
    }

    #[test]
    fn prop_deducesTypeFromEnvrcExtension() {
        assert_eq!(check_file(".envrc", "(( 3.14 ))"), vec![2079]);
    }

    #[test]
    fn prop_canDisableShebangWarning() {
        assert_eq!(
            check_file("file.sh", "#shellcheck disable=SC2148\nfoo"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_warnsButIgnoresLeadingCommentWithFilename() {
        assert_eq!(
            check_file(
                "file.sh",
                "# /usr/bin/python is an interpreter\n/usr/bin/python \"$@\""
            ),
            vec![1113, 2148]
        );
    }

    #[test]
    fn prop_canIgnoreLeadingFormatWarning1() {
        assert_eq!(
            check_file(
                "file.sh",
                "# /usr/bin/python is an interpreter\n# shellcheck disable=SC1113\n/usr/bin/python \"$@\""
            ),
            vec![2148]
        );
    }

    // This technically avoids the warning, but either way
    #[test]
    fn prop_canIgnoreLeadingFormatWarning2() {
        assert_eq!(
            check_file(
                "file.sh",
                "# shellcheck disable=SC1113\n# /usr/bin/python is an interpreter\n/usr/bin/python \"$@\""
            ),
            vec![2148]
        );
    }

    #[test]
    fn prop_canIgnoreLeadingFormatWarning3() {
        assert_eq!(
            check_file(
                "file.sh",
                "# /etc/profile -- Shell Initialization\n# shellcheck disable=SC1113 shell=sh\nVAR=VALUE\nexport VAR\n"
            ),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_onlyFirstLineCanTriggerMissingBangWarning() {
        assert_eq!(
            check_file(
                "file.sh",
                "# shell init file\n# /etc/profile is my name and init is my game\n echo 'Hello World' >&2\n"
            ),
            vec![2148]
        );
    }

    #[test]
    fn prop_bangInLeadingCommentIsNotShebang() {
        assert_eq!(
            check_file(
                "file.bash",
                "# Notes:\n#  ! python is needed for the helper\necho $1\n"
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_stillWarnsAboutSpacedShebangAfterComment() {
        assert_eq!(
            check_file("file.sh", "# Copyright\n#  !/bin/sh\necho b\n"),
            vec![1115, 1128]
        );
    }

    #[test]
    fn the_lines_before_the_shebang_can_end_with_carriage_returns() {
        for before in ["# Copyright\r\n", "\r\n"] {
            let script = format!("{before}#!/bin/sh\r\necho b\n");
            assert_eq!(check_file("-", &script), [1017, 1017, 1128], "{script:?}");
        }
        assert_eq!(
            check_file("file.sh", "# Copyright\r\necho b\n"),
            [1017, 2148]
        );
    }

    /// The shell reads a comment up to the line feed. ShellCheck refuses all but the last.
    #[test]
    fn a_carriage_return_in_a_directive_ends_nothing() {
        for (before, codes) in [
            ("# shellcheck disable=2154\r)\n", &[1017, 2086, 2148][..]),
            (
                "# shellcheck disable=2154 # a\rb\r\n",
                &[1017, 1017, 2086, 2148][..],
            ),
            // The shebang ends what is above it, the directive too.
            (
                "# shellcheck disable=2154\r)\n#!/bin/sh\n",
                &[1017, 1128, 2086, 2154],
            ),
            ("# shellcheck disable=2154\r\n", &[1017, 2086, 2148][..]),
        ] {
            let script = format!("{before}echo $x\n");
            assert_eq!(check_file("-", &script), codes, "{script:?}");
        }
    }

    #[test]
    fn prop_canDisableAllWarnings() {
        assert_eq!(
            check_file(
                "file.sh",
                "#!/bin/sh\necho $1\n#shellcheck disable=all\necho `echo $1`"
            ),
            vec![2086]
        );
    }

    #[test]
    fn prop_canDisableParseErrors() {
        assert_eq!(
            check_file("file.sh", "#shellcheck disable=SC1073,SC1072,SC2148\n()"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_shExtensionDoesntMatter() {
        assert_eq!(check_file("file.sh", "echo 'hello world'"), vec![2148]);
    }

    #[test]
    fn prop_canEnableOptionalsWithSpec() {
        assert_eq!(
            check_with_spec(
                &[],
                &CheckSpec {
                    filename: "file.sh".to_string(),
                    script: "#!/bin/sh\n[ \"$1\" ]".to_string(),
                    optional_checks: vec!["avoid-nullary-conditions".to_string()],
                    ..CheckSpec::default()
                }
            ),
            vec![2244]
        );
    }

    #[test]
    fn prop_optionIncludes1() {
        assert_eq!(
            check_option_includes(Some(&[2080]), "#!/bin/sh\n var='a b'\n echo $var"),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn prop_optionIncludes2() {
        assert_eq!(
            check_option_includes(Some(&[2086]), "#!/bin/sh\n var='a b'\n echo $var"),
            vec![2086]
        );
    }

    #[test]
    fn prop_optionIncludes3() {
        assert_eq!(
            check_option_includes(None, "#!/bin/sh\n var='a b'\n echo $var"),
            vec![2086]
        );
    }

    #[test]
    fn prop_optionIncludes4() {
        assert_eq!(
            check_option_includes(
                Some(&[2154]),
                "#!/bin/sh\n var='a b'\n echo $var\n echo $bar"
            ),
            vec![2154]
        );
    }

    #[test]
    fn prop_hereDocsAreParsedWithoutTrailingLinefeed() {
        assert!(check("cat << eof").contains(&1044));
    }

    #[test]
    fn prop_hereDocsWillHaveParsedIndices() {
        assert_eq!(
            check("#!/bin/bash\nmy_array=(a b)\ncat <<EOF >> ./test\n $(( 1 + my_array[1] ))\nEOF"),
            Vec::<i64>::new()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text about `((..))` in another comment says nothing about what failed.
    #[test]
    fn only_the_construct_that_failed_makes_an_error_arithmetic() {
        let note = |code, message: &str| ParseNote {
            start: Position::default(),
            end: Position::default(),
            severity: Severity::ErrorC,
            code,
            message: message.into(),
        };
        for (code, construct, expected) in [
            (
                1073,
                "Couldn't parse this $((..)) expression.",
                "Incomplete arithmetic",
            ),
            (1134, "Bad value `((..))'.", "Unexpected token"),
        ] {
            let failure = note(1072, "Fix any mentioned problems and try again.");
            let mut notes = vec![note(code, construct), failure];
            clarify_parse_errors(&mut notes);
            assert!(notes[1].message.starts_with(expected), "{code}: {notes:?}");
        }
    }

    use crate::facts::context::INJECTED_DATAFLOW_ERROR;
    use crate::facts::control_flow::InternalError;
    use crate::interface::ExtendedAnalysisMode;

    #[test]
    fn annotation_ignores_equals_the_plain_climb() {
        use crate::script::tree::Annotation;
        use crate::script::tree::InnerToken;
        let params = crate::test_support::params_for(
            "# shellcheck disable=SC2034\n\
             f() {\n\
               # shellcheck disable=SC2086\n\
               { echo $a; x=1\n\
                 # shellcheck disable=SC2154,SC2016\n\
                 echo '$b' $c; }\n\
               echo $d\n\
             }\n\
             # shellcheck disable=SC2046\n\
             echo $(ls) $e\n",
        );
        let climb = |id, code| {
            let mut cur = id;
            while let Some(&pid) = params.parent_map.get(&cur) {
                if let Some(tok) = params.id_map.get(&pid)
                    && let InnerToken::T_Annotation { annotations, .. } = &*tok.inner
                    && annotations.iter().any(|a| {
                        matches!(a, Annotation::DisableComment(from, to) if code >= *from && code < *to)
                    })
                {
                    return true;
                }
                cur = pid;
            }
            false
        };
        let mut silencers = Silencers::default();
        let (mut ignored, mut reported) = (0, 0);
        for _ in 0..2 {
            for &id in params.id_map.keys() {
                for code in [2016, 2034, 2046, 2086, 2154, 2155] {
                    let expected = climb(id, code);
                    assert_eq!(
                        annotation_ignores(&params, &mut silencers, id, code, true),
                        expected,
                        "{id:?} SC{code}"
                    );
                    if expected {
                        ignored += 1;
                    } else {
                        reported += 1;
                    }
                }
            }
        }
        assert!(ignored > 50 && reported > 50);
    }

    #[test]
    fn sorting_then_nub_equals_upstream_nub_then_sort() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |bound: i64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            i64::try_from(seed >> 33).unwrap_or(0) % bound
        };
        let at = |line, column| Position {
            file: String::new(),
            line,
            column,
        };
        for _ in 0..300 {
            // The values come from small ranges. Keys repeat, and comments with
            // one key differ only in their end or code.
            let comments: Vec<PositionedComment> = (0..next(40))
                .map(|_| {
                    let (line, column) = (1 + next(2), 1 + next(3));
                    PositionedComment {
                        start: at(line, column),
                        end: at(line, column + next(2)),
                        comment: Comment {
                            severity: Severity::WarningC,
                            code: 2000 + next(2),
                            message: String::new(),
                        },
                        fix: None,
                    }
                })
                .collect();
            let mut upstream: Vec<PositionedComment> = Vec::new();
            for pc in &comments {
                if !upstream.contains(pc) {
                    upstream.push(pc.clone());
                }
            }
            upstream.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
            let mut sorted = comments;
            sorted.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
            assert_eq!(nub_sorted(sorted), upstream);
        }
    }

    fn with_dataflow_error(spec: &CheckSpec) -> CheckResult {
        INJECTED_DATAFLOW_ERROR.with(|e| e.set(Some(InternalError("Missing root"))));
        let result = check_script(spec);
        INJECTED_DATAFLOW_ERROR.with(|e| e.set(None));
        result
    }

    #[test]
    fn a_dataflow_error_survives_every_filter_and_keeps_the_other_comments() {
        let script = "#!/bin/sh\necho $1\n";
        let filters = [
            CheckSpec::default(),
            CheckSpec {
                included_warnings: Some(vec![2154]),
                ..CheckSpec::default()
            },
            CheckSpec {
                excluded_warnings: vec![2086],
                ..CheckSpec::default()
            },
            CheckSpec {
                min_severity: Severity::ErrorC,
                ..CheckSpec::default()
            },
            CheckSpec {
                rc: Some(Box::new(RcDirectives {
                    annotations: vec![Annotation::DisableComment(0, 1_000_000)],
                    ..RcDirectives::default()
                })),
                ..CheckSpec::default()
            },
        ];
        for filter in filters {
            let spec = CheckSpec {
                filename: "x.sh".to_string(),
                script: script.to_string(),
                ..filter
            };
            let result = with_dataflow_error(&spec);
            assert_eq!(
                result.dataflow_error,
                Some(InternalError("Missing root")),
                "{spec:?}"
            );
            assert_eq!(result.comments, check_script(&spec).comments, "{spec:?}");
        }
        let unfiltered = with_dataflow_error(&spec("#!/bin/sh\necho $1\n"));
        assert_eq!(
            unfiltered
                .comments
                .iter()
                .map(|c| c.comment.code)
                .collect::<Vec<_>>(),
            vec![2086]
        );
    }

    #[test]
    fn no_dataflow_analysis_means_no_dataflow_error() {
        let spec = CheckSpec {
            extended_analysis: Some(ExtendedAnalysisMode::None),
            ..spec("#!/bin/sh\necho $1\n")
        };
        let result = with_dataflow_error(&spec);
        assert_eq!(result.dataflow_error, None);
        assert_eq!(check_script(&spec).dataflow_error, None);
    }

    use crate::interface::RcDirectives;
    use crate::script::parser::parse_config;
    use crate::script::tree::Annotation;

    fn spec(script: &str) -> CheckSpec {
        CheckSpec {
            filename: "s.sh".to_string(),
            script: script.to_string(),
            ..CheckSpec::default()
        }
    }

    fn codes(spec: &CheckSpec) -> Vec<i64> {
        check_script(spec)
            .comments
            .iter()
            .map(|c| c.comment.code)
            .collect()
    }

    fn with_ranges(script: &str, ranges: &[(i64, i64)]) -> CheckSpec {
        CheckSpec {
            rc: Some(Box::new(RcDirectives {
                annotations: ranges
                    .iter()
                    .map(|&(from, to)| Annotation::DisableComment(from, to))
                    .collect(),
                ..RcDirectives::default()
            })),
            ..spec(script)
        }
    }

    /// The parser, the control flow graph, the dataflow, the checks and the
    /// drop of the tree run their recursion on the heap. A script nested far
    /// deeper than this thread's stack allows still checks.
    #[test]
    fn deep_nesting_checks_in_a_small_stack() {
        const DEPTH: usize = 200;
        let n = DEPTH;
        let cases: [(&str, String, Option<usize>); 11] = [
            ("andor", "true && ".repeat(n) + "true\n", Some(0)),
            ("pipe", "true | ".repeat(n) + "true\n", Some(0)),
            ("bang", "! ".repeat(n) + "true\n", Some(0)),
            (
                "subshell",
                "( ".repeat(n) + "true" + &" )".repeat(n) + "\n",
                Some(0),
            ),
            (
                "brace",
                "{ ".repeat(n) + "true; " + &"}; ".repeat(n - 1) + "}\n",
                Some(0),
            ),
            (
                "cmdsub",
                "echo ".to_string() + &"$(".repeat(n) + "true" + &")".repeat(n) + "\n",
                Some(n + 1),
            ),
            (
                "ifs",
                "if true; then ".repeat(n) + "true; " + &"fi; ".repeat(n - 1) + "fi\n",
                Some(0),
            ),
            (
                "param",
                "echo ".to_string() + &"${a:-".repeat(n) + "x" + &"}".repeat(n) + "\n",
                None,
            ),
            (
                "arith",
                "echo $(( ".to_string() + &"1 + ".repeat(n) + "1 ))\n",
                Some(0),
            ),
            (
                "arithparen",
                "echo $(( ".to_string() + &"(".repeat(n) + "1" + &")".repeat(n) + " ))\n",
                Some(n),
            ),
            (
                "condparen",
                "[[ ".to_string() + &"( ".repeat(n) + "-n a" + &" )".repeat(n) + " ]]\n",
                None,
            ),
        ];
        // One level of every pass fits in 512 KiB.
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                for (name, body, expected) in cases {
                    let result = check_script(&spec(&format!("#!/bin/bash\n{body}")));
                    if let Some(expected) = expected {
                        assert_eq!(result.comments.len(), expected, "{name}");
                    }
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn rc_disabled_range_filters_by_membership() {
        assert_eq!(codes(&spec("echo $x\n")), vec![2148, 2154, 2086]);
        // A single code is the range [n, n+1).
        assert_eq!(
            codes(&with_ranges("echo $x\n", &[(2086, 2087)])),
            vec![2148, 2154]
        );
        // A range covers its interior (2086, 2148) and excludes its upper
        // endpoint (2154), which the next code up includes.
        assert_eq!(
            codes(&with_ranges("echo $x\n", &[(2086, 2154)])),
            vec![2154]
        );
        assert_eq!(
            codes(&with_ranges("echo $x\n", &[(2086, 2155)])),
            Vec::<i64>::new()
        );
        // `disable=all` is one range, and an enormous range is still two
        // numbers rather than a billion of them.
        assert_eq!(
            codes(&with_ranges("echo $x\n", &[(0, 1_000_000)])),
            Vec::<i64>::new()
        );
        assert_eq!(
            codes(&with_ranges("echo $x\n", &[(1000, 1_000_000_000)])),
            Vec::<i64>::new()
        );
    }

    #[test]
    fn rc_disabled_range_outranks_the_include_list() {
        // rc disables are annotations upstream, so --include cannot revive one.
        let mut spec = with_ranges("echo $x\n", &[(2086, 2087)]);
        spec.included_warnings = Some(vec![2086, 2154]);
        assert_eq!(codes(&spec), vec![2154]);
    }

    #[test]
    fn an_unparsable_rc_applies_nothing_and_becomes_sc1134() {
        let spec = CheckSpec {
            rc: Some(Box::new(parse_config(
                "/tmp/.shellcheckrc",
                "disable=all\nfoobar x",
            ))),
            ..spec("echo $x\n")
        };
        let result = check_script(&spec);
        let problem = result
            .comments
            .iter()
            .find(|c| c.comment.code == 1134)
            .expect("SC1134");
        assert_eq!(problem.comment.severity, Severity::ErrorC);
        assert_eq!(
            problem.comment.message,
            "Failed to process /tmp/.shellcheckrc, line 2: Expected '=' after directive key. \
             Fix any mentioned problems and try again."
        );
        // `parseProblemAt (errorPos err)`: in the rc file, where it failed.
        assert_eq!(problem.start.file, "/tmp/.shellcheckrc");
        assert_eq!((problem.start.line, problem.start.column), (2, 7));
        assert_eq!((problem.end.line, problem.end.column), (2, 7));
        // Its file sorts before the script's, and it is filterable like any
        // other comment.
        assert_eq!(codes(&spec), vec![1134, 2148, 2154, 2086]);
        let excluded = CheckSpec {
            excluded_warnings: vec![1134],
            ..spec
        };
        assert_eq!(codes(&excluded), vec![2148, 2154, 2086]);
    }

    #[test]
    fn an_unparsable_rc_is_reported_even_when_the_script_does_not_parse() {
        let spec = CheckSpec {
            rc: Some(Box::new(parse_config("rc", "shell="))),
            ..spec("if true\n")
        };
        let result = check_script(&spec);
        let problem = result
            .comments
            .iter()
            .find(|c| c.comment.code == 1134)
            .expect("SC1134");
        // An empty suggestion leaves the double space the oracle prints.
        assert_eq!(
            problem.comment.message,
            "Failed to process rc, line 1:  Fix any mentioned problems and try again."
        );
        assert!(result.comments.iter().any(|c| c.comment.code == 1072));
    }
}
