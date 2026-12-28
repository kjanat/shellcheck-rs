//! Where the last command of each pipeline runs: `echo a | read -r x` leaves `x` empty in the shells
//! that start a child for `read`.
use crate::analyzer_lib::get_command_name;
use crate::analyzer_lib::is_option_set;
use crate::analyzer_lib::option_switch;
use crate::analyzer_lib::shebang_has_short_flag;
use crate::ast::Id;
use crate::ast::InnerToken;
use crate::ast::Token;
use crate::ast_lib::always_runs_what_it_holds;
use crate::ast_lib::oversimplify;
use crate::dialect::Dialect;
use crate::idhash::IdSet;

/// Which pipelines run their last command in the shell itself.
#[derive(Debug, Clone, Default)]
pub struct LastCommands {
    /// Whether the shell does so, by itself or with `shopt -s lastpipe` anywhere in the script.
    in_the_shell: bool,
    /// The pipelines that start a child for it after all.
    in_a_child: IdSet<Id>,
}

impl LastCommands {
    /// Reads the options of the script.
    #[must_use]
    pub fn of(dialect: Dialect, root: &Token) -> Self {
        if dialect.runs_the_last_command_of_a_pipeline_itself() {
            return Self::all();
        }
        if !dialect.has_shopt() || !is_option_set("lastpipe", None, root) {
            return Self::default();
        }
        Self {
            in_the_shell: true,
            in_a_child: Walk::default().run(root),
        }
    }

    /// Every last command runs in the shell itself.
    #[must_use]
    pub fn all() -> Self {
        Self {
            in_the_shell: true,
            in_a_child: IdSet::default(),
        }
    }

    /// Whether the shell itself runs the last command of the `T_Pipeline`.
    #[must_use]
    pub fn run_in_the_shell(&self, pipeline: Id) -> bool {
        self.in_the_shell && !self.in_a_child.contains(&pipeline)
    }
}

/// How often a token can run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Runs {
    Once,
    /// It can come round again.
    InALoop,
    /// A call from anywhere can run it.
    InAFunction,
}

/// Where a token stands in the script.
#[derive(Clone, Copy)]
struct Place {
    /// The shell of the script runs it, whatever happened before.
    is_always_run: bool,
    runs: Runs,
    /// `set -m` works here. A subshell turns it off, except `$( )`.
    has_job_control: bool,
}

/// The options, read from the top of the script down.
///
/// The last command runs in a child as long as no `shopt -s lastpipe` stands above it, and with
/// `set -m`. Both count only where they are certain.
#[derive(Default)]
struct Walk {
    can_have_lastpipe: bool,
    has_job_control: bool,
    ever_ends_job_control: bool,
    in_a_child: IdSet<Id>,
    /// Those in a loop, which can come round after a `set +m` below them.
    in_a_loop: Vec<Id>,
}

impl Walk {
    fn run(mut self, root: &Token) -> IdSet<Id> {
        let mut pending = vec![(
            root,
            Place {
                is_always_run: true,
                runs: Runs::Once,
                has_job_control: true,
            },
        )];
        while let Some((t, place)) = pending.pop() {
            let from = pending.len();
            self.visit(t, place, &mut pending);
            pending[from..].reverse();
        }
        if !self.ever_ends_job_control {
            self.in_a_child.extend(self.in_a_loop);
        }
        self.in_a_child
    }

