use super::ast::DurationUnit;
use super::token::{ParseError, Span, Token, TokenKind};

pub struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    line: usize,
    column: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            line: 1,
            column: 1,
        }
    }

    pub fn tokenize(mut self) -> Result<Vec<Token>, ParseError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_whitespace_and_comments();
            let start_line = self.line;
            let start_col = self.column;
            let start_pos = self.pos;

            let Some(ch) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: Span::new(start_line, start_col, start_pos, 0),
                });
                return Ok(tokens);
            };

            let token = match ch {
                '{' => {
                    self.advance();
                    Token {
                        kind: TokenKind::LBrace,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                '}' => {
                    self.advance();
                    Token {
                        kind: TokenKind::RBrace,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                '[' => {
                    self.advance();
                    Token {
                        kind: TokenKind::LBracket,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                ']' => {
                    self.advance();
                    Token {
                        kind: TokenKind::RBracket,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                '=' => {
                    self.advance();
                    Token {
                        kind: TokenKind::Equals,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                ',' => {
                    self.advance();
                    Token {
                        kind: TokenKind::Comma,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                '+' => {
                    self.advance();
                    Token {
                        kind: TokenKind::Plus,
                        span: Span::new(start_line, start_col, start_pos, 1),
                    }
                }
                '"' => self.lex_string()?,
                '-' | '0'..='9' => self.lex_number_or_duration()?,
                c if is_ident_start(c) => self.lex_ident_or_bool(),
                other => {
                    return Err(ParseError::new(
                        format!("unexpected character '{}'", other),
                        Span::new(start_line, start_col, start_pos, 1),
                    ));
                }
            };
            tokens.push(token);
        }
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn peek_next(&self) -> Option<char> {
        let mut iter = self.src[self.pos..].chars();
        iter.next()?;
        iter.next()
    }

    fn advance(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            while let Some(c) = self.peek() {
                if c.is_whitespace() {
                    self.advance();
                } else {
                    break;
                }
            }
            if self.peek() == Some('#') {
                while let Some(c) = self.advance() {
                    if c == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn lex_string(&mut self) -> Result<Token, ParseError> {
        let start_line = self.line;
        let start_col = self.column;
        let start_pos = self.pos;
        self.advance(); // consume opening '"'

        let mut value = String::new();
        while let Some(ch) = self.advance() {
            match ch {
                '"' => {
                    let len = self.pos - start_pos;
                    return Ok(Token {
                        kind: TokenKind::StringLit(value),
                        span: Span::new(start_line, start_col, start_pos, len),
                    });
                }
                '\n' | '\r' => {
                    return Err(ParseError::new(
                        "unterminated string literal before end of line",
                        Span::new(start_line, start_col, start_pos, 1),
                    ));
                }
                '\\' => {
                    let esc_line = self.line;
                    let esc_col = self.column;
                    let esc_pos = self.pos;
                    let Some(escaped) = self.advance() else {
                        return Err(ParseError::new(
                            "unterminated escape sequence in string literal",
                            Span::new(esc_line, esc_col, esc_pos, 1),
                        ));
                    };
                    match escaped {
                        '"' => value.push('"'),
                        '\\' => value.push('\\'),
                        'n' => value.push('\n'),
                        'r' => value.push('\r'),
                        't' => value.push('\t'),
                        other => {
                            return Err(ParseError::new(
                                format!("invalid escape sequence '\\{}'", other),
                                Span::new(esc_line, esc_col.saturating_sub(1), esc_pos - 1, 2),
                            ));
                        }
                    }
                }
                other => value.push(other),
            }
        }

        Err(ParseError::new(
            "unterminated string literal at end of file",
            Span::new(start_line, start_col, start_pos, 1),
        ))
    }

    fn lex_number_or_duration(&mut self) -> Result<Token, ParseError> {
        let start_line = self.line;
        let start_col = self.column;
        let start_pos = self.pos;

        let is_negative = if self.peek() == Some('-') {
            if !matches!(self.peek_next(), Some('0'..='9')) {
                return Err(ParseError::new(
                    "unexpected '-' (expected digits after minus sign)",
                    Span::new(start_line, start_col, start_pos, 1),
                ));
            }
            self.advance();
            true
        } else {
            false
        };

        let digits_start = self.pos;
        while matches!(self.peek(), Some('0'..='9')) {
            self.advance();
        }
        let digits_end = self.pos;

        // Check for duration unit suffix immediately following digits.
        if matches!(self.peek(), Some(c) if c.is_ascii_alphabetic()) {
            let suffix_line = self.line;
            let suffix_col = self.column;
            let suffix_start = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_alphabetic()) {
                self.advance();
            }
            let suffix = &self.src[suffix_start..self.pos];
            if is_negative {
                return Err(ParseError::new(
                    "duration cannot be negative",
                    Span::new(start_line, start_col, start_pos, self.pos - start_pos),
                ));
            }
            let unit = match suffix {
                "ms" => DurationUnit::Millis,
                "s" => DurationUnit::Seconds,
                "m" => DurationUnit::Minutes,
                "h" => DurationUnit::Hours,
                "d" => DurationUnit::Days,
                other => {
                    return Err(ParseError::new(
                        format!(
                            "unknown duration unit '{}' (expected ms, s, m, h, or d)",
                            other
                        ),
                        Span::new(suffix_line, suffix_col, suffix_start, suffix.len()),
                    ));
                }
            };
            let value = self.src[digits_start..digits_end].parse::<u64>().map_err(|_| {
                ParseError::new(
                    "duration integer out of range",
                    Span::new(start_line, start_col, start_pos, self.pos - start_pos),
                )
            })?;
            return Ok(Token {
                kind: TokenKind::DurationLit { value, unit },
                span: Span::new(start_line, start_col, start_pos, self.pos - start_pos),
            });
        }

        let num_str = &self.src[start_pos..digits_end];
        let value = num_str.parse::<i64>().map_err(|_| {
            ParseError::new(
                format!("integer literal '{}' out of range", num_str),
                Span::new(start_line, start_col, start_pos, digits_end - start_pos),
            )
        })?;

        Ok(Token {
            kind: TokenKind::IntLit(value),
            span: Span::new(start_line, start_col, start_pos, digits_end - start_pos),
        })
    }

    fn lex_ident_or_bool(&mut self) -> Token {
        let start_line = self.line;
        let start_col = self.column;
        let start_pos = self.pos;

        while matches!(self.peek(), Some(c) if is_ident_continue(c)) {
            self.advance();
        }
        let text = &self.src[start_pos..self.pos];
        let span = Span::new(start_line, start_col, start_pos, self.pos - start_pos);

        let kind = match text {
            "true" => TokenKind::BoolLit(true),
            "false" => TokenKind::BoolLit(false),
            _ => TokenKind::Ident(text.to_string()),
        };

        Token { kind, span }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}