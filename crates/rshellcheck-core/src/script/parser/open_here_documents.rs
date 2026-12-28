//! Here documents that wait for their text while the parser reads on.
//!
//! The text of a here document starts below its line. The rest of that line can open a construct
//! that ends on a later one, and the shell reads some constructs to their close first. Such a
//! construct can close over a here document of its own too, before any line gives it a text.

use super::HereDocBody;
use super::NestedText;
use super::Parser;
use super::PendingHereDoc;
use super::Position;
use crate::script::syntax_error::Construct;
use crate::shells::dialect::Dialect;

/// What a here document is whose construct closes before its text starts, as in `x=$(cat <<E)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LeftOpen {
    /// Its text is on the lines below. It comes before that of a document that waits outside.
    TextBelow,
    /// Shells that go by the same name disagree. It has the lines below if one of them can be its
    /// end, and is empty otherwise.
    TextBelowIfItEnds,
    /// It is empty, and the lines below are commands.
    Empty,
    /// It is empty, and the shell reports an error.
    EmptyWithAnError,
    /// The shell refuses the script.
    Refused,
}

/// Whether the shell reads all of the construct before the text of a here document that waits
/// outside. Otherwise the text starts at the first line feed inside, as in `(..)` and `{ ..; }`.
///
/// Run in bash 3.2 to 5.3, dash 0.5.11 to 0.5.13, busybox sh 1.32 to 1.37, ksh93 1.0.0 to 1.0.10,
/// mksh, oksh, loksh, posh, yash, zsh, bosh, osh and brush. dash and busybox sh had `$(..)` the
/// other way until 0.5.10 and 1.31. FreeBSD sh and NetBSD sh were not run, and get the answer of
/// `sh`.
const fn is_read_first(construct: Construct, dialect: Dialect) -> bool {
    match construct {
        Construct::ArithmeticExpansion
        | Construct::CommandSubstitution
        | Construct::CommandSubstitutionInBraces
        | Construct::ExtendedGlob => true,
        Construct::ProcessSubstitution => !matches!(dialect, Dialect::Ksh),
        // Also that of a `for` loop.
        Construct::ArithmeticCommand => dialect.has_arithmetic_commands(),
        // The others read a word.
        Construct::LegacyArithmeticExpansion => dialect.has_the_old_arithmetic_expansion(),
        _ => false,
    }
}

/// What the shell makes of a here document that is still open where the construct closes.
///
/// Run in the shells of [`is_read_first`]. bash is 5.2 and later here: until 5.1 the document was
/// empty.
const fn left_open(construct: Construct, dialect: Dialect) -> LeftOpen {
    match dialect {
        Dialect::Mksh | Dialect::Oksh | Dialect::Loksh | Dialect::Posh => {
            LeftOpen::EmptyWithAnError
        }
        Dialect::Yash if matches!(construct, Construct::BacktickExpansion) => {
            LeftOpen::EmptyWithAnError
        }
        _ if matches!(construct, Construct::BacktickExpansion) => LeftOpen::Empty,
        Dialect::Bash | Dialect::Osh | Dialect::Brush => LeftOpen::TextBelow,
        Dialect::Dash | Dialect::BusyboxSh | Dialect::Yash | Dialect::Zsh => LeftOpen::Empty,
        Dialect::Ksh | Dialect::Bosh => LeftOpen::Refused,
        Dialect::Sh | Dialect::FreebsdSh | Dialect::NetbsdSh => LeftOpen::TextBelowIfItEnds,
    }
}

/// Whether a here document can end at the `)` right behind its end token, as in `$(cat <<E` with
/// the line `E)`. The `)` closes the innermost of the `constructs` around the document. bash does so
/// from 4.2 on, and warns. dash, busybox sh, yash, zsh and bosh refuse the script.
fn ends_at_a_parenthesis(
    dialect: Dialect,
    mut constructs: impl Iterator<Item = Construct>,
) -> bool {
    use Construct::CommandSubstitution;
    use Construct::ProcessSubstitution;
    use Construct::Subshell;
    let is_substitution = |c: &Construct| matches!(c, CommandSubstitution | ProcessSubstitution);
    let innermost = constructs.find(|c| is_substitution(c) || matches!(c, Subshell));
    match dialect {
        Dialect::Ksh | Dialect::Mksh => innermost.is_some(),
        Dialect::Bash => {
            innermost.is_some_and(|c| is_substitution(&c))
                || constructs.any(|c| is_substitution(&c))
        }
        Dialect::Oksh | Dialect::Loksh | Dialect::Posh => {
            innermost.is_some_and(|c| is_substitution(&c))
        }
        _ => false,
    }
}

