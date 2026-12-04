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
        }
    }
}