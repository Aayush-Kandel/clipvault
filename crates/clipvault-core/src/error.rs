use std::fmt;

#[derive(Debug)]
pub enum CoreError {
    Io(std::io::Error),
    Config(crate::config::ParseError),
    Other(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result{
        match self{
            CoreError::Io(e) => write!(f, "I/O error: {}", e),
            CoreError::Config(e) => write!(f, "{}", e),
            CoreError::Other(msg) => write!(f, "{}", msg),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<std::io::Error> for CoreError{
    fn from(e: std::io::Error) -> Self{
        CoreError::Io(e)
    }
}

impl From<crate::config::ParseError> for CoreError{
    fn from(e: crate::config::ParseError) -> Self{
        CoreError::Config(e)
    }
}