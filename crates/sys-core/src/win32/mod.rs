//! Internal low-level Win32 and NTAPI helpers.

pub mod handle;
pub mod ntapi;
pub mod privilege;
pub mod strings;
pub mod tray;

pub use privilege::{
    is_current_process_main_window_iconic, is_current_process_main_window_visible,
    trim_process_working_set,
};
