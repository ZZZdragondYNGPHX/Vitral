#[cfg(windows)]
mod windows_clipboard;
#[cfg(any(windows, test))]
mod windows_dib;
#[cfg(windows)]
pub mod windows_host;
#[cfg(windows)]
mod windows_quick_paste;
