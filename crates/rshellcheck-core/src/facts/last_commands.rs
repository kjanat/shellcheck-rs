//! Where the last command of each pipeline runs: `echo a | read -r x` leaves `x` empty in the shells
//! that start a child for `read`.
use crate::facts::places::always_runs_what_it_holds;
use crate::facts::set_and_shopt::is_option_set;
use crate::facts::set_and_shopt::option_switch;
use crate::facts::set_and_shopt::shebang_has_short_flag;
use crate::idhash::IdSet;
use crate::script::commands::get_command_name;
use crate::script::literals::get_literal_string;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::script::which_shell::script_shebang;
use crate::shells::dialect::Dialect;
use crate::shells::feature::Feature;
use std::collections::HashMap;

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
        if dialect.has(Feature::LastCommandOfAPipelineInTheShell) {
            return Self::all();
        }
        if !dialect.has(Feature::Shopt) || !is_option_set(dialect, "lastpipe", None, root) {
            return Self::default();
        }
        Self {
            in_the_shell: true,
            in_a_child: Walk::new(dialect, root).run(root),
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

/// What the script or a function has switched so far. A child starts with a copy, and its changes end
/// with it.
#[derive(Clone, Copy, Default)]
struct Options {
    can_have_lastpipe: Option<bool>,
    has_job_control: Option<bool>,
    ever_ends_job_control: bool,
}

impl Options {
    /// What happens after `self`. Only a change that is certain can start a child for a command.
    fn then(self, next: Self, is_certain: bool) -> Self {
        let counts = |starts_a_child: bool| move |to: &bool| is_certain || *to != starts_a_child;
        let has_lastpipe = next.can_have_lastpipe.filter(counts(false));
        let has_job_control = next.has_job_control.filter(counts(true));
        Self {
            can_have_lastpipe: has_lastpipe.or(self.can_have_lastpipe),
            has_job_control: has_job_control.or(self.has_job_control),
            ever_ends_job_control: self.ever_ends_job_control || next.ever_ends_job_control,
        }
    }
}

enum Step<'a> {
    /// Run the command that has these words.
    Run(&'a Token, &'a [Token], Place),
    Visit(&'a Token, Place),
    /// A command that a child runs.
    Child(&'a Token, Place),
    /// The end of a child, and what was there before it.
    End {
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
    dialect: Dialect,
    options: Options,
    /// The bodies of each function.
    functions: HashMap<&'a str, Vec<&'a Token>>,
    /// What a call of each function switches, once it is known.
    switched_by: HashMap<&'a str, Options>,
    in_a_child: IdSet<Id>,
    /// Those in a loop, which can come round after a `set +m` below them.
    in_a_loop: Vec<Id>,
}

impl<'a> Walk<'a> {
    fn new(dialect: Dialect, root: &'a Token) -> Self {
        let has_job_control =
            script_shebang(root).is_some_and(|line| shebang_has_short_flag(line, 'm'));
        let mut functions: HashMap<_, Vec<_>> = HashMap::new();
        let mut pending = vec![root];
        while let Some(t) = pending.pop() {
            if let InnerToken::T_Function { name, body, .. } = &*t.inner {
                functions.entry(name.as_str()).or_default().push(body);
            }
            t.inner.for_each_child(|child| pending.push(child));
        }
        Self {
            dialect,
            options: Options {
                has_job_control: Some(has_job_control),
                ..Options::default()
            },
            functions,
            switched_by: HashMap::new(),
            in_a_child: IdSet::default(),
            in_a_loop: Vec::new(),
        }
    }

    fn run(mut self, root: &'a Token) -> IdSet<Id> {
        let place = Place {
            is_always_run: true,
            runs: Runs::Once,
        };
        self.walk(root, place);
        if !self.options.ever_ends_job_control {
            self.in_a_child.extend(self.in_a_loop);
        }
        self.in_a_child
    }

    fn walk(&mut self, root: &'a Token, place: Place) {
        let mut pending = vec![Step::Visit(root, place)];
        while let Some(step) = pending.pop() {
            let from = pending.len();
            match step {
                Step::Visit(t, place) => self.visit(t, place, &mut pending),
                Step::Run(t, words, place) => {
                    self.switch(t, place);
                    self.call(words, place);
                }
                Step::Child(t, place) => {
                    let end = self.end_of();
                    self.options.has_job_control = Some(false);
                    let inside = Place {
                        is_always_run: true,
                        ..place
                    };
                    pending.extend([Step::Visit(t, inside), end]);
                }
                Step::End { before, in_a_loop } => {
                    if self.options.ever_ends_job_control && !before.ever_ends_job_control {
                        self.in_a_loop.truncate(in_a_loop);
                    }
                    self.options = before;
                }
            }
            pending[from..].reverse();
        }
    }

    /// What a call of `function` switches.
    fn switched_by(&mut self, function: &'a str) -> Options {
        if let Some(known) = self.switched_by.get(function) {
            return *known;
        }
        // For a function that calls itself.
        self.switched_by.insert(function, Options::default());
        let bodies = self.functions.get(function).cloned().unwrap_or_default();
        let before = std::mem::take(&mut self.options);
        for body in &bodies {
            let place = Place {
                is_always_run: bodies.len() == 1 && !can_return(body),
                runs: Runs::InAFunction,
            };
            self.walk(body, place);
        }
        let switched = std::mem::replace(&mut self.options, before);
        self.switched_by.insert(function, switched);
        switched
    }

    /// The command can call a function, as `f` does and `trap 'f; g' EXIT` might.
    fn call(&mut self, words: &'a [Token], place: Place) {
        let called = words.first().and_then(get_literal_string);
        for word in words {
            for name in names_in(word) {
                let Some((&function, _)) = self.functions.get_key_value(name) else {
                    continue;
                };
                let is_certain = place.is_always_run && called.as_deref() == Some(function);
                self.options = self.options.then(self.switched_by(function), is_certain);
            }
        }
    }

    const fn end_of(&self) -> Step<'a> {
        Step::End {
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
            // The shell expands the words first.
            InnerToken::T_SimpleCommand { words, .. } if !words.is_empty() => {
                end = Some(Step::Run(t, words, place));
            }
            // A call runs it.
            InnerToken::T_Function { .. } => return,
            InnerToken::T_BatsTest { .. } => inside.runs = Runs::InAFunction,
            // The commands in `$( )` keep `set -m`.
            InnerToken::T_DollarExpansion(_) | InnerToken::T_Backticked(_) => {
                end = Some(self.end_of());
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
                end = Some(self.end_of());
                self.options.has_job_control = Some(false);
                inside.is_always_run = true;
            }
            _ => {}
        }
        t.inner
            .for_each_child(|child| pending.push(Step::Visit(child, inside)));
        pending.extend(end);
    }

    fn starts_a_child(&mut self, pipeline: Id, place: Place) -> bool {
        let has_job_control = self.options.has_job_control == Some(true);
        match place.runs {
            Runs::InAFunction => false,
            Runs::InALoop => {
                if has_job_control {
                    self.in_a_loop.push(pipeline);
                }
                false
            }
            Runs::Once => {
                let starts_one = has_job_control || self.options.can_have_lastpipe != Some(true);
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
        let or_both = |switched: Option<bool>, to| switched.or_else(|| can_do_both.then_some(to));
        let has_job_control = or_both(
            option_switch(self.dialect, command, "monitor", Some('m')),
            false,
        );
        let switched = Options {
            can_have_lastpipe: or_both(
                option_switch(self.dialect, command, "lastpipe", None),
                true,
            ),
            has_job_control,
            ever_ends_job_control: has_job_control == Some(false),
        };
        self.options = self.options.then(switched, place.is_always_run);
    }
}

/// Whether the body of a function can end before its last command.
fn can_return(body: &Token) -> bool {
    let mut found = false;
    body.visit_preorder(&mut |t| found |= get_command_name(t).as_deref() == Some("return"));
    found
}

/// The words in the text of `word`. A child runs what stands in `$( )`.
fn names_in(word: &Token) -> Vec<&str> {
    let mut names = Vec::new();
    let mut pending = vec![word];
    while let Some(t) = pending.pop() {
        match &*t.inner {
            InnerToken::T_Literal(text)
            | InnerToken::T_SingleQuoted(text)
            | InnerToken::T_DollarSingleQuoted(text) => {
                names.extend(text.split(|c: char| c.is_whitespace() || ";&|(){}".contains(c)));
            }
            InnerToken::T_DollarExpansion(_)
            | InnerToken::T_Backticked(_)
            | InnerToken::T_ProcSub { .. } => {}
            inner => inner.for_each_child(|child| pending.push(child)),
        }
    }
    names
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
            (format!("{ON}; set -m \"$({READ})\""), false),
            (format!("{ON}; set -m; set +m \"$({READ})\""), true),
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
            // A function switches where it is called.
            (format!("f() {{ set +m; }}; {ON}; set -m; f; {READ}"), false),
            (format!("f() {{ set +m; }}; {ON}; set -m; {READ}; f"), true),
            (format!("f() {{ set -m; }}; {ON}; f; {READ}"), true),
            (
                format!("f() {{ set -m; }}; {ON}; if a; then f; fi; {READ}"),
                false,
            ),
            (
                format!("f() {{ a && return; set -m; }}; {ON}; f; {READ}"),
                false,
            ),
            (
                format!("f() {{ g; }}; g() {{ set +m; }}; {ON}; set -m; f; {READ}"),
                false,
            ),
            (
                format!("f() {{ set +m; }}; {ON}; set -m; (f); {READ}"),
                true,
            ),
            (
                format!("f() {{ set +m; }}; {ON}; set -m; echo \"$(f)\"; {READ}"),
                true,
            ),
            (format!("f() ( set +m ); {ON}; set -m; f; {READ}"), true),
            (
                format!("f() {{ set +m; if a; then f; fi; }}; {ON}; set -m; f; {READ}"),
                false,
            ),
            (
                format!("f() {{ set +m; }}; {ON}; set -m; for i in 1 2; do {READ}; f; done"),
                false,
            ),
            (
                format!("f() {{ set +m; }}; g() {{ \"$@\"; }}; {ON}; set -m; g f; {READ}"),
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
