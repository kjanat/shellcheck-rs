//! Which findings the user turned off, with a directive or an option.
use crate::facts::context::Parameters;
use crate::interface::CheckSpec;
use crate::interface::Code;
use crate::interface::PositionedComment;
use crate::script::ignored_codes::is_annotation_ignoring_code;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;

/// Port of `filterByAnnotation` / `isAnnotationIgnoringCode`: a comment is
/// ignored if any ancestor `T_Annotation` disables its code -- or if it comes
/// from inside a sourced file (`T_Include`) and `--check-sourced` was not given
/// (`shouldIgnoreFor _ T_Include {} = not $ asCheckSourced asSpec`).
pub fn annotation_ignores(
    params: &Parameters,
    silencers: &mut Silencers,
    id: Id,
    code: Code,
    check_sourced: bool,
) -> bool {
    // Walk from the comment's token up to the root via the parent map, checking
    // each ancestor token (getPath semantics). Only annotations and includes
    // can decide, and the walk visits only those.
    let mut at = silencers.nearest(params, id);
    while let Some(sid) = at {
        if let Some(tok) = params.id_map.get(&sid) {
            if !check_sourced && matches!(&*tok.inner, InnerToken::T_Include(_)) {
                return true;
            }
            if is_annotation_ignoring_code(code, tok) {
                return true;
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
pub struct Silencers(crate::idhash::IdMap<Id, Option<Id>>);

impl Silencers {
    fn nearest(&mut self, params: &Parameters, id: Id) -> Option<Id> {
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
/// Whether the options of `spec` leave the finding on.
pub fn should_include(pc: &PositionedComment, spec: &CheckSpec) -> bool {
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
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotation_ignores_equals_the_plain_climb() {
        use crate::script::tree::Annotation;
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
}
