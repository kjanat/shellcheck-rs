//! What `$(..)` gives for commands that print, such as `echo` and `printf`.
use crate::facts::context::Parameters;
use crate::facts::words::will_become_multiple_args;
use crate::script::commands::effective_arguments;
use crate::script::commands::get_command;
use crate::script::commands::get_command_name;
use crate::script::literals::decode_escapes;
use crate::script::literals::get_literal_string;
use crate::script::tree::InnerToken;
use crate::script::tree::Token;
use crate::shells::feature::Feature;

/// The commands of a `$(..)`, without their words.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Printers(Vec<Printer>);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Printer {
    prints: Prints,
    /// The number of its words.
    words: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Prints {
    Echo {
        reads_escapes: bool,
    },
    Printf,
    /// The words as they are.
    Words,
}

impl Printers {
    /// One that prints a word as it is.
    pub fn of_a_word() -> Self {
        Self(vec![Printer {
            prints: Prints::Words,
            words: 1,
        }])
    }

    /// The commands with their words, if each is an `echo`, a `printf` or a `:`, and what they print
    /// follows from their words.
    pub fn of<'t>(params: &Parameters, commands: &'t [Token]) -> Option<(Self, Vec<&'t Token>)> {
        let mut printers = Vec::new();
        let mut words = Vec::new();
        for command in commands {
            let (prints, of_command) = printer(params, command)?;
            printers.push(Printer {
                prints,
                words: of_command.len(),
            });
            words.extend(of_command);
        }
        Some((Self(printers), words))
    }

    /// What `$(..)` gives where these are the texts of the words. `None` where this doesn't know that.
    pub fn output(&self, texts: &[String]) -> Option<String> {
        let mut left = texts;
        let mut printed = String::new();
        for Printer { prints, words } in &self.0 {
            let words = left.split_off(..*words)?;
            match prints {
                Prints::Echo { reads_escapes } => {
                    printed.push_str(&echoed(words, *reads_escapes)?);
                }
                Prints::Printf => printed.push_str(&formatted(words)?),
                Prints::Words => printed.extend(words.iter().map(String::as_str)),
            }
        }
        // The shell can't hold this character.
        printed.retain(|c| c != '\0');
        printed.truncate(printed.trim_end_matches('\n').len());
        Some(printed)
    }
}

fn printer<'t>(params: &Parameters, command: &'t Token) -> Option<(Prints, &'t [Token])> {
    let command = match &*command.inner {
        InnerToken::T_Pipeline { commands, .. } if commands.len() == 1 => &commands[0],
        _ => command,
    };
    if matches!(&*command.inner, InnerToken::T_Redirecting { redirs, .. } if !redirs.is_empty()) {
        return None;
    }
    let command = get_command(command)?;
    let name = get_command_name(command)?;
    let words = effective_arguments(command);
    // An array gives any number of words.
    if params.function_names().contains(&name) || words.iter().any(will_become_multiple_args) {
        return None;
    }
    match name.as_str() {
        ":" => Some((Prints::Words, &[])),
        "echo" => {
            let reads_escapes = params.dialect.has(Feature::EscapesInEcho);
            Some((Prints::Echo { reads_escapes }, words))
        }
        "printf" => {
            let format = get_literal_string(words.first()?);
            // A format that is shown can be tried without its words.
            let is_known = format.is_none_or(|format| formatted(&[format]).is_some());
            is_known.then_some((Prints::Printf, words))
        }
        _ => None,
    }
}

/// What `echo` prints for these words. dash also prints `-e`, and yash every option.
fn echoed(words: &[String], reads_escapes: bool) -> Option<String> {
    let is_an_option = |word: &&String| {
        let letters = word.strip_prefix('-').unwrap_or_default();
        !letters.is_empty() && letters.chars().all(|c| matches!(c, 'n' | 'e' | 'E'))
    };
    let options: String = words.iter().take_while(is_an_option).cloned().collect();
    let words: Vec<_> = words.iter().skip_while(is_an_option).cloned().collect();
    let text = words.join(" ");
    // The last one counts.
    let reads_escapes = options
        .chars()
        .rfind(|c| matches!(c, 'e' | 'E'))
        .map_or(reads_escapes, |last| last == 'e');
    let mut printed = if reads_escapes {
        with_escapes_read(&text)?
    } else {
        text
    };
    if !options.contains('n') {
        printed.push('\n');
    }
    Some(printed)
}

