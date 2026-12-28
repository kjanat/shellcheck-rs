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
use crate::ast_lib::script_shebang;
use crate::dialect::Dialect;
use crate::idhash::IdSet;
use std::cell::OnceCell;
use std::collections::HashSet;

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
            in_a_child: Walk::new(root).run(),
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
    /// The shell or the subshell around it runs it, whatever happened before.
    is_always_run: bool,
    runs: Runs,
}

/// The options of a shell at one place. A child starts with a copy, and its changes end with it.
#[derive(Clone, Copy, Default)]
struct Options {
    can_have_lastpipe: bool,
    has_job_control: bool,
    ever_ends_job_control: bool,
}

enum Step<'a> {
    Visit(&'a Token, Place),
    /// A command that a child runs.
    Child(&'a Token, Place),
    /// The end of a child, or of a function with this name, and what was there before it.
    End {
        function: Option<&'a str>,
        before: Options,
        /// The length of [`Walk::in_a_loop`].
        in_a_loop: usize,
    },
}

/// The options, read from the top of the script down.
///
/// The last command runs in a child as long as no `shopt -s lastpipe` stands above it, and with
/// `set -m`. Both count only where they are certain.
struct Walk<'a> {
    root: &'a Token,
    options: Options,
    /// The words of the script, which the name of a function that never runs is not in.
    words: OnceCell<HashSet<&'a str>>,
    in_a_child: IdSet<Id>,
    /// Those in a loop, which can come round after a `set +m` below them.
    in_a_loop: Vec<Id>,
}

impl<'a> Walk<'a> {
    fn new(root: &'a Token) -> Self {
        let has_job_control =
            script_shebang(root).is_some_and(|line| shebang_has_short_flag(line, 'm'));
        Self {
            root,
            options: Options {
                has_job_control,
                ..Options::default()
            },
            words: OnceCell::new(),
            in_a_child: IdSet::default(),
            in_a_loop: Vec::new(),
        }
    }

    fn run(mut self) -> IdSet<Id> {
        let place = Place {
            is_always_run: true,
            runs: Runs::Once,
        };
        let mut pending = vec![Step::Visit(self.root, place)];
        while let Some(step) = pending.pop() {
            let from = pending.len();
            match step {
                Step::Visit(t, place) => self.visit(t, place, &mut pending),
                Step::Child(t, place) => {
                    let end = self.end_of(None);
                    self.options.has_job_control = false;
                    let inside = Place {
                        is_always_run: true,
                        ..place
                    };
                    pending.extend([Step::Visit(t, inside), end]);
                }
                Step::End {
                    function,
                    before,
                    in_a_loop,
                } => {
                    if function.is_none_or(|name| !self.has_word(name)) {
                        if self.options.ever_ends_job_control && !before.ever_ends_job_control {
                            self.in_a_loop.truncate(in_a_loop);
                        }
                        self.options = before;
                    }
                }
            }
            pending[from..].reverse();
        }
        if !self.options.ever_ends_job_control {
            self.in_a_child.extend(self.in_a_loop);
        }
        self.in_a_child
    }

    /// Whether `name` is a word of the script, or stands in one, as in `trap 'f; g' EXIT`.
    fn has_word(&self, name: &str) -> bool {
        let words = self.words.get_or_init(|| {
            let mut words = HashSet::new();
            let mut pending = vec![self.root];
            while let Some(t) = pending.pop() {
                if let InnerToken::T_Literal(text)
                | InnerToken::T_SingleQuoted(text)
                | InnerToken::T_DollarSingleQuoted(text) = &*t.inner
                {
                    words.extend(text.split(|c: char| c.is_whitespace() || ";&|(){}".contains(c)));
                }
                t.inner.for_each_child(|child| pending.push(child));
            }
            words
        });
        words.contains(name)
    }

    const fn end_of(&self, function: Option<&'a str>) -> Step<'a> {
        Step::End {
            function,
            before: self.options,
            in_a_loop: self.in_a_loop.len(),
        }
    }

    fn visit(&mut self, t: &'a Token, place: Place, pending: &mut Vec<Step<'a>>) {
        let mut inside = Place {
            is_always_run: place.is_always_run && always_runs_what_it_holds(t),
            ..place
        };
        let mut end = None;
        match &*t.inner {
            // The command that reads the file, and then what is in there.
            InnerToken::T_SourceCommand { included, .. } => {
                pending.push(Step::Visit(included, place));
                return;
            }
            InnerToken::T_Pipeline { commands, .. } => {
                if let [leading @ .., last] = &commands[..] {
                    let has_a_child = !leading.is_empty() && self.starts_a_child(t.id(), place);
                    let last_child = has_a_child.then_some(last);
                    for command in leading.iter().chain(last_child) {
                        pending.push(Step::Child(command, place));
                    }
                    if !has_a_child {
                        pending.push(Step::Visit(last, place));
                    }
                }
                return;
            }
            InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                self.switch(t, place);
            }
            InnerToken::T_Function { name, .. } => {
                inside.runs = Runs::InAFunction;
                end = Some(self.end_of(Some(name)));
            }
            InnerToken::T_BatsTest { .. } => inside.runs = Runs::InAFunction,
            // The commands in `$( )` keep `set -m`.
            InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => {
                end = Some(self.end_of(None));
                inside.is_always_run = true;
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
            | InnerToken::T_KshCoprocess(_) => {
                end = Some(self.end_of(None));
                self.options.has_job_control = false;
                inside.is_always_run = true;
            }
            _ => {}
        }
        t.inner
            .for_each_child(|child| pending.push(Step::Visit(child, inside)));
        pending.extend(end);
    }

    fn starts_a_child(&mut self, pipeline: Id, place: Place) -> bool {
        let has_job_control = self.options.has_job_control;
        match place.runs {
            Runs::InAFunction => false,
            Runs::InALoop => {
                if has_job_control {
                    self.in_a_loop.push(pipeline);
                }
                false
            }
            Runs::Once => {
                let starts_one = has_job_control || !self.options.can_have_lastpipe;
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
            Some(false) if place.is_always_run => self.options.can_have_lastpipe = false,
            Some(true) => self.options.can_have_lastpipe = true,
            _ => self.options.can_have_lastpipe |= can_do_both,
        }
        match option_switch(command, "monitor", Some('m')) {
            Some(true) if place.is_always_run => self.options.has_job_control = true,
            Some(true) => {}
            switched if switched == Some(false) || can_do_both => {
                self.options.has_job_control = false;
                self.options.ever_ends_job_control = true;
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
            // What a child switches ends with it.
            (format!("{ON}; set -m; (set +m); {READ}"), true),
            (format!("{ON}; set -m; y=$(set +m); {READ}"), true),
            (format!("{ON}; set -m; set +m | cat; {READ}"), true),
            (format!("{ON}; set -m; cat | set +m; {READ}"), true),
            (format!("{ON}; set -m; {{ set +m; }} & wait; {READ}"), true),
            (
                format!("{ON}; set -m; for i in 1 2; do (set +m); {READ}; done"),
                true,
            ),
            (format!("{ON}; (shopt -u lastpipe); {READ}"), false),
            (format!("{ON}; (shopt -u lastpipe; {READ})"), true),
            (format!("{ON}; (set -m; {READ})"), true),
            (format!("(shopt -s lastpipe); {READ}"), true),
            (format!("{ON}; set -m; f() {{ set +m; }}; {READ}"), true),
            (format!("{ON}; set -m; f() {{ set +m; }}; f; {READ}"), false),
            (
                format!("{ON}; set -m; f() {{ set +m; }}; trap 'f; a' INT; {READ}"),
                false,
            ),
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
