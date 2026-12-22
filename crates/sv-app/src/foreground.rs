//! Bringing the SuperView window to the front when a second launch hands it a file.
//!
//! Windows keeps a program in the background from taking the focus away from the one the
//! user is working in. The newly started copy may: it was just launched by the user. So it
//! first allows any process to come forward, then the running copy raises its own window.

/// In the copy that is about to hand over its file: let the running copy come forward.
pub fn allow_others() {
    #[cfg(windows)]
    {
        const ASFW_ANY: u32 = u32::MAX;
        unsafe { win::AllowSetForegroundWindow(ASFW_ANY) };
    }
}

/// In the running copy: restore the window if minimized and bring it to the front.
pub fn raise_own_window() {
    #[cfg(windows)]
    unsafe {
        let Some(window) = win::own_window() else { return };
        const SW_RESTORE: i32 = 9;
        if win::IsIconic(window) != 0 {
            win::ShowWindow(window, SW_RESTORE);
        }
        // Joining the input of the window in front lets ours take its place even where
        // the permission above is not enough.
        let front = win::GetForegroundWindow();
        let ours = win::GetCurrentThreadId();
        let theirs = if front.is_null() { 0 } else { win::GetWindowThreadProcessId(front, std::ptr::null_mut()) };
        let joined = theirs != 0 && theirs != ours && win::AttachThreadInput(ours, theirs, 1) != 0;
        win::BringWindowToTop(window);
        win::SetForegroundWindow(window);
        if joined {
            win::AttachThreadInput(ours, theirs, 0);
        }
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    pub type Hwnd = *mut c_void;

    #[link(name = "user32")]
    extern "system" {
        pub fn AllowSetForegroundWindow(process_id: u32) -> i32;
        pub fn GetForegroundWindow() -> Hwnd;
        pub fn SetForegroundWindow(window: Hwnd) -> i32;
        pub fn BringWindowToTop(window: Hwnd) -> i32;
        pub fn ShowWindow(window: Hwnd, command: i32) -> i32;
        pub fn IsIconic(window: Hwnd) -> i32;
        pub fn IsWindowVisible(window: Hwnd) -> i32;
        pub fn GetWindowThreadProcessId(window: Hwnd, process_id: *mut u32) -> u32;
        pub fn AttachThreadInput(attach: u32, to: u32, on: i32) -> i32;
        pub fn EnumWindows(callback: unsafe extern "system" fn(Hwnd, isize) -> i32, data: isize) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetCurrentThreadId() -> u32;
        pub fn GetCurrentProcessId() -> u32;
    }

    /// The visible top-level window of this process.
    pub fn own_window() -> Option<Hwnd> {
        unsafe extern "system" fn visit(window: Hwnd, data: isize) -> i32 {
            let found = unsafe { &mut *(data as *mut Option<Hwnd>) };
            let mut process = 0u32;
            unsafe { GetWindowThreadProcessId(window, &mut process) };
            if process == unsafe { GetCurrentProcessId() } && unsafe { IsWindowVisible(window) } != 0 {
                *found = Some(window);
                return 0;
            }
            1
        }
        let mut found: Option<Hwnd> = None;
        unsafe { EnumWindows(visit, &mut found as *mut Option<Hwnd> as isize) };
        found
    }
}
