//! Variables with quotes or backslashes in their value.

use crate::facts::context::Parameters;
use crate::facts::variables::DataSource;
use crate::facts::variables::DataType;
use crate::facts::variables::StackData;
use crate::regex_lib::mk_regex;
use crate::script::literals::oversimplify;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::collections::HashMap;
use std::sync::LazyLock;

/// The references to such a variable, each behind the text that has the quotes.
pub fn references_to_quotes(params: &Parameters) -> Vec<(Id, &Token)> {
    let mut quotes: HashMap<String, Id> = HashMap::new();
    let mut found = Vec::new();
    for entry in &params.variable_flow {
        match entry {
            StackData::Assignment(
                _,
                _,
                name,
                DataType::DataString(DataSource::SourceFrom(values)),
            ) => match values.iter().find_map(|value| for_token(&quotes, value)) {
                Some(text) => {
                    quotes.insert(name.clone(), text);
                }
                None => {
                    quotes.remove(name);
                }
            },
            StackData::Reference(_, place, name) => {
                found.extend(quotes.get(name).map(|&text| (text, place)));
            }
            _ => {}
        }
    }
    found
}

/// `containsQuotes`.
fn contains_quotes(s: &str) -> bool {
    static RE: LazyLock<regex::Regex> = LazyLock::new(|| mk_regex("\"|([/= ]|^)'|'( |$)|\\\\ "));
    RE.is_match(s)
}

/// `forToken quoteMap t`.
fn for_token(map: &HashMap<String, Id>, t: &Token) -> Option<Id> {
    // `msum (map (forToken quoteMap) tokens)`. The answer comes from the first
    // part that finds anything, depth-first and left to right.
    let mut pending = vec![t];
    while let Some(t) = pending.pop() {
        let found = match &*t.inner {
            // skip getBracedReference here to avoid false positives on PE
            InnerToken::T_DollarBraced { op, .. } => map.get(&oversimplify(op).concat()).copied(),
            InnerToken::T_DoubleQuoted(tokens) | InnerToken::T_NormalWord(tokens) => {
                pending.extend(tokens.iter().rev());
                None
            }
            _ => contains_quotes(&oversimplify(t).concat()).then(|| t.id()),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}
