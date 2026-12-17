//! Splitting a command line into commands, their words and where their output
//! goes, the way a Unix shell or `cmd.exe` does.

use core::ops::Range;

/// Which shell's rules a line is read by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// `'..'` and `"..."` quote, `\` escapes, `$NAME` and `~` expand.
    Unix,
    /// Only `"..."` quotes, `^` escapes, `%NAME%` expands.
    Windows,
}

/// A word, with its quotes taken away and what it names expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    pub(crate) text: String,
    /// Whether it has a `*` or `?` outside of quotes, which makes it a pattern.
    pub(crate) glob: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Word(Word),
    /// `;` on Unix, `&` on Windows.
    Then,
    And,
    Or,
    /// `>`, or `>>` when appending.
    Redirect {
        append: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    /// Where it is in the line, in bytes.
    pub(crate) span: Range<usize>,
}

/// When the next command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum When {
    Always,
    /// If the one before succeeded.
    Succeeded,
    /// If the one before failed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Redirect {
    pub(crate) path: String,
    pub(crate) append: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Command {
    pub(crate) when: When,
    /// Where it is in the line, in bytes, to read it again once it is run.
    pub(crate) span: Range<usize>,
    pub(crate) words: Vec<Word>,
    pub(crate) redirect: Option<Redirect>,
}

/// Read `line` into tokens, looking up names with `env`. Unless `lenient`, a
/// quote left open is an error; otherwise it ends with the line, which is what
/// completing a word that is being typed wants.
pub(crate) fn lex(
    line: &str,
    dialect: Dialect,
    env: &dyn Fn(&str) -> Option<String>,
    lenient: bool,
) -> Result<Vec<Token>, String> {
    let mut lexer = Lexer {
        line,
        chars: line.char_indices().peekable(),
        dialect,
        env,
        tokens: Vec::new(),
    };

    lexer.run(lenient)?;
    Ok(lexer.tokens)
}

/// Read `line` into the commands on it.
pub(crate) fn parse(
    line: &str,
    dialect: Dialect,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<Command>, String> {
    let tokens = lex(line, dialect, env, false)?;
    let mut commands = Vec::new();
    let mut current = Command {
        when: When::Always,
        span: 0..0,
        words: Vec::new(),
        redirect: None,
    };
    let mut tokens = tokens.into_iter();

    while let Some(token) = tokens.next() {
        if !matches!(token.kind, TokenKind::Then | TokenKind::And | TokenKind::Or) {
            if current.words.is_empty() && current.redirect.is_none() {
                current.span.start = token.span.start;
            }

            current.span.end = token.span.end;
        }

        let when = match token.kind {
            TokenKind::Word(word) => {
                current.words.push(word);
                continue;
            }
            TokenKind::Redirect { append } => {
                let Some(Token {
                    kind: TokenKind::Word(word),
                    span,
                }) = tokens.next()
                else {
                    return Err(String::from("syntax error: nowhere to redirect to"));
                };

                current.span.end = span.end;

                current.redirect = Some(Redirect {
                    path: word.text,
                    append,
                });
                continue;
            }
            TokenKind::Then => When::Always,
            TokenKind::And => When::Succeeded,
            TokenKind::Or => When::Failed,
        };

        if current.words.is_empty() {
            return Err(String::from("syntax error: a command is missing"));
        }

        let next = Command {
            when,
            span: 0..0,
            words: Vec::new(),
            redirect: None,
        };
        commands.push(core::mem::replace(&mut current, next));
    }

    if !current.words.is_empty() {
        commands.push(current);
    } else if current.when != When::Always || current.redirect.is_some() {
        return Err(String::from("syntax error: a command is missing"));
    }

    Ok(commands)
}

/// What `cmd.exe`'s `echo` prints of `text`: as it is written, quotes and
/// all, with `^` escapes outside of quotes and `%NAME%` expanded.
pub(crate) fn verbatim(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut lexer = Lexer {
        line: text,
        chars: text.char_indices().peekable(),
        dialect: Dialect::Windows,
        env,
        tokens: Vec::new(),
    };

    let mut out = String::new();
    let mut quoted = false;

    while let Some((_, c)) = lexer.chars.next() {
        match c {
            '^' if !quoted => {
                if let Some((_, c)) = lexer.chars.next() {
                    out.push(c);
                }
            }
            '%' => lexer.windows_variable(&mut out),
            '"' => {
                quoted = !quoted;
                out.push(c);
            }
            c => out.push(c),
        }
    }

    out
}

fn ends_word(dialect: Dialect, c: char) -> bool {
    c.is_whitespace() || matches!(c, '&' | '|' | '>') || (dialect == Dialect::Unix && c == ';')
}

struct Lexer<'a> {
    line: &'a str,
    chars: core::iter::Peekable<core::str::CharIndices<'a>>,
    dialect: Dialect,
    env: &'a dyn Fn(&str) -> Option<String>,
    tokens: Vec<Token>,
}

