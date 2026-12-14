//! Native Win32 system tray icon (`Shell_NotifyIconW`) with live CPU/RAM/GPU tooltip,
//! localized right-click menu (`TrackPopupMenuEx`), and automatic Explorer-restart recovery
//! (`TaskbarCreated`).

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, bounded};
use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, IMAGE_ICON, LR_SHARED, LoadImageW, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};

use crate::error::{Result, SysError};
use crate::win32::strings::to_wide_null;

const TRAY_ICON_ID: u32 = 1;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 2;
const WM_TRAY_UPDATE_MENU: u32 = WM_APP + 3;

const CMD_OPEN: u32 = 1001;
const CMD_TOGGLE_TOPMOST: u32 = 1002;
const CMD_NATIVE_TASKMGR: u32 = 1003;
const CMD_QUIT: u32 = 1004;

/// User interaction emitted by the system tray icon or its context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Restore,
    ToggleAlwaysOnTop,
    OpenNativeTaskMgr,
    Quit,
}

/// Localized labels and toggle state for the native Win32 tray context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuLabels {
    pub open: String,
    pub always_on_top: String,
    pub native_taskmgr: String,
    pub quit: String,
    pub is_always_on_top: bool,
}

struct SharedTrayState {
    tooltip: String,
    labels: TrayMenuLabels,
}

struct WindowUserState {
    shared: Arc<Mutex<SharedTrayState>>,
    tx: Sender<TrayEvent>,
    taskbar_created_msg: u32,
    nid: NOTIFYICONDATAW,
}

/// Encodes `text` into a fixed 128-`u16` NUL-terminated buffer (`NOTIFYICONDATAW::szTip`),
/// safely respecting UTF-16 code unit and surrogate boundaries.
#[must_use]
pub fn format_tray_tip_utf16(text: &str) -> [u16; 128] {
    let mut out = [0u16; 128];
    let mut idx = 0usize;
    for unit in text.encode_utf16() {
        if idx >= 127 {
            break;
        }
        // Do not leave a dangling high surrogate at index 126.
        if idx == 126 && (0xD800..=0xDBFF).contains(&unit) {
            break;
        }
        out[idx] = unit;
        idx += 1;
    }
    out[idx] = 0;
    out
}

fn send_event(tx: &Sender<TrayEvent>, ev: TrayEvent) {
    let _ = tx.try_send(ev);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` stores a valid `*mut WindowUserState` during window lifetime.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowUserState;
    if ptr.is_null() {
        // SAFETY: Standard fallback window procedure.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `ptr` lives on the tray thread stack until after `DestroyWindow` returns.
    let st = unsafe { &mut *ptr };

    if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
        // Re-register tray icon seamlessly when `explorer.exe` restarts.
        // SAFETY: `st.nid` is fully initialized with valid `hwnd` and icon handle.
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &st.nid);
        }
        return 0;
    }

    match msg {
        WM_TRAY_CALLBACK => {
            let event = (lparam as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    send_event(&st.tx, TrayEvent::Restore);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    show_tray_context_menu(hwnd, st);
                }
                _ => {}
            }
            0
        }
        WM_TRAY_UPDATE_TIP => {
            let tip = { st.shared.lock().tooltip.clone() };
            st.nid.szTip = format_tray_tip_utf16(&tip);
            // SAFETY: `st.nid` points to valid `NOTIFYICONDATAW`.
            unsafe {
                Shell_NotifyIconW(NIM_MODIFY, &st.nid);
            }
            0
        }
        WM_TRAY_UPDATE_MENU => {
            // Labels are read on demand when `WM_RBUTTONUP` opens the menu.
            0
        }
        WM_CLOSE => {
            // SAFETY: `st.nid` identifies our registered tray icon.
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &st.nid);
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: Terminates the tray thread's `GetMessageW` loop cleanly.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                PostQuitMessage(0);
            }
            0
        }
        // SAFETY: Forward unhandled messages to `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn show_tray_context_menu(hwnd: HWND, st: &WindowUserState) {
    let labels = st.shared.lock().labels.clone();
    // SAFETY: Creates a temporary Win32 popup menu destroyed immediately below.
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return;
    }

    let w_open = to_wide_null(&labels.open);
    let w_topmost = to_wide_null(&labels.always_on_top);
    let w_taskmgr = to_wide_null(&labels.native_taskmgr);
    let w_quit = to_wide_null(&labels.quit);

    let topmost_flag = MF_STRING
        | if labels.is_always_on_top {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };

    // SAFETY: All strings are NUL-terminated UTF-16 buffers alive until `TrackPopupMenuEx` ends.
    unsafe {
        AppendMenuW(hmenu, MF_STRING, CMD_OPEN as usize, w_open.as_ptr());
        AppendMenuW(
            hmenu,
            topmost_flag,
            CMD_TOGGLE_TOPMOST as usize,
            w_topmost.as_ptr(),
        );
        AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_NATIVE_TASKMGR as usize,
            w_taskmgr.as_ptr(),
        );
        AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
        AppendMenuW(hmenu, MF_STRING, CMD_QUIT as usize, w_quit.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // Microsoft KB135788: `SetForegroundWindow` + `PostMessageW(WM_NULL)` ensures popup
        // menu closes reliably whenever the user clicks outside it.
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            pt.x,
            pt.y,
            hwnd,
            null(),
        ) as u32;
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(hmenu);

        match cmd {
            CMD_OPEN => send_event(&st.tx, TrayEvent::Restore),
            CMD_TOGGLE_TOPMOST => send_event(&st.tx, TrayEvent::ToggleAlwaysOnTop),
            CMD_NATIVE_TASKMGR => send_event(&st.tx, TrayEvent::OpenNativeTaskMgr),
            CMD_QUIT => send_event(&st.tx, TrayEvent::Quit),
            _ => {}
        }
    }
}

