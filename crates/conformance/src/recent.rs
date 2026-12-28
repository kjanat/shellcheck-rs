//! The latest answers about a script. The deviation classes ask the same of a script and its twins
//! many times, and on a script of thousands of lines each answer takes seconds.

use std::cell::RefCell;
use std::collections::VecDeque;

/// What an answer depends on: the script, the name of its file and the shell to check it for.
#[derive(PartialEq, Eq)]
struct Question {
    script: String,
    name: String,
    shell: Option<String>,
}

/// The latest `MOST` answers, oldest first.
pub struct Recent<Answer, const MOST: usize = 32>(RefCell<VecDeque<(Question, Answer)>>);

impl<Answer: Clone, const MOST: usize> Recent<Answer, MOST> {
    pub const fn new() -> Self {
        Self(RefCell::new(VecDeque::new()))
    }

    /// The answer to a question, from `ask` if it is not one of the latest. A question without an
    /// answer is asked again the next time.
    pub fn answer(
        &self,
        script: &str,
        name: &str,
        shell: Option<&str>,
        ask: impl FnOnce() -> Option<Answer>,
    ) -> Option<Answer> {
        let is_known = |(question, _): &&(Question, Answer)| {
            question.script == script && question.name == name && question.shell.as_deref() == shell
        };
        if let Some((_, answer)) = self.0.borrow().iter().find(is_known) {
            return Some(answer.clone());
        }
        let answer = ask()?;
        let mut known = self.0.borrow_mut();
        if known.len() == MOST {
            known.pop_front();
        }
        let question = Question {
            script: script.to_string(),
            name: name.to_string(),
            shell: shell.map(str::to_string),
        };
        known.push_back((question, answer.clone()));
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_asked_once_while_it_is_recent() {
        const MOST: usize = 4;
        let recent = Recent::<_, MOST>::new();
        let count = std::cell::Cell::new(0);
        let ask = |script: &str, name: &str, shell| {
            recent.answer(script, name, shell, || {
                count.set(count.get() + 1);
                Some(count.get())
            })
        };
        assert_eq!(ask("a", "x", None), Some(1));
        assert_eq!(ask("a", "x", None), Some(1));
        assert_eq!(ask("a", "x", Some("sh")), Some(2));
        assert_eq!(ask("a", "x.bash", None), Some(3));
        for n in 0..MOST {
            ask(&n.to_string(), "x", None);
        }
        assert_eq!(count.get(), 3 + MOST);
        assert_eq!(ask("a", "x", None), Some(4 + MOST));
        // Nothing is kept where there is no answer.
        assert_eq!(recent.answer("b", "x", None, || None), None);
        assert_eq!(recent.answer("b", "x", None, || Some(0)), Some(0));
    }
}