impl Parser {
    /// Gives a here document no text, where the construct around it closes at `close`.
    pub(super) fn push_empty_here_document(&mut self, document: &PendingHereDoc, close: Position) {
        let document = self.without_a_text_at(document, close);
        self.heredoc_bodies.push(document);
    }

    /// Whether the shell takes the `)` right behind the end token for the close of a construct
    /// around the document.
    pub(super) fn can_end_at_a_parenthesis(&self, document: &PendingHereDoc) -> bool {
        let contexts = document.contexts.iter().rev();
        ends_at_a_parenthesis(
            self.parse_dialect,
            contexts.filter_map(|context| context.construct),
        )
    }

    /// Whether the end of this text ends a here document that has no end token. The end of the text
    /// between backticks does, except in mksh, oksh, loksh, posh and yash.
    pub(super) fn ends_here_documents(&self) -> bool {
        matches!(self.nested_text, Some(NestedText::Backticks))
            && left_open(Construct::BacktickExpansion, self.parse_dialect) == LeftOpen::Empty
    }

    /// Here documents whose text was still to come where the parse failed. The end of the parser's
    /// text stands for their place.
    pub(super) fn without_a_text(&self, documents: &[PendingHereDoc]) -> Vec<HereDocBody> {
        let end = std::cell::LazyCell::new(|| self.offsets().last());
        let documents = documents.iter();
        documents
            .map(|document| self.without_a_text_at(document, *end))
            .collect()
    }

    fn without_a_text_at(&self, document: &PendingHereDoc, place: Position) -> HereDocBody {
        HereDocBody {
            id: document.id,
            quoted: document.end.quoted,
            delim: document.end.token.clone(),
            tokens: Vec::new(),
            word: self.span_for(document.id),
            text: (place, place),
            is_read_again: false,
            has_end_token: false,
        }
    }

    /// The here documents that wait outside of the construct. `None` where their text can start
    /// inside. They go back with [`Parser::close_over_here_documents`].
    pub(super) fn set_aside_here_documents(
        &mut self,
        construct: Construct,
    ) -> Option<Vec<PendingHereDoc>> {
        is_read_first(construct, self.parse_dialect)
            .then(|| std::mem::take(&mut self.pending_heredocs))
    }

    /// Ends the here documents that the construct leaves open at its close, and lets those that
    /// wait `outside` wait again.
    pub(super) fn close_over_here_documents(
        &mut self,
        construct: Construct,
        mut outside: Vec<PendingHereDoc>,
    ) -> Result<(), ()> {
        // The shell parses the text of a here document when it runs the command, and reports no
        // error then.
        let is_in_a_text = matches!(self.nested_text, Some(NestedText::HereDocument));
        let still_open = std::mem::take(&mut self.pending_heredocs);
        let mut close = self.pos();
        if !matches!(construct, Construct::BacktickExpansion) {
            // The parser has read the `)` or `}`.
            close.column -= 1;
        }
        let mut still_open = still_open.into_iter();
        while let Some(mut document) = still_open.next() {
            let left = left_open(construct, self.parse_dialect);
            let (_, close) = *document.left_open.get_or_insert((left, close));
            match left {
                LeftOpen::TextBelow => {
                    let waiting = outside.iter();
                    let waiting = waiting.take_while(|other| other.left_open.is_some());
                    outside.insert(waiting.count(), document);
                }
                LeftOpen::TextBelowIfItEnds => outside.push(document),
                LeftOpen::Refused if !is_in_a_text => {
                    self.debug_here_doc(&document, "");
                    let refused = self.refuse_here_document(&document, None, &[]);
                    // Neither this one nor those behind it got a text.
                    outside.push(document);
                    outside.extend(still_open);
                    self.pending_heredocs = outside;
                    return refused;
                }
                LeftOpen::Refused | LeftOpen::Empty | LeftOpen::EmptyWithAnError => {
                    if left == LeftOpen::EmptyWithAnError && !is_in_a_text {
                        self.debug_here_doc(&document, "");
                    }
                    self.push_empty_here_document(&document, close);
                }
            }
        }
        self.pending_heredocs = outside;
        Ok(())
    }
}