    fn visit<'a>(&mut self, t: &'a Token, place: Place, pending: &mut Vec<(&'a Token, Place)>) {
        let mut inside = Place {
            is_always_run: place.is_always_run && always_runs_what_it_holds(t),
            ..place
        };
        match &*t.inner {
            InnerToken::T_Script { shebang, .. } => {
                if let InnerToken::T_Literal(line) = &*shebang.inner {
                    self.has_job_control |= shebang_has_short_flag(line, 'm');
                }
            }
            // The command that reads the file, and then what is in there.
            InnerToken::T_SourceCommand { included, .. } => {
                pending.push((included, place));
                return;
            }
            InnerToken::T_Pipeline { commands, .. } => {
                if let [leading @ .., last] = &commands[..] {
                    let has_a_child = !leading.is_empty() && self.starts_a_child(t.id(), place);
                    let in_a_child = Place {
                        has_job_control: false,
                        ..inside
                    };
                    pending.extend(leading.iter().map(|command| (command, in_a_child)));
                    pending.push((last, if has_a_child { in_a_child } else { place }));
                }
                return;
            }
            InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                self.switch(t, place);
            }
            InnerToken::T_Function { .. } | InnerToken::T_BatsTest { .. } => {
                inside.runs = Runs::InAFunction;
            }
            InnerToken::T_WhileExpression { .. }
            | InnerToken::T_UntilExpression { .. }
            | InnerToken::T_ForIn { .. }
            | InnerToken::T_ForArithmetic { .. }
            | InnerToken::T_SelectIn { .. } => {
                if place.runs == Runs::Once {
                    inside.runs = Runs::InALoop;
                }
            }
            InnerToken::T_Subshell(_)
            | InnerToken::T_Backgrounded(_)
            | InnerToken::T_ProcSub { .. }
            | InnerToken::T_CoProcBody(_)
            | InnerToken::T_KshCoprocess(_) => inside.has_job_control = false,
            _ => {}
        }
        t.inner
            .for_each_child(|child| pending.push((child, inside)));
    }

    fn starts_a_child(&mut self, pipeline: Id, place: Place) -> bool {
        let has_job_control = self.has_job_control && place.has_job_control;
        match place.runs {
            Runs::InAFunction => false,
            Runs::InALoop => {
                if has_job_control {
                    self.in_a_loop.push(pipeline);
                }
                false
            }
            Runs::Once => {
                let starts_one = has_job_control || !self.can_have_lastpipe;
                if starts_one {
                    self.in_a_child.insert(pipeline);
                }
                starts_one
            }
        }
    }

    fn switch(&mut self, command: &Token, place: Place) {
        let name = get_command_name(command);
        // What these run is unknown, and so is a word that the shell expands.
        let can_do_both = matches!(name.as_deref(), None | Some("eval" | "source" | "."))
            || matches!(name.as_deref(), Some("set" | "shopt"))
                && oversimplify(command).iter().any(|word| word.contains('$'));
        match option_switch(command, "lastpipe", None) {
            Some(false) if place.is_always_run => self.can_have_lastpipe = false,
            Some(true) => self.can_have_lastpipe = true,
            _ => self.can_have_lastpipe |= can_do_both,
        }
        match option_switch(command, "monitor", Some('m')) {
            Some(true) if place.is_always_run => self.has_job_control = true,
            Some(true) => {}
            switched if switched == Some(false) || can_do_both => {
                self.has_job_control = false;
                self.ever_ends_job_control = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::shells_with;

    /// Whether `x` is empty after the pipeline, which SC2031 is about.
    fn loses(script: &str) -> bool {
        !shells_with("bash", 2031, script).is_empty()
    }

    /// Bash and brush print an empty line for each that loses `x`. In the others they can print `a`.
    #[test]
    fn a_pipeline_above_lastpipe_or_under_set_m_ends_in_a_child() {
        const READ: &str = "echo a | read -r x; echo \"$x\"";
        const ON: &str = "shopt -s lastpipe";
        for (script, expected) in [
            (format!("{ON}; {READ}"), false),
            (format!("{READ}; {ON}"), true),
            (format!("{ON}; shopt -u lastpipe; {READ}"), true),
            (
                format!("{ON}; if a; then shopt -u lastpipe; fi; {READ}"),
                false,
            ),
            (format!("{ON}; set -m; {READ}"), true),
            (format!("{ON}; set -o monitor; {READ}"), true),
            (format!("{ON}; set -em; {{ {READ}; }}"), true),
            (format!("{ON}; set -m; set +m; {READ}"), false),
            (format!("{ON}; set -m; set +o monitor; {READ}"), false),
            (format!("{ON}; set -m; ({READ})"), false),
            (format!("{ON}; set -m; y=$({READ}); echo \"$y\""), true),
            (format!("{ON}; set -m; for i in 1 2; do {READ}; done"), true),
            (
                format!("{ON}; set -m; for i in 1 2; do {READ}; set +m; done"),
                false,
            ),
            // `f` can be called after the option is set.
            (format!("f() {{ {READ}; }}; {ON}; f"), false),
            (format!("while a; do {READ}; {ON}; done"), false),
            (format!("eval \"$1\"; {READ}; {ON}"), false),
            (format!("shopt -s \"$1\"; {READ}; {ON}"), false),
            (format!("f() {{ {ON}; }}; f; {READ}"), false),
        ] {
            assert_eq!(
                loses(&format!("#!/bin/bash\n{script}")),
                expected,
                "{script}"
            );
        }
        assert!(loses(&format!("#!/bin/bash -m\n{ON}; {READ}")));
    }
}
