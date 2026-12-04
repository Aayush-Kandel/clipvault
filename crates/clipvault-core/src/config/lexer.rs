use super::ast::DurationUnit;
use super::token::{ParseError, Span, Token, TokenKind};

pub struct Lexer<'a>{
    src: &'a str,
    pos: usize,
    line: usize,
    column: usize,
}

impl<'a> Lexer<'a>{
    pub fn new(src: &'a str) -> Self{
        Self{
            src,
            pos: 0,
            line: 1,
            column: 1,
        }
    }
}

pub fn tokenize(mut self) -> Result<Vec<Token>, ParseError>{
    let mut tokens = Vec::new();
    loop{
        self.skip_whitespace_and_comments();
        let start_line = self.line;
        let start_col = self.column;
        let start_pos = self.pos;

        let Some(ch) = self.peek() else{
            tokens.push(Token {
                kind: TokenKind::Eof,
                span: Span::new(Start_line, start_col, start_pos, 0),
            });
            return Ok(tokens);
        };

        let token = match ch{
            '{' => {
                self.advance();
                Token{
                    kind: TokenKind::LBrace,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            '}' => {
                self.advance();
                Token{
                    kind: TokenKind::RBrace,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            '[' => {
                self.advance();
                Token{
                    kind: TokenKind::LBracket,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            ']' => {
                self.advance();
                Token{
                    kind: TokenKind::RBracket,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            ',' => {
                self.advance();
                Token{
                    kind: TokenKind::Comma,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            '=' => {
                self.advance();
                Token{
                    kind: TokenKind::Equals,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            '+' => {
                self.advance();
                Token{
                    kind: TokenKind::Plus,
                    span: Span::new(start_line, start_col, start_pos, 1),
                }
            }
            '"' => self.lex_string()?,
            '-' | '0'..='9' => self.lex_number_or_duration()?,
            c if is_ident_start(c) => self.lex_indent_or_bool(),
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

fn peek(&self) -> Option<char>{
    self.src[self.pos..].chars().next()
}

fn peek_next(&self) -> Option<char>{
    let mut iter = self.src[self.pos..].chars();
    iter.next()?;
    iter.next()
}

fn advance(&mut self) -> Option<char> {
    let ch = self.peek()?;
    self.pos += ch.len_utf8();
}