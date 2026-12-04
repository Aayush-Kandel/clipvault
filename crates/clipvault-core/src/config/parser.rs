use super::ast::{Block, Document, DurationValue, Property, Statement, Value};
use super::token::{ParseError, Span, Token, TokenKind};

pub struct Parser{
    tokens: Vec<Token>,
    cursor: usize,
}

impl Parser{
    pub fn new(tokens: Vec<Token>) -> Self{
        Self{tokens, cursor: 0}
    }

    pub fn parse_document(mut self) -> Result<Document, ParseError>{
        let mut statements = Vec::new();
        while !self.is_eof(){
            statements.push(self.parse_statement()?);
        }
        Ok(Document {statements})
    }

    fn parse_statement(&mut self) -> Result<Statement, ParseError>{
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

        match &self.peek().kind{
            TokenKind::LBrace => {
                let block = self.parse_block(name, name_tok.span)?;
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

    fn parse_block(&mut self, name: String, name_span: Span) -> Result<Block, ParseError>{
        let open_span = self.expect_kind(&TokenKind::LBrace, "'{'")?;
        let mut statements = Vec::new();

        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof){
            statements.push(self.parse_statement()?);
        }

        if matches!(self.peek().kind, TokenKind::Eof){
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

    fn parse_value(&mut self) -> Result<(Value, Span), ParseError>{
        let tok = self.peek().clone();
        match tok.kind{
            TokenKind::StringLit(s) => {
                self.advance();
                Ok((Value::String(s), tok.span))
            }
            TokenKind::IntLit(n) => {
                self.advance();
                Ok((Value::Bool(b), tok.span))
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
        }
    }
}