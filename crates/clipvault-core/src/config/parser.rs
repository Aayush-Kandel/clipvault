use super::ast::{Block, Document, DurationValue, Property, Statement, Value};
use super::token::{ParseError, Span, Token, TokenKind};

pub struct Parser {
    tokens: Vec<Token>,
    cursor: usize,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, cursor: 0 }
    }

    pub fn parse_document(mut self) -> Result<Document, ParseError> {
        let mut statements = Vec::new();
        while !self.is_eof() {
            statements.push(self.parse_statement()?);
        }
        Ok(Document { statements })
    }

    fn parse_statement(&mut self) -> Result<Statement, ParseError> {
        let name_tok = self.peek().clone();
        let name = match name_tok.kind {
            TokenKind::Ident(s) => {
                self.advance();
                s
            }
            other => {
                return Err(ParseError::new(
                    format!("expected block or property name, found {}", other.describe()),
                    name_tok.span,
                ));
            }
        };

        match &self.peek().kind {
            TokenKind::LBrace => {
                let block = self.parse_block(name, name_tok.span)?;
                Ok(Statement::Block(block))
            }
            TokenKind::Equals => {
                self.advance(); // consume '='
                let (value, value_span) = self.parse_value()?;
                Ok(Statement::Property(Property {
                    key: name,
                    key_span: name_tok.span,
                    value,
                    value_span,
                }))
            }
            other => Err(ParseError::new(
                format!(
                    "expected '{{' or '=' after '{}', found {}",
                    name,
                    other.describe()
                ),
                self.peek().span,
            )),
        }
    }

    fn parse_block(&mut self, name: String, name_span: Span) -> Result<Block, ParseError> {
        let open_span = self.expect_kind(&TokenKind::LBrace, "'{'")?;
        let mut statements = Vec::new();

        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            statements.push(self.parse_statement()?);
        }

        if matches!(self.peek().kind, TokenKind::Eof) {
            return Err(ParseError::new(
                format!("unclosed block '{}' (missing '}}')", name),
                open_span,
            ));
        }

        let close_span = self.advance().span;
        let span = Span::new(
            name_span.line,
            name_span.column,
            name_span.offset,
            (close_span.offset + close_span.len).saturating_sub(name_span.offset),
        );

        Ok(Block {
            name,
            name_span,
            statements,
            span,
        })
    }

    fn parse_value(&mut self) -> Result<(Value, Span), ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::StringLit(s) => {
                self.advance();
                Ok((Value::String(s), tok.span))
            }
            TokenKind::IntLit(n) => {
                self.advance();
                Ok((Value::Int(n), tok.span))
            }
            TokenKind::BoolLit(b) => {
                self.advance();
                Ok((Value::Bool(b), tok.span))
            }
            TokenKind::DurationLit { value, unit } => {
                self.advance();
                Ok((Value::Duration(DurationValue { value, unit }), tok.span))
            }
            TokenKind::LBracket => self.parse_list(),
            TokenKind::Ident(first) => {
                self.advance();
                self.parse_key_chord(first, tok.span)
            }
            other => Err(ParseError::new(
                format!("expected value, found {}", other.describe()),
                tok.span,
            )),
        }
    }

    fn parse_key_chord(&mut self, first: String, start_span: Span) -> Result<(Value, Span), ParseError> {
        if !matches!(self.peek().kind, TokenKind::Plus) {
            return Err(ParseError::new(
                format!(
                    "unexpected bare identifier '{}'; wrap strings in double quotes or use '+' for a key chord",
                    first
                ),
                start_span,
            ));
        }

        let mut parts = vec![first];
        let mut end_span = start_span;

        while matches!(self.peek().kind, TokenKind::Plus) {
            let plus_span = self.advance().span;
            let next_tok = self.peek().clone();
            match next_tok.kind {
                TokenKind::Ident(part) => {
                    self.advance();
                    end_span = next_tok.span;
                    parts.push(part);
                }
                TokenKind::IntLit(n) if (0..=9).contains(&n) => {
                    self.advance();
                    end_span = next_tok.span;
                    parts.push(n.to_string());
                }
                other => {
                    return Err(ParseError::new(
                        format!(
                            "expected key name after '+', found {}",
                            other.describe()
                        ),
                        if matches!(other, TokenKind::Eof) {
                            plus_span
                        } else {
                            next_tok.span
                        },
                    ));
                }
            }
        }

        let span = Span::new(
            start_span.line,
            start_span.column,
            start_span.offset,
            (end_span.offset + end_span.len).saturating_sub(start_span.offset),
        );
        Ok((Value::KeyChordParts(parts), span))
    }

    fn parse_list(&mut self) -> Result<(Value, Span), ParseError> {
        let open_span = self.expect_kind(&TokenKind::LBracket, "'['")?;
        let mut items = Vec::new();

        while !matches!(self.peek().kind, TokenKind::RBracket | TokenKind::Eof) {
            items.push(self.parse_value()?);
            if matches!(self.peek().kind, TokenKind::Comma) {
                self.advance();
            } else if !matches!(self.peek().kind, TokenKind::RBracket) {
                return Err(ParseError::new(
                    format!(
                        "expected ',' or ']' in list, found {}",
                        self.peek().kind.describe()
                    ),
                    self.peek().span,
                ));
            }
        }

        if matches!(self.peek().kind, TokenKind::Eof) {
            return Err(ParseError::new(
                "unclosed list (missing ']')",
                open_span,
            ));
        }

        let close_span = self.advance().span;
        let span = Span::new(
            open_span.line,
            open_span.column,
            open_span.offset,
            (close_span.offset + close_span.len).saturating_sub(open_span.offset),
        );
        Ok((Value::List(items), span))
    }

    fn expect_kind(&mut self, expected: &TokenKind, label: &str) -> Result<Span, ParseError> {
        let tok = self.peek().clone();
        if &tok.kind == expected {
            self.advance();
            Ok(tok.span)
        } else {
            Err(ParseError::new(
                format!("expected {}, found {}", label, tok.kind.describe()),
                tok.span,
            ))
        }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.cursor)
            .unwrap_or_else(|| self.tokens.last().expect("lexer always emits Eof"))
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if !matches!(tok.kind, TokenKind::Eof) {
            self.cursor += 1;
        }
        tok
    }

    fn is_eof(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Eof)
    }
}