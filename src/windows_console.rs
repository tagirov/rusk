/// Windows console initialization for ANSI color support
#[cfg(windows)]
pub fn enable_ansi_support() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };

    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if !handle.is_null() && handle != (-1i32 as *mut _) {
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                let new_mode = mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
                SetConsoleMode(handle, new_mode);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn enable_ansi_support() {
    // No-op on non-Windows platforms
}

/// For the time a program runs in the place of rusk (Windows has no exec):
/// Ctrl+C goes to every process of the console, and is the program's to
/// answer. Ending on it, rusk would give the prompt back while the program
/// still runs. A handler, not `SetConsoleCtrlHandler(NULL, TRUE)`: that one
/// the program would inherit, and be deaf to Ctrl+C itself.
#[cfg(windows)]
pub fn leave_ctrl_c_to_the_program() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

    unsafe extern "system" fn handled(_event: u32) -> windows_sys::core::BOOL {
        1
    }
    // SAFETY: the handler touches nothing and lives as long as the process.
    unsafe {
        SetConsoleCtrlHandler(Some(handled), 1);
    }
}

#[cfg(not(windows))]
pub fn leave_ctrl_c_to_the_program() {
    // No-op on non-Windows platforms
}
