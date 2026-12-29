//! Text after a name in `${..}` that no shell can expand.
//!
//! SC9005

use crate::checks::finding::Out;
use crate::checks::finding::err;
use crate::checks::variables::wrong_expansion::bps_is_indirection;
use crate::facts::context::Parameters;
use crate::facts::expansions::after_an_index;
use crate::facts::expansions::get_braced_modifier;
use crate::facts::expansions::get_braced_reference;
use crate::script::literals::e4m;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// SC9005: `${a b}`, `${a;b}` and `${a"b"}`, which no shell expands.
pub fn check_text_after_a_name(params: &Parameters, t: &Token, out: &mut Out) {
    /// In the place of a part that is no plain text.
    const OTHER: char = '\0';
    let InnerToken::T_DollarBraced { op, braced: true } = &*t.inner else {
        return;
    };
    let InnerToken::T_NormalWord(parts) = &*op.inner else {
        return;
    };
    // SC2082 says what to do instead.
    if bps_is_indirection(params.dialect, parts) {
        return;
    }
    let mut content = String::new();
    for part in parts {
        match &*part.inner {
            InnerToken::T_Literal(text) | InnerToken::T_ParamSubSpecialChar(text) => {
                content.push_str(text);
            }
            _ => content.push(OTHER),
        }
    }
    let name = get_braced_reference(params.dialect, &content);
    if name.is_empty() || name == content || content.starts_with(OTHER) {
        return;
    }
    // `${##$x}` and `${#-$x}` are `$#` with an operator.
    let takes_the_operator = if content.starts_with("##") {
        params.dialect.has(Feature::CountWithARemoval)
    } else {
        (content.starts_with("#-") || content.starts_with("#?"))
            && params.dialect.has(Feature::CountWithADefault)
    };
    if takes_the_operator && content.len() > 2 {
        return;
    }
    let modifier = get_braced_modifier(params.dialect, &content);
    let rest = after_an_index(&modifier);
    let is_no_operator = |c: char| match c {
        '.' => !params.dialect.has(Feature::DotsInNames),
        _ => c == OTHER || " \t\n!;&|<>()*\\{]`$\"'".contains(c),
    };
    if rest.starts_with(is_no_operator) {
        err(
            out,
            t.id(),
            9005,
            &format!(
                "Shells can't expand this. Remove what is after `{}`, or use an operator such as `:-`.",
                e4m(&name)
            ),
        );
    }
}