/// RAII Win32 system tray icon controller running its own lightweight message loop thread.
pub struct TrayController {
    hwnd_addr: usize,
    shared: Arc<Mutex<SharedTrayState>>,
    thread: Option<JoinHandle<()>>,
}

impl TrayController {
    /// Registers the `rustmgr` tray icon and returns `(controller, event_receiver)`.
    pub fn new(
        initial_tooltip: String,
        initial_labels: TrayMenuLabels,
    ) -> Result<(Self, Receiver<TrayEvent>)> {
        let shared = Arc::new(Mutex::new(SharedTrayState {
            tooltip: initial_tooltip,
            labels: initial_labels,
        }));
        let (tx, rx) = bounded(32);
        let (ready_tx, ready_rx) = bounded::<std::result::Result<usize, SysError>>(1);
        let shared_thread = Arc::clone(&shared);

        let handle = thread::Builder::new()
            .name("rustmgr-tray".to_string())
            .spawn(move || {
                let class_name = to_wide_null("rustmgr_tray_host_v1");
                let win_title = to_wide_null("rustmgr tray");
                let taskbar_msg_name = to_wide_null("TaskbarCreated");

                // SAFETY: `GetModuleHandleW(null())` yields current module instance.
                let hinst = unsafe { GetModuleHandleW(null()) };
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(tray_wnd_proc),
                    hInstance: hinst,
                    lpszClassName: class_name.as_ptr(),
                    // SAFETY: Zero-initialized default fields.
                    ..unsafe { zeroed() }
                };
                // SAFETY: `wc` is valid with static wndproc and NUL-terminated class name.
                let atom = unsafe { RegisterClassExW(&wc) };
                if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
                    let _ = ready_tx.send(Err(SysError::last_win32("RegisterClassExW(tray)")));
                    return;
                }

                // Use a top-level hidden window (NOT `HWND_MESSAGE`) so `TaskbarCreated`
                // broadcasts reach this window when Explorer restarts.
                // SAFETY: Standard hidden helper window creation.
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        win_title.as_ptr(),
                        0,
                        0,
                        0,
                        0,
                        0,
                        null_mut(),
                        null_mut(),
                        hinst,
                        null(),
                    )
                };
                if hwnd.is_null() {
                    let _ = ready_tx.send(Err(SysError::last_win32("CreateWindowExW(tray)")));
                    return;
                }

                // SAFETY: Loads small embedded icon resource #1 (`MAKEINTRESOURCEW(1)` from `rustmgr.rc`).
                #[allow(clippy::manual_dangling_ptr)]
                const IDI_APP_ICON: *const u16 = 1usize as *const u16;
                let icon = unsafe {
                    let cx = GetSystemMetrics(SM_CXSMICON).max(16);
                    let cy = GetSystemMetrics(SM_CYSMICON).max(16);
                    LoadImageW(hinst, IDI_APP_ICON, IMAGE_ICON, cx, cy, LR_SHARED)
                };
                // SAFETY: Standard Windows registered message lookup.
                let taskbar_created_msg =
                    unsafe { RegisterWindowMessageW(taskbar_msg_name.as_ptr()) };

                let tip_text = { shared_thread.lock().tooltip.clone() };
                // SAFETY: Zero-initialized `NOTIFYICONDATAW` with exact `cbSize`.
                let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
                nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = TRAY_ICON_ID;
                nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
                nid.uCallbackMessage = WM_TRAY_CALLBACK;
                nid.hIcon = icon;
                nid.szTip = format_tray_tip_utf16(&tip_text);

                let mut user_state = WindowUserState {
                    shared: shared_thread,
                    tx,
                    taskbar_created_msg,
                    nid,
                };
                // SAFETY: `user_state` stays pinned on stack until after `GetMessageW` exits.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw mut user_state) as isize);
                    if Shell_NotifyIconW(NIM_ADD, &user_state.nid) == 0 {
                        let err = SysError::last_win32("Shell_NotifyIconW(NIM_ADD)");
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        DestroyWindow(hwnd);
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                }

                let _ = ready_tx.send(Ok(hwnd as usize));

                // SAFETY: Standard Win32 message pump for `hwnd`.
                let mut msg: MSG = unsafe { zeroed() };
                loop {
                    let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
                    if ret <= 0 {
                        break;
                    }
                    unsafe {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })
            .map_err(|e| SysError::InvalidInput(format!("failed to spawn tray thread: {e}")))?;

        match ready_rx.recv() {
            Ok(Ok(hwnd_addr)) => Ok((
                Self {
                    hwnd_addr,
                    shared,
                    thread: Some(handle),
                },
                rx,
            )),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(SysError::InvalidInput(
                    "tray thread exited before initialization".to_string(),
                ))
            }
        }
    }

    /// Updates the hover tooltip displayed by the system tray icon.
    pub fn update_tooltip(&self, text: &str) {
        {
            let mut st = self.shared.lock();
            if st.tooltip == text {
                return;
            }
            st.tooltip.clear();
            st.tooltip.push_str(text);
        }
        if self.hwnd_addr != 0 {
            // SAFETY: `self.hwnd_addr` is valid until `Drop` posts `WM_CLOSE`.
            unsafe {
                PostMessageW(self.hwnd_addr as HWND, WM_TRAY_UPDATE_TIP, 0, 0);
            }
        }
    }

    /// Updates localized labels and checkmark state for the tray context menu.
    pub fn update_menu(&self, labels: TrayMenuLabels) {
        {
            let mut st = self.shared.lock();
            if st.labels == labels {
                return;
            }
            st.labels = labels;
        }
        if self.hwnd_addr != 0 {
            // SAFETY: `self.hwnd_addr` is valid until `Drop` posts `WM_CLOSE`.
            unsafe {
                PostMessageW(self.hwnd_addr as HWND, WM_TRAY_UPDATE_MENU, 0, 0);
            }
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        if self.hwnd_addr != 0 {
            // SAFETY: Signals tray thread to call `NIM_DELETE`, destroy window, and exit loop.
            unsafe {
                PostMessageW(self.hwnd_addr as HWND, WM_CLOSE, 0, 0);
            }
            self.hwnd_addr = 0;
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_tooltip_utf16_clamps_and_avoids_split_surrogate_pairs() {
        let short = format_tray_tip_utf16("rustmgr — ЦП 12%");
        let nul_pos = short
            .iter()
            .position(|&c| c == 0)
            .expect("must be nul-terminated");
        assert!(nul_pos > 0 && nul_pos < 128);

        let long_ascii = "A".repeat(200);
        let buf = format_tray_tip_utf16(&long_ascii);
        assert_eq!(buf[127], 0);
        assert_eq!(buf[126], b'A' as u16);

        // Construct string with 126 ASCII bytes followed by a 2-unit UTF-16 emoji.
        let boundary = format!("{}🚀", "x".repeat(126));
        let buf = format_tray_tip_utf16(&boundary);
        assert_eq!(
            buf[126], 0,
            "must not leave trailing unpaired high surrogate"
        );
    }
}
