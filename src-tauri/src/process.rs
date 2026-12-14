pub(crate) fn terminate_process_by_pid(pid: u32) {
    unsafe {
        let handle = windows_sys::Win32::System::Threading::OpenProcess(
            0x0001, // PROCESS_TERMINATE
            0,
            pid,
        );
        if !handle.is_null() {
            windows_sys::Win32::System::Threading::TerminateProcess(handle, 1);
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
    }
}

pub(crate) fn suspend_process(pid: u32) {
    unsafe {
        let handle = windows_sys::Win32::System::Threading::OpenProcess(
            0x0800, // PROCESS_SUSPEND_RESUME
            0,
            pid,
        );
        if !handle.is_null() {
            let ntdll = windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(
                c"ntdll.dll".as_ptr().cast(),
            );
            if !ntdll.is_null() {
                let func = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                    ntdll,
                    c"NtSuspendProcess".as_ptr().cast(),
                );
                if let Some(f) = func {
                    let suspend: extern "system" fn(*mut std::ffi::c_void) -> i32 =
                        std::mem::transmute(f);
                    suspend(handle);
                }
            }
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
    }
}

pub(crate) fn resume_process(pid: u32) {
    unsafe {
        let handle = windows_sys::Win32::System::Threading::OpenProcess(
            0x0800, // PROCESS_SUSPEND_RESUME
            0,
            pid,
        );
        if !handle.is_null() {
            let ntdll = windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(
                c"ntdll.dll".as_ptr().cast(),
            );
            if !ntdll.is_null() {
                let func = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                    ntdll,
                    c"NtResumeProcess".as_ptr().cast(),
                );
                if let Some(f) = func {
                    let resume: extern "system" fn(*mut std::ffi::c_void) -> i32 =
                        std::mem::transmute(f);
                    resume(handle);
                }
            }
            windows_sys::Win32::Foundation::CloseHandle(handle);
        }
    }
}

/// Whether a process with this id is still running. When it cannot tell (for
/// example access denied), it answers yes, so that process's files are left alone.
#[cfg(feature = "portable")]
pub(crate) fn is_process_alive(pid: u32) -> bool {
    unsafe {
        let handle = windows_sys::Win32::System::Threading::OpenProcess(
            0x1000, // PROCESS_QUERY_LIMITED_INFORMATION
            0,
            pid,
        );
        if handle.is_null() {
            // ERROR_INVALID_PARAMETER: no process has this id.
            return windows_sys::Win32::Foundation::GetLastError() != 87;
        }
        let mut code = 0u32;
        let ok = windows_sys::Win32::System::Threading::GetExitCodeProcess(handle, &mut code);
        windows_sys::Win32::Foundation::CloseHandle(handle);
        ok == 0 || code == 259 // STILL_ACTIVE
    }
}
