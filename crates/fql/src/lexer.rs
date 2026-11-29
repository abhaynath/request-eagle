//! Splits an expression into tokens. The parser asks for each token in
//! turn and says whether it expects an operand, which is when `/` starts a
//! regular expression rather than dividing.

use crate::error::{Error, Result};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Token {
    End,
    Operator(&'static str),
    String(String),
    Number(f64),
    Bool(bool),
    Null,
    Name(String),
    Variable(String),
    Regex { pattern: String, flags: String },
}

#[derive(Clone, Debug)]
pub(crate) struct Lexed {
    pub token: Token,
    /// The character the token starts at.
    pub position: usize,
}

/// Single-character operators (all ASCII, so 1-byte slices are `&'static str`).
const OPERATORS: &str = ".[]{}(),@#;:?+-*/%|=<>^&";

/// Characters that end a name.
fn is_operator_char(ch: char) -> bool {
    OPERATORS.contains(ch) || matches!(ch, '!' | '~')
}

pub(crate) struct Lexer {
    chars: Vec<char>,
    position: usize,
}

impl Lexer {
    pub fn new(source: &str) -> Self {
        Self {
            chars: source.chars().collect(),
            position: 0,
        }
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek(0)?;
        self.position += 1;
        Some(ch)
    }

    pub fn next(&mut self, prefix: bool) -> Result<Lexed> {
        self.skip_space()?;
        let position = self.position;
        let token = self.next_token(prefix, position)?;
        Ok(Lexed { token, position })
    }

    fn next_token(&mut self, prefix: bool, start: usize) -> Result<Token> {
        let Some(ch) = self.peek(0) else {
            return Ok(Token::End);
        };

        if prefix && ch == '/' {
            return self.regex(start);
        }

        if let Some(operator) = match (ch, self.peek(1)) {
            ('.', Some('.')) => Some(".."),
            (':', Some('=')) => Some(":="),
            ('!', Some('=')) => Some("!="),
            ('>', Some('=')) => Some(">="),
            ('<', Some('=')) => Some("<="),
            ('*', Some('*')) => Some("**"),
            ('~', Some('>')) => Some("~>"),
            ('?', Some(':')) => Some("?:"),
            ('?', Some('?')) => Some("??"),
            _ => None,
        } {
            self.position += 2;
            return Ok(Token::Operator(operator));
        }

        if let Some(index) = OPERATORS.find(ch) {
            self.position += 1;
            return Ok(Token::Operator(&OPERATORS[index..index + 1]));
        }

        match ch {
            '"' | '\'' => self.string(ch, start),
            '`' => {
                let end = (self.position + 1..self.chars.len())
                    .find(|&index| self.chars[index] == '`')
                    .ok_or_else(|| {
                        Error::at(
                            "S0105",
                            start,
                            "Quoted property name must be terminated with a backquote (`)",
                        )
                    })?;
                let name = self.chars[self.position + 1..end].iter().collect();
                self.position = end + 1;
                Ok(Token::Name(name))
            }
            '0'..='9' => self.number(start),
            '!' | '~' => Err(Error::at(
                "S0204",
                start,
                format!("Unknown operator: \"{ch}\""),
            )),
            _ => Ok(self.name(start)),
        }
    }

    fn skip_space(&mut self) -> Result<()> {
        loop {
            match self.peek(0) {
                Some(ch) if ch.is_whitespace() => self.position += 1,
                Some('/') if self.peek(1) == Some('*') => {
                    let start = self.position;
                    self.position += 2;
                    loop {
                        match (self.peek(0), self.peek(1)) {
                            (Some('*'), Some('/')) => {
                                self.position += 2;
                                break;
                            }
                            (Some(_), _) => self.position += 1,
                            (None, _) => {
                                return Err(Error::at(
                                    "S0106",
                                    start,
                                    "Comment has no closing tag",
                                ));
                            }
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn string(&mut self, quote: char, start: usize) -> Result<Token> {
        let unterminated = || {
            Error::at(
                "S0101",
                start,
                "String literal must be terminated by a matching quote",
            )
        };
        self.position += 1;
        let mut text = String::new();

        loop {
            let ch = self.bump().ok_or_else(unterminated)?;
            if ch == quote {
                return Ok(Token::String(text));
            }
            if ch != '\\' {
                text.push(ch);
                continue;
            }

            match self.bump().ok_or_else(unterminated)? {
                escape @ ('"' | '\\' | '/' | '\'') => text.push(escape),
                'b' => text.push('\u{8}'),
                'f' => text.push('\u{c}'),
                'n' => text.push('\n'),
                'r' => text.push('\r'),
                't' => text.push('\t'),
                'u' => {
                    let unit = self.hex_unit(start)?;
                    // A surrogate pair is two escapes for one character.
                    let code = if (0xD800..0xDC00).contains(&unit)
                        && self.peek(0) == Some('\\')
                        && self.peek(1) == Some('u')
                    {
                        self.position += 2;
                        let low = self.hex_unit(start)?;
                        0x10000 + ((unit - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF)
                    } else {
                        unit
                    };
                    text.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                }
                other => {
                    return Err(Error::at(
                        "S0103",
                        self.position - 1,
                        format!("Unsupported escape sequence: \\{other}"),
                    ));
                }
            }
        }
    }

    fn hex_unit(&mut self, start: usize) -> Result<u32> {
        let digits: String = (0..4).filter_map(|offset| self.peek(offset)).collect();
        let unit = (digits.len() == 4)
            .then(|| u32::from_str_radix(&digits, 16).ok())
            .flatten()
            .ok_or_else(|| {
                Error::at(
                    "S0104",
                    start,
                    "The escape sequence \\u must be followed by 4 hex digits",
                )
            })?;
        self.position += 4;
        Ok(unit)
    }

    fn number(&mut self, start: usize) -> Result<Token> {
        let digits = |lexer: &mut Self| {
            while lexer.peek(0).is_some_and(|ch| ch.is_ascii_digit()) {
                lexer.position += 1;
            }
        };

        if self.peek(0) == Some('0') {
            self.position += 1;
        } else {
            digits(self);
        }
        if self.peek(0) == Some('.') && self.peek(1).is_some_and(|ch| ch.is_ascii_digit()) {
            self.position += 1;
            digits(self);
        }
        if matches!(self.peek(0), Some('e' | 'E')) {
            let mark = self.position;
            self.position += 1;
            if matches!(self.peek(0), Some('+' | '-')) {
                self.position += 1;
            }
            if self.peek(0).is_some_and(|ch| ch.is_ascii_digit()) {
                digits(self);
            } else {
                self.position = mark;
            }
        }

        let text: String = self.chars[start..self.position].iter().collect();
        let number = text
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .ok_or_else(|| Error::at("S0102", start, format!("Number out of range: {text}")))?;
        Ok(Token::Number(number))
    }

    fn name(&mut self, start: usize) -> Token {
        while self
            .peek(0)
            .is_some_and(|ch| !ch.is_whitespace() && !is_operator_char(ch))
        {
            self.position += 1;
        }

        let text: String = self.chars[start..self.position].iter().collect();
        if let Some(variable) = text.strip_prefix('$') {
            return Token::Variable(variable.to_owned());
        }
        match text.as_str() {
            "and" => Token::Operator("and"),
            "or" => Token::Operator("or"),
            "in" => Token::Operator("in"),
            "true" => Token::Bool(true),
            "false" => Token::Bool(false),
            "null" => Token::Null,
            _ => Token::Name(text),
        }
    }

    fn regex(&mut self, start: usize) -> Result<Token> {
        self.position += 1;
        let mut pattern = String::new();
        let mut in_class = false;

        loop {
            let ch = self.bump().ok_or_else(|| {
                Error::at("S0302", start, "No terminating / in regular expression")
            })?;
            match ch {
                '\\' => {
                    pattern.push(ch);
                    if let Some(escaped) = self.bump() {
                        pattern.push(escaped);
                    }
                }
                '[' => {
                    in_class = true;
                    pattern.push(ch);
                }
                ']' => {
                    in_class = false;
                    pattern.push(ch);
                }
                '/' if !in_class => break,
                _ => pattern.push(ch),
            }
        }

        if pattern.is_empty() {
            return Err(Error::at(
                "S0301",
                start,
                "Empty regular expressions are not allowed",
            ));
        }

        let mut flags = String::new();
        while let Some(ch) = self.peek(0).filter(|ch| ch.is_ascii_alphabetic()) {
            flags.push(ch);
            self.position += 1;
        }

        Ok(Token::Regex { pattern, flags })
    }
}