impl Lexer<'_> {
    fn run(&mut self, lenient: bool) -> Result<(), String> {
        while let Some(&(start, c)) = self.chars.peek() {
            if c.is_whitespace() {
                self.chars.next();
                continue;
            }

            let kind = match (self.dialect, c) {
                (Dialect::Unix, ';') => {
                    self.chars.next();
                    Some(TokenKind::Then)
                }
                (_, '&') => {
                    self.chars.next();

                    if self.eat('&') {
                        Some(TokenKind::And)
                    } else if self.dialect == Dialect::Windows {
                        Some(TokenKind::Then)
                    } else {
                        return Err(String::from("syntax error: `&` runs nothing here"));
                    }
                }
                (_, '|') => {
                    self.chars.next();

                    if self.eat('|') {
                        Some(TokenKind::Or)
                    } else {
                        return Err(String::from("syntax error: pipes are not supported"));
                    }
                }
                (_, '>') => {
                    self.chars.next();
                    let append = self.eat('>');
                    Some(TokenKind::Redirect { append })
                }
                _ => None,
            };

            if let Some(kind) = kind {
                let end = self.offset();
                self.tokens.push(Token {
                    kind,
                    span: start..end,
                });
                continue;
            }

            let word = self.word(lenient)?;
            let end = self.offset();
            self.tokens.push(Token {
                kind: TokenKind::Word(word),
                span: start..end,
            });
        }

        Ok(())
    }

    fn offset(&mut self) -> usize {
        self.chars.peek().map_or(self.line.len(), |&(at, _)| at)
    }

    fn eat(&mut self, c: char) -> bool {
        self.chars.next_if(|&(_, next)| next == c).is_some()
    }

    fn ends_word(&self, c: char) -> bool {
        ends_word(self.dialect, c)
    }

    fn word(&mut self, lenient: bool) -> Result<Word, String> {
        let mut text = String::new();
        let mut glob = false;
        let mut first = true;

        while let Some(&(_, c)) = self.chars.peek() {
            if self.ends_word(c) {
                break;
            }

            self.chars.next();

            match (self.dialect, c) {
                (Dialect::Unix, '~') if first && self.tilde_ends() => {
                    text.push_str(&(self.env)("HOME").unwrap_or_default());
                }
                (Dialect::Unix, '\'') => {
                    if !self.until('\'', &mut text) && !lenient {
                        return Err(String::from(
                            "unexpected end of line while looking for the matching `'`",
                        ));
                    }
                }
                (Dialect::Unix, '"') => {
                    if !self.unix_double(&mut text) && !lenient {
                        return Err(String::from(
                            "unexpected end of line while looking for the matching `\"`",
                        ));
                    }
                }
                (Dialect::Unix, '\\') => {
                    if let Some((_, c)) = self.chars.next() {
                        text.push(c);
                    }
                }
                (Dialect::Unix, '$') => self.unix_variable(&mut text),
                (Dialect::Windows, '"') => {
                    // A quote left open ends with the line, as it does in cmd.
                    while let Some((_, c)) = self.chars.next() {
                        match c {
                            '"' => break,
                            '%' => self.windows_variable(&mut text),
                            c => text.push(c),
                        }
                    }
                }
                (Dialect::Windows, '^') => {
                    if let Some((_, c)) = self.chars.next() {
                        text.push(c);
                    }
                }
                (Dialect::Windows, '%') => self.windows_variable(&mut text),
                (_, c) => {
                    glob |= matches!(c, '*' | '?');
                    text.push(c);
                }
            }

            first = false;
        }

        Ok(Word { text, glob })
    }

    /// Whether a `~` that starts a word is the home directory.
    fn tilde_ends(&mut self) -> bool {
        match self.chars.peek() {
            None => true,
            Some(&(_, c)) => c == '/' || self.ends_word(c),
        }
    }

    /// Everything up to `end`, and whether it was there.
    fn until(&mut self, end: char, text: &mut String) -> bool {
        for (_, c) in self.chars.by_ref() {
            if c == end {
                return true;
            }

            text.push(c);
        }

        false
    }

    fn unix_double(&mut self, text: &mut String) -> bool {
        while let Some((_, c)) = self.chars.next() {
            match c {
                '"' => return true,
                '\\' => match self.chars.next_if(|&(_, c)| matches!(c, '"' | '\\' | '$')) {
                    Some((_, c)) => text.push(c),
                    None => text.push('\\'),
                },
                '$' => self.unix_variable(text),
                c => text.push(c),
            }
        }

        false
    }

    fn unix_variable(&mut self, text: &mut String) {
        let mut name = String::new();

        if self.eat('{') {
            if !self.until('}', &mut name) {
                text.push_str("${");
                text.push_str(&name);
                return;
            }
        } else if let Some((_, c)) = self.chars.next_if(|&(_, c)| c == '?') {
            name.push(c);
        } else {
            while let Some((_, c)) = self
                .chars
                .next_if(|&(_, c)| c.is_ascii_alphanumeric() || c == '_')
            {
                name.push(c);
            }
        }

        if name.is_empty() {
            text.push('$');
            return;
        }

        text.push_str(&(self.env)(&name).unwrap_or_default());
    }

    /// `%NAME%`, which is left as it is unless it names something.
    fn windows_variable(&mut self, text: &mut String) {
        let mut name = String::new();
        let dialect = self.dialect;

        while let Some((_, c)) = self
            .chars
            .next_if(|&(_, c)| c != '%' && c != '"' && !ends_word(dialect, c))
        {
            name.push(c);
        }

        if !self.eat('%') {
            text.push('%');
            text.push_str(&name);
            return;
        }

        match (self.env)(&name) {
            Some(value) if !name.is_empty() => text.push_str(&value),
            _ => {
                text.push('%');
                text.push_str(&name);
                text.push('%');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Dialect, Redirect, When, lex, parse};

    fn env(name: &str) -> Option<String> {
        match name {
            "HOME" => Some(String::from("/home/guest")),
            "USERPROFILE" => Some(String::from(r"C:\Users\guest")),
            "?" => Some(String::from("0")),
            _ => None,
        }
    }

    fn words(line: &str, dialect: Dialect) -> Vec<Vec<String>> {
        parse(line, dialect, &env)
            .unwrap()
            .into_iter()
            .map(|command| command.words.into_iter().map(|word| word.text).collect())
            .collect()
    }

    #[test]
    fn unix_quotes() {
        assert_eq!(
            words(
                r#"echo 'a  b' "c $HOME" d\ e "\"q\"" '$HOME'"#,
                Dialect::Unix
            ),
            [["echo", "a  b", "c /home/guest", "d e", "\"q\"", "$HOME"]]
        );
        assert_eq!(
            words("echo ~ ~/x a~ ${HOME}/y $NOPE. $?", Dialect::Unix),
            [[
                "echo",
                "/home/guest",
                "/home/guest/x",
                "a~",
                "/home/guest/y",
                ".",
                "0"
            ]]
        );
        assert!(parse("echo 'open", Dialect::Unix, &env).is_err());
        assert!(parse("echo \"open", Dialect::Unix, &env).is_err());
        assert!(lex("echo 'open", Dialect::Unix, &env, true).is_ok());
    }

    #[test]
    fn unix_sequences() {
        let commands = parse("a && b; c || d > out >> more", Dialect::Unix, &env).unwrap();
        let when: Vec<_> = commands.iter().map(|command| command.when).collect();
        assert_eq!(
            when,
            [When::Always, When::Succeeded, When::Always, When::Failed]
        );
        assert_eq!(
            commands[3].redirect,
            Some(Redirect {
                path: String::from("more"),
                append: true
            })
        );
        assert!(parse("a &&", Dialect::Unix, &env).is_err());
        assert!(parse("&& a", Dialect::Unix, &env).is_err());
        assert!(parse("a | b", Dialect::Unix, &env).is_err());
        assert!(parse("echo >", Dialect::Unix, &env).is_err());
        assert!(parse("", Dialect::Unix, &env).unwrap().is_empty());
    }

    #[test]
    fn globs() {
        let commands = parse("ls *.txt '*.md' a?", Dialect::Unix, &env).unwrap();
        let glob: Vec<_> = commands[0].words.iter().map(|word| word.glob).collect();
        assert_eq!(glob, [false, true, false, true]);
    }

    #[test]
    fn windows_quotes() {
        assert_eq!(
            words(
                r#"echo "a  b" 'c d' %USERPROFILE%\x %NOPE% 100% a^&b"#,
                Dialect::Windows
            ),
            [[
                "echo",
                "a  b",
                "'c",
                "d'",
                r"C:\Users\guest\x",
                "%NOPE%",
                "100%",
                "a&b"
            ]]
        );
        assert_eq!(
            words("cd a & dir && type b", Dialect::Windows),
            [vec!["cd", "a"], vec!["dir"], vec!["type", "b"]]
        );
        assert_eq!(words(r#"echo "open"#, Dialect::Windows), [["echo", "open"]]);
    }

    #[test]
    fn verbatim_text() {
        assert_eq!(
            super::verbatim(r#"a  "b ^& c" ^& %USERPROFILE% %NOPE%"#, &env),
            r#"a  "b ^& c" & C:\Users\guest %NOPE%"#
        );
    }

    #[test]
    fn spans() {
        let tokens = lex("ls  'a b' > c", Dialect::Unix, &env, false).unwrap();
        let spans: Vec<_> = tokens.iter().map(|token| token.span.clone()).collect();
        assert_eq!(spans, [0..2, 4..9, 10..11, 12..13]);
    }
}
