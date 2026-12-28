//! The order in which the user gets the findings.
use crate::interface::Code;
use crate::interface::PositionedComment;
use crate::interface::Severity;

/// Sorted by file, line, column, severity, code and message, and each finding once. Upstream removes
/// the duplicates first, with the same result: they share a key, and the stable sort leaves each run
/// of one key in its original order.
pub fn in_order(mut findings: Vec<PositionedComment>) -> Vec<PositionedComment> {
    findings.sort_by(|a, b| order_key(a).cmp(&order_key(b)));
    nub_sorted(findings)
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
mod tests {
    use super::*;
    use crate::interface::Comment;
    use crate::interface::Position;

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
            assert_eq!(in_order(comments), upstream);
        }
    }
}
