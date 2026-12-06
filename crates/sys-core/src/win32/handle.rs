//! RAII handle wrappers ensuring zero Win32/SCM/Registry/GDI handle leaks.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows_sys::Win32::System::Registry::{HKEY, RegCloseKey};
use windows_sys::Win32::System::Services::{CloseServiceHandle, SC_HANDLE};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

/// Owned Win32 kernel `HANDLE` closed via `CloseHandle` on drop.
#[derive(Debug)]
pub struct OwnedHandle(HANDLE);

// SAFETY: Windows kernel handles are process-wide identifiers safe to move across threads.
unsafe impl Send for OwnedHandle {}
// SAFETY: Shared references only expose the raw handle value for read-only Win32 calls.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Wraps a raw handle if it is neither null nor `INVALID_HANDLE_VALUE`.
    #[must_use]
    pub fn new(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    /// Returns the raw Win32 handle.
    #[must_use]
    pub fn raw(&self) -> HANDLE {
        self.0
    }

    /// Releases ownership without closing the handle.
    #[must_use]
    pub fn into_raw(self) -> HANDLE {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is a valid owned handle not yet closed.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Owned Windows Registry `HKEY` closed via `RegCloseKey` on drop.
#[derive(Debug)]
pub struct OwnedRegKey(HKEY);

// SAFETY: `HKEY` handles returned by `RegOpenKeyExW`/`RegCreateKeyExW` are thread-safe to transfer.
unsafe impl Send for OwnedRegKey {}

impl OwnedRegKey {
    /// Wraps a non-null `HKEY`.
    #[must_use]
    pub fn new(raw: HKEY) -> Option<Self> {
        if raw.is_null() { None } else { Some(Self(raw)) }
    }

    /// Returns the raw `HKEY`.
    #[must_use]
    pub fn raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was opened by a registry open/create call and is owned here.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
}

/// Owned Service Control Manager handle (`SC_HANDLE`).
#[derive(Debug)]
pub struct OwnedServiceHandle(SC_HANDLE);

/// Alias for [`OwnedServiceHandle`] matching Win32 `SC_HANDLE` naming.
pub type OwnedScHandle = OwnedServiceHandle;

// SAFETY: `SC_HANDLE` is safe to transfer across threads.
unsafe impl Send for OwnedServiceHandle {}

impl OwnedServiceHandle {
    /// Wraps a non-null `SC_HANDLE`.
    #[must_use]
    pub fn new(raw: SC_HANDLE) -> Option<Self> {
        if raw.is_null() { None } else { Some(Self(raw)) }
    }

    /// Returns the raw `SC_HANDLE`.
    #[must_use]
    pub fn raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for OwnedServiceHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned SCM/service handle.
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

/// Owned Win32 `HICON` destroyed via `DestroyIcon` on drop.
#[derive(Debug)]
pub struct OwnedHIcon(HICON);

impl OwnedHIcon {
    /// Wraps a non-null `HICON`.
    #[must_use]
    pub fn new(raw: HICON) -> Option<Self> {
        if raw.is_null() { None } else { Some(Self(raw)) }
    }

    /// Returns the raw `HICON`.
    #[must_use]
    pub fn raw(&self) -> HICON {
        self.0
    }
}

impl Drop for OwnedHIcon {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned icon handle.
            unsafe {
                DestroyIcon(self.0);
            }
        }
    }
}

/// Owned GDI object (`HBITMAP`, etc.) freed via `DeleteObject` on drop.
#[derive(Debug)]
pub struct OwnedGdiObject(HGDIOBJ);

impl OwnedGdiObject {
    /// Wraps a non-null `HGDIOBJ`.
    #[must_use]
    pub fn new(raw: HGDIOBJ) -> Option<Self> {
        if raw.is_null() { None } else { Some(Self(raw)) }
    }

    /// Returns the raw `HGDIOBJ`.
    #[must_use]
    pub fn raw(&self) -> HGDIOBJ {
        self.0
    }
}

impl Drop for OwnedGdiObject {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned GDI object.
            unsafe {
                DeleteObject(self.0);
            }
        }
    }
}

/// Owned pointer allocated by Windows `LocalAlloc` (freed with `LocalFree`).
#[derive(Debug)]
pub struct OwnedLocalAlloc(*mut c_void);

impl OwnedLocalAlloc {
    /// Wraps a non-null `LocalAlloc`-allocated pointer.
    #[must_use]
    pub fn new(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    /// Returns the raw pointer.
    #[must_use]
    pub fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for OwnedLocalAlloc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by a Windows API requiring `LocalFree`.
            unsafe {
                LocalFree(self.0);
            }
            self.0 = null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_null_and_invalid_handles() {
        assert!(OwnedHandle::new(null_mut()).is_none());
        assert!(OwnedHandle::new(INVALID_HANDLE_VALUE).is_none());
        assert!(OwnedRegKey::new(null_mut()).is_none());
        assert!(OwnedServiceHandle::new(null_mut()).is_none());
        assert!(OwnedScHandle::new(null_mut()).is_none());
        assert!(OwnedHIcon::new(null_mut()).is_none());
        assert!(OwnedLocalAlloc::new(null_mut()).is_none());
    }
}
