//! The codes that a directive turns off.
use crate::script::tree::Annotation;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;

/// `isAnnotationIgnoringCode code t`.
#[must_use]
pub fn is_annotation_ignoring_code(code: i64, t: &Token) -> bool {
    if let InnerToken::T_Annotation { annotations, .. } = &*t.inner {
        annotations.iter().any(|a| match a {
            Annotation::DisableComment(from, to) => code >= *from && code < *to,
            _ => false,
        })
    } else {
        false
    }
}
