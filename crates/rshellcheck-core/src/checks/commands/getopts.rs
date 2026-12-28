//! `getopts`: options that the `case` misses, and the other way around.
//!
//! SC2213, SC2214, SC2220

use crate::checks::commands::CommandCheck;
use crate::checks::commands::CommandName::Exactly;
use crate::checks::finding::Out;
use crate::checks::finding::warn;
use crate::facts::context::Parameters;
use crate::facts::context::get_path;
use crate::facts::variables::StackData;
use crate::facts::variables::get_variable_flow;
use crate::facts::variables::is_true_assignment_source;
use crate::script::literals::e4m;
use crate::script::literals::get_literal_string;
use crate::script::literals::get_word_parts;
use crate::script::tree::CaseClause;
use crate::script::tree::Id;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use std::collections::HashMap;
use std::collections::HashSet;

pub fn check_while_getopts_case() -> CommandCheck {
    CommandCheck::new(Exactly("getopts"), |params, te, out| {
        // f t@(T_SimpleCommand _ _ (cmd:arg1:name:_))
        let words = match &*te.inner {
            InnerToken::T_SimpleCommand { words, .. } if words.len() >= 3 => words,
            _ => return,
        };
        let arg1 = &words[1];
        let name = &words[2];

        let Some(options) = get_literal_string(arg1) else {
            return;
        };
        let Some(getopts_var) = get_literal_string(name) else {
            return;
        };

        let path = get_path(params, te);
        // findFirst whileLoop path
        let mut while_body: Option<&Vec<Token>> = None;
        for node in &path {
            match &*node.inner {
                InnerToken::T_WhileExpression { body, .. } => {
                    while_body = Some(body);
                    break;
                }
                InnerToken::T_Script { .. } => break,
                _ => {}
            }
        }
        let Some(body) = while_body else {
            return;
        };

        // mapMaybe findCase body !!! 0
        let Some(case_tok) = body.iter().find_map(|s| getopts_find_case(s)) else {
            return;
        };
        let (word, cases, case_id) = match &*case_tok.inner {
            InnerToken::T_CaseExpression { word, cases } => (word, cases, case_tok.id()),
            _ => return,
        };

        // [T_DollarBraced _ _ bracedWord] <- return $ getWordParts var
        let wp = get_word_parts(word);
        if wp.len() != 1 {
            return;
        }
        let InnerToken::T_DollarBraced {
            op: braced_word, ..
        } = &*wp[0].inner
        else {
            return;
        };
        // [T_Literal _ caseVar] <- return $ getWordParts bracedWord
        let wp2 = get_word_parts(braced_word);
        if wp2.len() != 1 {
            return;
        }
        let case_var = match &*wp2[0].inner {
            InnerToken::T_Literal(s) => s.clone(),
            _ => return,
        };
        if case_var != getopts_var {
            return;
        }

        // guard . not $ modifiesVariable params (T_BraceGroup (Id 0) body) getoptsVar
        let brace_group = Token::new(Id(0), InnerToken::T_BraceGroup(body.clone()));
        if modifies_variable(params, &brace_group, &getopts_var) {
            return;
        }

        let opts: Vec<String> = options
            .chars()
            .filter(|c| *c != ':')
            .map(|c| c.to_string())
            .collect();
        getopts_check(&opts, case_id, cases, out);
    })
}

fn modifies_variable(params: &Parameters, token: &Token, name: &str) -> bool {
    let flow = get_variable_flow(
        &params.parent_map,
        &params.id_map,
        &params.last_commands,
        params.dialect,
        token,
    );
    flow.iter().any(|sd| match sd {
        StackData::Assignment(_, _, n, source) => is_true_assignment_source(source) && n == name,
        _ => false,
    })
}

/// `findCase`.
fn getopts_find_case(mut t: &Token) -> Option<&Token> {
    loop {
        t = match &*t.inner {
            InnerToken::T_Annotation { token, .. } => token,
            InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
            _ => break,
        };
    }
    match &*t.inner {
        InnerToken::T_Redirecting { cmd, .. } => {
            if matches!(&*cmd.inner, InnerToken::T_CaseExpression { .. }) {
                Some(cmd)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `literal` for a case glob: `getLiteralString t <> fromGlob t`.
fn getopts_case_literal(t: &Token) -> Option<String> {
    get_literal_string(t).or_else(|| getopts_from_glob(t))
}

fn getopts_from_glob(t: &Token) -> Option<String> {
    if let InnerToken::T_Glob(s) = &*t.inner {
        let cs: Vec<char> = s.chars().collect();
        if cs.len() == 3 && cs[0] == '[' && cs[2] == ']' {
            return Some(cs[1].to_string());
        }
        if s == "*" {
            return Some("*".to_string());
        }
        if s == "?" {
            return Some("?".to_string());
        }
    }
    None
}

fn getopts_check(opts: &[String], case_id: Id, cases: &[CaseClause], out: &mut Out) {
    // handledMap: key -> glob token (last wins, like M.fromList).
    let mut handled: HashMap<Option<String>, Token> = HashMap::new();
    for (_, globs, _) in cases {
        for g in globs {
            handled.insert(getopts_case_literal(g), g.clone());
        }
    }
    let requested: HashSet<Option<String>> = opts.iter().map(|o| Some(o.clone())).collect();

    // unless (Nothing `M.member` handledMap)
    if !handled.contains_key(&None) {
        // notHandled = requested - handled; catMaybes keys = requested opts not handled.
        let mut unhandled: Vec<String> = opts
            .iter()
            .filter(|o| !handled.contains_key(&Some((*o).clone())))
            .cloned()
            .collect();
        unhandled.sort();
        for str in &unhandled {
            warn(
                out,
                case_id,
                2213,
                &format!(
                    "getopts specified -{}, but it's not handled by this 'case'.",
                    e4m(str)
                ),
            );
        }
        if !(handled.contains_key(&Some("*".to_string()))
            || handled.contains_key(&Some("?".to_string())))
        {
            warn(
                out,
                case_id,
                2220,
                "Invalid flags are not handled. Add a *) case.",
            );
        }
    }

    // notRequested = handled - requested
    let mut redundant: Vec<(String, Token)> = vec![];
    for (key, expr) in &handled {
        if !requested.contains(key)
            && let Some(str) = key
            && !["*", ":", "?"].contains(&str.as_str())
        {
            redundant.push((str.clone(), expr.clone()));
        }
    }
    redundant.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, expr) in redundant {
        warn(
            out,
            expr.id(),
            2214,
            "This case is not specified by getopts.",
        );
    }
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::check_while_getopts_case;
    use crate::test_support::emits;

    #[test]
    fn prop_checkWhileGetoptsCase1() {
        assert!(emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case $x in a) foo;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase2() {
        assert!(emits(
            check_while_getopts_case(),
            "while getopts 'a:' x; do case $x in a) foo;; b) bar;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase3() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case $x in a) foo;; b) bar;; *) :;esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase4() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:123' x; do case $x in a) foo;; [0-9]) bar;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase5() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:' x; do case $x in a) foo;; \\?) bar;; *) baz;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase6() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case $y in a) foo;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase7() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do case x$x in xa) foo;; xb) foo;; esac; done"
        ));
    }

    #[test]
    fn prop_checkWhileGetoptsCase8() {
        assert!(!emits(
            check_while_getopts_case(),
            "while getopts 'a:b' x; do x=a; case $x in a) foo;; esac; done"
        ));
    }
}
