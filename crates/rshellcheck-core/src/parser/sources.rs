//! What one check asks its [`System`].
use crate::interface::ErrorMessage;
use crate::interface::System;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// The arguments of [`System::find_source`].
type Search = (String, Option<bool>, Vec<String>, String);
/// The arguments of [`System::read_file`].
type Read = (Option<bool>, String);

/// Asks a [`System`] each question once, and gives the same answer the next time. The parser can read
/// a script more than once, see [`finish_parse`](super::finish_parse). A pipe gives its text only
/// once, and a file can change in between. The answer depends on what the directives allow, so
/// that is a part of the question.
pub(super) struct AskedOnce {
    sys: Rc<dyn System>,
    found: RefCell<BTreeMap<Search, String>>,
    read: RefCell<BTreeMap<Read, Result<String, ErrorMessage>>>,
}

impl AskedOnce {
    pub(super) fn new(sys: Rc<dyn System>) -> Self {
        Self {
            sys,
            found: RefCell::default(),
            read: RefCell::default(),
        }
    }
}

/// The answer to `question`. Nothing is borrowed while `ask` runs, which is code of the caller.
fn once<Q: Ord, A: Clone>(
    answers: &RefCell<BTreeMap<Q, A>>,
    question: Q,
    ask: impl FnOnce() -> A,
) -> A {
    if let Some(answer) = answers.borrow().get(&question) {
        return answer.clone();
    }
    let answer = ask();
    answers.borrow_mut().insert(question, answer.clone());
    answer
}

impl System for AskedOnce {
    fn read_file(
        &self,
        external_sources: Option<bool>,
        file: &str,
    ) -> Result<String, ErrorMessage> {
        once(&self.read, (external_sources, file.to_string()), || {
            self.sys.read_file(external_sources, file)
        })
    }

    fn find_source(
        &self,
        current_script: &str,
        external_sources: Option<bool>,
        source_paths: &[String],
        name: &str,
    ) -> String {
        let question = (
            current_script.to_string(),
            external_sources,
            source_paths.to_vec(),
            name.to_string(),
        );
        once(&self.found, question, || {
            self.sys
                .find_source(current_script, external_sources, source_paths, name)
        })
    }
}
