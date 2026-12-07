use std::fmt;

use super::ast::DurationUnit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub column: usize,
    pub offset: usize,
    pub len: usize,
}

impl Span {
    pub fn new(line: usize, column: usize, offset: usize, len: usize) -> Self {
        Self {
            line,
            column,
            offset,
            len,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    Ident(String),
    StringLit(String),
    IntLit(i64),
    DurationLit { value: u64, unit: DurationUnit },
    BoolLit(bool),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Equals,
    Comma,
    Plus,
    Eof,
}

impl TokenKind {
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Ident(s) => format!("identifier '{}'", s),
            TokenKind::StringLit(_) => "string literal".to_string(),
            TokenKind::IntLit(n) => format!("integer '{}'", n),
            TokenKind::DurationLit { value, unit } => format!("duration '{}{}'", value, unit),
            TokenKind::BoolLit(b) => format!("boolean '{}'", b),
            TokenKind::LBrace => "'{'".to_string(),
            TokenKind::RBrace => "'}'".to_string(),
            TokenKind::LBracket => "'['".to_string(),
            TokenKind::RBracket => "']'".to_string(),
            TokenKind::Equals => "'='".to_string(),
            TokenKind::Comma => "','".to_string(),
            TokenKind::Plus => "'+'".to_string(),
            TokenKind::Eof => "end of file".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl ParseError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }

    pub fn format_with_source(&self, source: &str) -> String {
        let mut out = format!(
            "error at line {}, column {}: {}\n",
            self.span.line, self.span.column, self.message
        );
        if let Some(src_line) = source.lines().nth(self.span.line.saturating_sub(1)) {
            let line_num = self.span.line.to_string();
            let pad = " ".repeat(line_num.len());
            let caret_offset = self.span.column.saturating_sub(1);
            let carets = "^".repeat(self.span.len.max(1));
            out.push_str(&format!(" {} | {}\n", line_num, src_line));
            out.push_str(&format!(" {} | {}{}", pad, " ".repeat(caret_offset), carets));
        }
        out
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.span.line, self.span.column, self.message
        )
    }
}

impl std::error::Error for ParseError {}
