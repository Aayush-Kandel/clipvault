pub mod sim;
pub mod timer;

#[cfd(windows)]
pub mod win32;

use std::collections::HashMap;
use std::time::Duration;

pub use timer::TaskId;
use timer::TimerHeap;

