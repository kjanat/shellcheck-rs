//! How a syntax error reads.
use crate::interface::Position;
use crate::interface::PositionedComment;
use crate::interface::Severity;
use crate::script::parser::ParseNote;

/// Improve presentation only: diagnostic positions and parsing decisions stay
/// unchanged, and no new finding is introduced by this optional check.
pub fn clarify_parse_errors(notes: &mut Vec<ParseNote>) {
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
/// Drop an SC9003 where another error already covers its text. SC2148 stands at the start of any
/// script without a shebang.
pub fn withhold_refusals_with_another_error(comments: &mut Vec<PositionedComment>) {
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
}