/// What `echo -e` and `%b` make of the text. `None` for what they read in another way than a format
/// does: `\c` ends the output, and `\0101` is the `A` that `\101` is there.
fn with_escapes_read(text: &str) -> Option<String> {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && matches!(chars.next(), Some('c' | '0'..='7')) {
            return None;
        }
    }
    Some(decode_escapes(text))
}

/// What `printf` prints for a format and the words behind it. `None` for a format with something else
/// than `%s`, `%b`, `%q`, `%d`, `%i` and `%%`, and for an option.
fn formatted(words: &[String]) -> Option<String> {
    let (format, words) = words.split_first()?;
    if format.starts_with('-') {
        return None;
    }
    let mut words = words.iter().map(String::as_str);
    let mut printed = String::new();
    loop {
        let before = words.len();
        let mut left = format.as_str();
        // `\x25` prints a `%`, and takes no value.
        while let Some((text, behind)) = left.split_once('%') {
            printed.push_str(&decode_escapes(text));
            let mut behind = behind.chars();
            match behind.next()? {
                '%' => printed.push('%'),
                's' => printed.push_str(words.next().unwrap_or_default()),
                'b' => printed.push_str(&with_escapes_read(words.next().unwrap_or_default())?),
                // The same text in other quotes than bash puts around it.
                'q' => {
                    let word = words.next().unwrap_or_default();
                    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_-./:=@%+,".contains(c);
                    if !word.is_empty() && word.chars().all(is_plain) {
                        printed.push_str(word);
                    } else {
                        printed.push('\'');
                        printed.push_str(&word.replace('\'', "'\\''"));
                        printed.push('\'');
                    }
                }
                'd' | 'i' => printed.push_str(number(words.next().unwrap_or_default())?),
                _ => return None,
            }
            left = behind.as_str();
        }
        printed.push_str(&decode_escapes(left));
        // The format starts again for the words that are left.
        if words.len() == 0 || words.len() == before {
            return Some(printed);
        }
    }
}

/// What `%d` prints for the word. `None` where it isn't a number as it stands, as `010` and `0x10`.
fn number(word: &str) -> Option<&str> {
    if word.is_empty() {
        return Some("0");
    }
    let digits = word.strip_prefix('-').unwrap_or(word);
    let is_decimal = digits.len() == 1 || !digits.starts_with('0');
    // Another character stands for a number that the script doesn't show.
    let is_number = digits.chars().all(|c| c.is_ascii_digit() || !c.is_ascii());
    (is_decimal && is_number && !digits.is_empty()).then_some(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What bash 5.2 and 5.3 give. For `a b`, their `%q` gives `a\ b`, which is the same word.
    #[test]
    fn the_output_is_what_the_shell_gives() {
        for (words, output) in [
            (&["echo", "a", "b"][..], "a b"),
            (&["echo", "-n", "a"], "a"),
            (&["echo", "-ne", "-E", "a\\tb"], "a\\tb"),
            (&["echo", "-E", "-e", "a\\x41b"], "aAb"),
            (&["echo", "-x", "a"], "-x a"),
            (&["echo", "-", "a"], "- a"),
            (&["echo", "a", "-n"], "a -n"),
            (&["echo", "a\\tb"], "a\\tb"),
            (&["echo", "a\n\n"], "a"),
            (&["echo"], ""),
            (&["printf", "%s\\n", "a", "b"], "a\nb"),
            (&["printf", "%s-%s;", "a", "b", "c"], "a-b;c-;"),
            (&["printf", "\\x25s%%\\45", "a"], "%s%%"),
            (&["printf", "%d,%d,%i", "5", "-7"], "5,-7,0"),
            (&["printf", "%b", "a\\x41"], "aA"),
            (&["printf", "%q %q", "a_1", "a b"], "a_1 'a b'"),
            (&["printf", "\\0a"], "a"),
        ] {
            let prints = if words[0] == "echo" {
                Prints::Echo {
                    reads_escapes: false,
                }
            } else {
                Prints::Printf
            };
            let words: Vec<_> = words[1..].iter().map(ToString::to_string).collect();
            let printers = Printers(vec![Printer {
                prints,
                words: words.len(),
            }]);
            assert_eq!(
                printers.output(&words).as_deref(),
                Some(output),
                "{words:?}"
            );
        }
    }
}
