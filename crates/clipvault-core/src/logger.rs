use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl LogLevel{
    pub fn as_str(self) -> &'static str{
        match self{
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
            LogLevel::Debug => "DUBUG",
        }
    }
}

pub struct RollingLogger{
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    min_level: LogLevel,
    file: Mutex<File>,
}

impl RollingLogger{
    pub fn open(
        path: impl AsRef<Path>,
        max_bytes: u64,
        max_files: usize,
        min_level: LogLevel,
    ) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent(){
            fs::create_dir_all(parent)?;
        }

        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(self {
            path,
            max_bytes: max_bytes.max(1024),
            max_files: max_files.max(1),
            min_level,
            file: Mutex::new(file),
        })
    }

    pub fn log(&self, level; LogLevel, component: &str, message: &str){
        if level > self.min_level{
            return;
        }


        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let sanitized = message.replace(['\r', '\n'], " ");
        let line = format!("[{}][{}][{}] {}\n", ts, level.as_str(), component, sanitized);

        if let Ok(mut guard) = self.file.lock(){
            let needs_rotate = guard
            .metadata()
            .map(|m| m.len() + line.len() as u64 > self.max_bytes)
            .unwrap_or(false);

        if needs_rotate{
            let _ =guard.flush();
            if let Ok(new_file) = self.rotate(){
                *guard = new_file;
            }
        }
        let _ = guard. write_all(line.as_bytes());
        let _ = guard.flush();
        }
    }
}