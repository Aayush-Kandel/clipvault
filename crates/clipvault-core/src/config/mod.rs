pub mod ast;
pub mod lexer;
pub mod parser;
pub mod token;
pub mod validator;

pub use ast::{ClipVaultConfig, DurationUnit, DurationValue, KeyChord, KeyModifier};
pub use token::{ParseError, Span};

/// parse and semantically validate .cvconf config string.
pub fn parse_config(source: &str) -> Result<ClipVaultConfig, ParseError>{
    let tokens = lexer::Lexer::new(source).tokenize()?;
    let document = parser::Parser::new(tokens).parse_document()?;
    validator::validate(&document)
}