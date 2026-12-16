//! Win32 and CRT shims for the manual loader. On Windows the
//! operating system provides these and this table only feeds
//! esp-check loadability reporting. Anything not listed traps
//! by name when called instead of failing the load, so a gauge
//! that needs one missing function for a side feature still
//! runs its main path.

use super::{gdi, shim_string, shim_wide_string, with_state};
use std::alloc::Layout;

pub fn lookup(dll: &str, name: Option<&str>, ordinal: Option<u16>) -> Option<usize> {
    let dll = dll
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(".dll")
        .to_string();
    if dll == "dsound" && ordinal == Some(1) {
        return Some(direct_sound_create as *const () as usize);
    }
    let name = name?;
    if let Some(address) = gdi::lookup(&dll, name) {
        return Some(address);
    }
    let address = match (dll.as_str(), name) {
        // KERNEL32 core
        ("kernel32", "GetModuleHandleA") => get_module_handle_a as *const () as usize,
        ("kernel32", "GetModuleHandleW") => get_module_handle_w as *const () as usize,
        ("kernel32", "GetProcAddress") => get_proc_address as *const () as usize,
        ("kernel32", "GetCurrentProcess") => get_current_process as *const () as usize,
        ("kernel32", "GetCurrentThread") => get_current_process as *const () as usize,
        ("kernel32", "GetCurrentProcessId") => get_current_process_id as *const () as usize,
        ("kernel32", "GetCurrentThreadId") => get_current_process_id as *const () as usize,
        ("kernel32", "GetTickCount") => get_tick_count as *const () as usize,
        ("kernel32", "GetTickCount64") => get_tick_count64 as *const () as usize,
        ("kernel32", "QueryPerformanceCounter") => query_performance as *const () as usize,
        ("kernel32", "QueryPerformanceFrequency") => query_frequency as *const () as usize,
        ("kernel32", "Sleep") => sleep as *const () as usize,
        ("kernel32", "GetLastError") => get_last_error as *const () as usize,
        ("kernel32", "SetLastError") => set_last_error as *const () as usize,
        ("kernel32", "GetProcessHeap") => get_process_heap as *const () as usize,
        ("kernel32", "HeapAlloc") => heap_alloc as *const () as usize,
        ("kernel32", "HeapFree") => heap_free as *const () as usize,
        ("kernel32", "HeapReAlloc") => heap_realloc as *const () as usize,
        ("kernel32", "GetModuleFileNameA") => get_module_file_name_a as *const () as usize,
        ("kernel32", "GetModuleFileNameW") => get_module_file_name_w as *const () as usize,
        ("kernel32", "IsDebuggerPresent") => zero as *const () as usize,
        ("kernel32", "GetSystemTimeAsFileTime") => system_time as *const () as usize,
        ("kernel32", "GetLocalTime") => local_time as *const () as usize,
        ("kernel32", "GetSystemTime") => local_time as *const () as usize,
        ("kernel32", "InitializeCriticalSection") => noop1 as *const () as usize,
        ("kernel32", "InitializeCriticalSectionAndSpinCount") => one2 as *const () as usize,
        ("kernel32", "EnterCriticalSection") => noop1 as *const () as usize,
        ("kernel32", "LeaveCriticalSection") => noop1 as *const () as usize,
        ("kernel32", "DeleteCriticalSection") => noop1 as *const () as usize,
        ("kernel32", "TryEnterCriticalSection") => one1 as *const () as usize,
        ("kernel32", "TlsAlloc") => tls_alloc as *const () as usize,
        ("kernel32", "TlsGetValue") => tls_get as *const () as usize,
        ("kernel32", "TlsSetValue") => tls_set as *const () as usize,
        ("kernel32", "TlsFree") => one1 as *const () as usize,
        ("kernel32", "FlsAlloc") => tls_alloc1 as *const () as usize,
        ("kernel32", "FlsGetValue") => tls_get as *const () as usize,
        ("kernel32", "FlsSetValue") => tls_set as *const () as usize,
        ("kernel32", "FlsFree") => one1 as *const () as usize,
        ("kernel32", "CreateFileA") => create_file_denied as *const () as usize,
        ("kernel32", "CreateFileW") => create_file_denied as *const () as usize,
        ("kernel32", "CloseHandle") => one1 as *const () as usize,
        ("kernel32", "GetStdHandle") => zero1 as *const () as usize,
        ("kernel32", "GetConsoleMode") => zero2 as *const () as usize,
        ("kernel32", "WriteConsoleA") => zero as *const () as usize,
        ("kernel32", "WriteConsoleW") => zero as *const () as usize,
        ("kernel32", "SetConsoleMode") => one2 as *const () as usize,
        ("kernel32", "GetConsoleOutputCP") => codepage as *const () as usize,
        ("kernel32", "GetACP") => codepage as *const () as usize,
        ("kernel32", "GetOEMCP") => codepage as *const () as usize,
        ("kernel32", "IsValidCodePage") => one1 as *const () as usize,
        ("kernel32", "MultiByteToWideChar") => multi_to_wide as *const () as usize,
        ("kernel32", "WideCharToMultiByte") => wide_to_multi as *const () as usize,
        ("kernel32", "GetStringTypeW") => string_type_w as *const () as usize,
        ("kernel32", "LCMapStringW") => lc_map_w as *const () as usize,
        ("kernel32", "GetLocaleInfoW") => zero as *const () as usize,
        ("kernel32", "GetUserDefaultLCID") => lcid as *const () as usize,
        ("kernel32", "GetThreadLocale") => lcid as *const () as usize,
        ("kernel32", "SetThreadLocale") => one1 as *const () as usize,
        ("kernel32", "RtlCaptureContext") => noop1 as *const () as usize,
        ("kernel32", "RtlLookupFunctionEntry") => zero3 as *const () as usize,
        ("kernel32", "RtlVirtualUnwind") => zero as *const () as usize,
        ("kernel32", "RaiseException") => raise_exception as *const () as usize,
        ("kernel32", "UnhandledExceptionFilter") => zero1 as *const () as usize,
        ("kernel32", "SetUnhandledExceptionFilter") => zero1 as *const () as usize,
        ("kernel32", "IsProcessorFeaturePresent") => zero1 as *const () as usize,
        ("kernel32", "InitializeSListHead") => noop1 as *const () as usize,
        ("kernel32", "QueryDepthSList") => zero1 as *const () as usize,
        ("kernel32", "DecodePointer") => identity as *const () as usize,
        ("kernel32", "EncodePointer") => identity as *const () as usize,
        ("kernel32", "GetEnvironmentStringsW") => environment_w as *const () as usize,
        ("kernel32", "FreeEnvironmentStringsW") => one1 as *const () as usize,
        ("kernel32", "GetCommandLineA") => command_line_a as *const () as usize,
        ("kernel32", "GetCommandLineW") => command_line_w as *const () as usize,
        ("kernel32", "GetStartupInfoW") => startup_info as *const () as usize,
        ("kernel32", "GetFileType") => zero1 as *const () as usize,
        ("kernel32", "SetHandleCount") => identity as *const () as usize,
        ("kernel32", "GetVersion") => version as *const () as usize,
        ("kernel32", "GetVersionExA") => version_ex as *const () as usize,
        ("kernel32", "GetVersionExW") => version_ex as *const () as usize,
        ("kernel32", "OutputDebugStringA") => debug_string_a as *const () as usize,
        ("kernel32", "OutputDebugStringW") => debug_string_w as *const () as usize,
        ("kernel32", "InterlockedIncrement") => interlocked_inc as *const () as usize,
        ("kernel32", "InterlockedDecrement") => interlocked_dec as *const () as usize,
        ("kernel32", "InterlockedExchange") => interlocked_exchange as *const () as usize,
        ("kernel32", "InterlockedCompareExchange") => interlocked_cas as *const () as usize,
        ("kernel32", "VirtualAlloc") => virtual_alloc as *const () as usize,
        ("kernel32", "VirtualFree") => virtual_free as *const () as usize,
        ("kernel32", "VirtualProtect") => virtual_protect as *const () as usize,
        ("kernel32", "LoadLibraryA") => load_library_denied as *const () as usize,
        ("kernel32", "LoadLibraryW") => load_library_denied as *const () as usize,
        ("kernel32", "FreeLibrary") => one1 as *const () as usize,
        ("kernel32", "DisableThreadLibraryCalls") => one1 as *const () as usize,
        ("kernel32", "CreateEventW") => create_event as *const () as usize,
        ("kernel32", "CreateEventA") => create_event as *const () as usize,
        ("kernel32", "SetEvent") => one1 as *const () as usize,
        ("kernel32", "ResetEvent") => one1 as *const () as usize,
        ("kernel32", "WaitForSingleObject") => zero2 as *const () as usize,
        ("kernel32", "ReadFile") => zero as *const () as usize,
        ("kernel32", "WriteFile") => zero as *const () as usize,
        ("kernel32", "CancelIo") => one1 as *const () as usize,
        ("kernel32", "BindIoCompletionCallback") => zero3 as *const () as usize,
        ("kernel32", "FormatMessageA") => zero as *const () as usize,
        ("kernel32", "FormatMessageW") => zero as *const () as usize,
        ("kernel32", "GetEnvironmentVariableA") => zero3 as *const () as usize,
        ("kernel32", "GetEnvironmentVariableW") => zero3 as *const () as usize,
        ("kernel32", "GetCurrentDirectoryW") => zero2 as *const () as usize,
        ("kernel32", "GetPrivateProfileIntA") => private_profile_int as *const () as usize,
        ("kernel32", "GetPrivateProfileStringA") => private_profile_string as *const () as usize,
        ("kernel32", "GetPrivateProfileStringW") => private_profile_string_w as *const () as usize,
        ("kernel32", "GetPrivateProfileSectionW") => zero as *const () as usize,
        ("kernel32", "TerminateProcess") => terminate_process as *const () as usize,
        ("kernel32", "WaitNamedPipeW") => zero2 as *const () as usize,
        ("kernel32", "lstrcmpiA") => crt_strcmp as *const () as usize,
        ("kernel32", "lstrcmpA") => crt_strcmp as *const () as usize,
        ("kernel32", "lstrcmpiW") => wide_strcmp as *const () as usize,
        ("kernel32", "lstrcmpW") => wide_strcmp as *const () as usize,
        ("advapi32", "RegOpenKeyExW") => reg_denied as *const () as usize,
        ("advapi32", "RegOpenKeyExA") => reg_denied as *const () as usize,
        ("advapi32", "RegQueryValueExW") => reg_denied as *const () as usize,
        ("advapi32", "RegQueryValueExA") => reg_denied as *const () as usize,
        ("advapi32", "RegCloseKey") => zero1 as *const () as usize,
        ("psapi", "GetModuleFileNameExA") => module_file_name_ex as *const () as usize,
        ("shlwapi", "PathCombineW") => path_combine_w as *const () as usize,
        ("shlwapi", "PathRemoveFileSpecA") => path_remove_spec_a as *const () as usize,
        ("version", "GetFileVersionInfoSizeA") => zero2 as *const () as usize,
        ("version", "GetFileVersionInfoA") => zero as *const () as usize,
        ("version", "VerQueryValueA") => zero as *const () as usize,
        ("ole32", "CoTaskMemFree") => noop1 as *const () as usize,
        ("shell32", "SHGetKnownFolderPath") => zero as *const () as usize,
        // CRT: memory and strings, also under api-ms-win-crt-*
        (_, "malloc") => crt_malloc as *const () as usize,
        (_, "calloc") => crt_calloc as *const () as usize,
        (_, "free") => crt_free as *const () as usize,
        (_, "realloc") => crt_realloc as *const () as usize,
        (_, "memcpy") => crt_memcpy as *const () as usize,
        (_, "memmove") => crt_memcpy as *const () as usize,
        (_, "memset") => crt_memset as *const () as usize,
        (_, "memcmp") => crt_memcmp as *const () as usize,
        (_, "memchr") => crt_memchr as *const () as usize,
        (_, "strlen") => crt_strlen as *const () as usize,
        (_, "strnlen") => crt_strnlen as *const () as usize,
        (_, "strcmp") => crt_strcmp as *const () as usize,
        (_, "strncmp") => crt_strncmp as *const () as usize,
        (_, "strcpy") => crt_strcpy as *const () as usize,
        (_, "strcpy_s") => crt_strcpy_s as *const () as usize,
        (_, "strncpy") => crt_strncpy as *const () as usize,
        (_, "strcat") => crt_strcat as *const () as usize,
        (_, "strchr") => crt_strchr as *const () as usize,
        (_, "strrchr") => crt_strrchr as *const () as usize,
        (_, "strstr") => crt_strstr as *const () as usize,
        (_, "sprintf") => crt_sprintf as *const () as usize,
        (_, "sprintf_s") => crt_sprintf_s as *const () as usize,
        (_, "vsprintf") => crt_vsprintf as *const () as usize,
        (_, "vsprintf_s") => crt_vsprintf_s as *const () as usize,
        (_, "_vsnprintf") => crt_vsnprintf as *const () as usize,
        (_, "vsnprintf") => crt_vsnprintf as *const () as usize,
        (_, "_snprintf") => crt_snprintf as *const () as usize,
        (_, "snprintf") => crt_snprintf as *const () as usize,
        (_, "atoi") => crt_atoi as *const () as usize,
        (_, "atof") => crt_atof as *const () as usize,
        (_, "abs") => crt_abs as *const () as usize,
        (_, "labs") => crt_abs as *const () as usize,
        (_, "fabs") => crt_fabs as *const () as usize,
        (_, "floor") => crt_floor as *const () as usize,
        (_, "ceil") => crt_ceil as *const () as usize,
        (_, "sqrt") => crt_sqrt as *const () as usize,
        (_, "sin") => crt_sin as *const () as usize,
        (_, "cos") => crt_cos as *const () as usize,
        (_, "tan") => crt_tan as *const () as usize,
        (_, "asin") => crt_asin as *const () as usize,
        (_, "acos") => crt_acos as *const () as usize,
        (_, "atan") => crt_atan as *const () as usize,
        (_, "atan2") => crt_atan2 as *const () as usize,
        (_, "pow") => crt_pow as *const () as usize,
        (_, "exp") => crt_exp as *const () as usize,
        (_, "log") => crt_log as *const () as usize,
        (_, "log10") => crt_log10 as *const () as usize,
        (_, "fmod") => crt_fmod as *const () as usize,
        (_, "abort") => crt_abort as *const () as usize,
        (_, "exit") => crt_exit as *const () as usize,
        (_, "_exit") => crt_exit as *const () as usize,
        (_, "_cexit") => noop0 as *const () as usize,
        (_, "atexit") => crt_atexit as *const () as usize,
        (_, "_crt_atexit") => crt_atexit as *const () as usize,
        (_, "_register_onexit_function") => register_onexit as *const () as usize,
        (_, "_initialize_onexit_table") => zero1 as *const () as usize,
        (_, "_execute_onexit_table") => execute_onexit as *const () as usize,
        (_, "_initterm") => initterm as *const () as usize,
        (_, "_initterm_e") => initterm_e as *const () as usize,
        (_, "_itoa_s") => itoa_s as *const () as usize,
        (_, "_wtoi") => wtoi as *const () as usize,
        (_, "strtoul") => strtoul as *const () as usize,
        (_, "strtol") => strtoul as *const () as usize,
        (_, "strcat_s") => strcat_s as *const () as usize,
        (_, "strncpy_s") => strncpy_s as *const () as usize,
        (_, "wcscpy_s") => wcscpy_s as *const () as usize,
        (_, "_wcsicmp") => wide_strcmp as *const () as usize,
        (_, "wcscmp") => wide_strcmp as *const () as usize,
        (_, "__stdio_common_vsprintf_s") => stdio_vsprintf as *const () as usize,
        (_, "__stdio_common_vswprintf") => zero as *const () as usize,
        (_, "_invalid_parameter_noinfo_noreturn") => crt_abort as *const () as usize,
        (_, "_callnewh") => zero1 as *const () as usize,
        (_, "__std_exception_copy") => noop1 as *const () as usize,
        (_, "__std_exception_destroy") => noop1 as *const () as usize,
        (_, "__std_type_info_destroy_list") => noop1 as *const () as usize,
        (_, "_lock") => noop1 as *const () as usize,
        (_, "_unlock") => noop1 as *const () as usize,
        (_, "_seh_filter_dll") => zero2 as *const () as usize,
        (_, "_configure_narrow_argv") => zero1 as *const () as usize,
        (_, "_initialize_narrow_environment") => zero as *const () as usize,
        (_, "_get_initial_narrow_environment") => zero as *const () as usize,
        (_, "_set_app_type") => noop1 as *const () as usize,
        (_, "__set_app_type") => noop1 as *const () as usize,
        (_, "_get_startup_argv_mode") => zero as *const () as usize,
        (_, "__p___argv") => zero as *const () as usize,
        (_, "__p___argc") => zero as *const () as usize,
        (_, "_errno") => errno_ptr as *const () as usize,
        (_, "__stdio_common_vfprintf") => stdio_vfprintf as *const () as usize,
        (_, "__stdio_common_vsprintf") => stdio_vsprintf as *const () as usize,
        (_, "__stdio_common_vsscanf") => zero as *const () as usize,
        (_, "_set_fmode") => zero1 as *const () as usize,
        (_, "__acrt_iob_func") => zero1 as *const () as usize,
        (_, "_beginthreadex") => zero as *const () as usize,
        (_, "_endthreadex") => noop1 as *const () as usize,
        (_, "terminate") => crt_abort as *const () as usize,
        (_, "__std_terminate") => crt_abort as *const () as usize,
        (_, "_Xlength_error") => crt_abort as *const () as usize,
        (_, "_Xbad_alloc") => crt_abort as *const () as usize,
        (_, "_CxxThrowException") => crt_abort as *const () as usize,
        (_, "__CxxFrameHandler3") => zero as *const () as usize,
        (_, "__C_specific_handler") => zero as *const () as usize,
        (_, "__GSHandlerCheck") => noop0 as *const () as usize,
        (_, "__security_check_cookie") => noop1 as *const () as usize,
        // DirectSound: silent COM stub, gauges keep running
        // without audio instead of failing to load.
        ("dsound", "DirectSoundCreate") => direct_sound_create as *const () as usize,
        ("dsound", "DirectSoundCreate8") => direct_sound_create as *const () as usize,
        ("dsound", "DirectSoundEnumerateA") => zero2 as *const () as usize,
        ("dsound", "DirectSoundEnumerateW") => zero2 as *const () as usize,
        // Sockets: startup succeeds, everything else errors so
        // network gauges degrade instead of trapping per call.
        ("ws2_32", "WSAStartup") => wsa_startup as *const () as usize,
        ("ws2_32", "WSACleanup") => zero as *const () as usize,
        ("ws2_32", "WSAGetLastError") => socket_error as *const () as usize,
        ("ws2_32", _) => socket_fail as *const () as usize,
        ("wsock32", "WSAStartup") => wsa_startup as *const () as usize,
        ("wsock32", _) => socket_fail as *const () as usize,
        // Timers fire from the gauge update loop.
        ("user32", "SetTimer") => set_timer as *const () as usize,
        ("user32", "KillTimer") => kill_timer as *const () as usize,
        _ => return None,
    };
    Some(address)
}

/// Handler for trap stubs bound to missing imports. The id is
/// the index into the module missing-import list.
pub extern "win64" fn import_trap(id: usize) -> usize {
    with_state(|state| {
        let name = state
            .missing_imports
            .get(id)
            .cloned()
            .unwrap_or_else(|| format!("import {id}"));
        if state.missing_called.insert(name.clone()) {
            state.note(format!("{name} is not implemented, returning zero"));
        }
    });
    0
}

fn note_once(key: &str, message: String) {
    with_state(|state| {
        if state.missing_called.insert(key.to_string()) {
            state.note(message);
        }
    });
}

extern "win64" fn zero() -> usize {
    0
}
extern "win64" fn zero1(_a: usize) -> usize {
    0
}
extern "win64" fn zero2(_a: usize, _b: usize) -> usize {
    0
}
extern "win64" fn zero3(_a: usize, _b: usize, _c: usize) -> usize {
    0
}
extern "win64" fn one1(_a: usize) -> usize {
    1
}
extern "win64" fn one2(_a: usize, _b: usize) -> usize {
    1
}
extern "win64" fn noop0() {}
extern "win64" fn noop1(_a: usize) {}
extern "win64" fn identity(value: usize) -> usize {
    value
}
extern "win64" fn codepage() -> u32 {
    65001
}
extern "win64" fn lcid() -> u32 {
    0x0409
}
extern "win64" fn version() -> u32 {
    0x000a_0000
}
extern "win64" fn version_ex(info: *mut u8) -> i32 {
    if !info.is_null() {
        unsafe {
            std::ptr::write_unaligned(info.add(4) as *mut u32, 10);
            std::ptr::write_unaligned(info.add(8) as *mut u32, 0);
            std::ptr::write_unaligned(info.add(12) as *mut u32, 22631);
        }
    }
    1
}

extern "win64" fn get_module_handle_a(name: *const u8) -> usize {
    let name = unsafe { shim_string(name) };
    module_handle(name.as_deref())
}
extern "win64" fn get_module_handle_w(name: *const u16) -> usize {
    let name = unsafe { shim_wide_string(name) };
    module_handle(name.as_deref())
}
fn module_handle(name: Option<&str>) -> usize {
    with_state(|state| match name {
        None => state.image_base,
        Some(name) => {
            let lower = name.to_ascii_lowercase();
            let own = state
                .path
                .file_name()
                .map(|file| file.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if lower == own || lower.trim_end_matches(".dll") == own.trim_end_matches(".dll") {
                state.image_base
            } else {
                // A sentinel for system DLLs so GetProcAddress
                // can still resolve shim functions by name.
                0x5eed
            }
        }
    })
    .unwrap_or(0)
}

extern "win64" fn get_proc_address(module: usize, name: *const u8) -> usize {
    if (name as usize) < 0x1_0000 {
        return 0;
    }
    let Some(name) = (unsafe { shim_string(name) }) else {
        return 0;
    };
    with_state(|state| {
        if module == state.image_base {
            return state.exports.get(&name).copied().unwrap_or(0);
        }
        for dll in ["kernel32", "user32", "gdi32", "msvcrt"] {
            if let Some(address) = lookup(dll, Some(&name), None) {
                return address;
            }
        }
        0
    })
    .unwrap_or(0)
}

extern "win64" fn get_current_process() -> usize {
    usize::MAX
}
extern "win64" fn get_current_process_id() -> u32 {
    std::process::id()
}
extern "win64" fn get_tick_count() -> u32 {
    (super::now_ms() & 0xffff_ffff) as u32
}
extern "win64" fn get_tick_count64() -> u64 {
    super::now_ms()
}
extern "win64" fn query_performance(counter: *mut i64) -> i32 {
    if !counter.is_null() {
        unsafe { *counter = (super::now_ms() * 10_000) as i64 };
    }
    1
}
extern "win64" fn query_frequency(frequency: *mut i64) -> i32 {
    if !frequency.is_null() {
        unsafe { *frequency = 10_000_000 };
    }
    1
}
extern "win64" fn sleep(ms: u32) {
    // A gauge sleeping on the sim thread would stall the frame;
    // cap it hard.
    std::thread::sleep(std::time::Duration::from_millis(u64::from(ms.min(5))));
}
extern "win64" fn get_last_error() -> u32 {
    with_state(|state| state.last_error).unwrap_or(0)
}
extern "win64" fn set_last_error(code: u32) {
    with_state(|state| state.last_error = code);
}
extern "win64" fn get_process_heap() -> usize {
    0x1_0000
}

fn alloc_block(size: usize, zeroed: bool) -> usize {
    let size = size.max(1);
    let Ok(layout) = Layout::from_size_align(size, 16) else {
        return 0;
    };
    let ptr = unsafe {
        if zeroed {
            std::alloc::alloc_zeroed(layout)
        } else {
            std::alloc::alloc(layout)
        }
    };
    if ptr.is_null() {
        return 0;
    }
    with_state(|state| {
        state.heap.insert(ptr as usize, layout);
    });
    ptr as usize
}

fn free_block(ptr: usize) {
    if ptr == 0 {
        return;
    }
    let layout = with_state(|state| state.heap.remove(&ptr)).flatten();
    if let Some(layout) = layout {
        unsafe { std::alloc::dealloc(ptr as *mut u8, layout) };
    }
}

extern "win64" fn heap_alloc(_heap: usize, flags: u32, size: usize) -> usize {
    alloc_block(size, flags & 8 != 0)
}
extern "win64" fn heap_free(_heap: usize, _flags: u32, ptr: usize) -> i32 {
    free_block(ptr);
    1
}
extern "win64" fn heap_realloc(_heap: usize, _flags: u32, ptr: usize, size: usize) -> usize {
    crt_realloc(ptr, size)
}

extern "win64" fn get_module_file_name_a(_module: usize, buffer: *mut u8, size: u32) -> u32 {
    let path = with_state(|state| state.path.to_string_lossy().into_owned()).unwrap_or_default();
    write_c_string(buffer, size, &path)
}
extern "win64" fn get_module_file_name_w(_module: usize, buffer: *mut u16, size: u32) -> u32 {
    let path = with_state(|state| state.path.to_string_lossy().into_owned()).unwrap_or_default();
    if buffer.is_null() || size == 0 {
        return 0;
    }
    let wide: Vec<u16> = path.encode_utf16().collect();
    let count = wide.len().min(size as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), buffer, count);
        *buffer.add(count) = 0;
    }
    count as u32
}

fn write_c_string(buffer: *mut u8, size: u32, text: &str) -> u32 {
    if buffer.is_null() || size == 0 {
        return 0;
    }
    let bytes = text.as_bytes();
    let count = bytes.len().min(size as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, count);
        *buffer.add(count) = 0;
    }
    count as u32
}

extern "win64" fn system_time(file_time: *mut u64) {
    // FILETIME ticks since 1601; close enough for gauge clocks.
    if !file_time.is_null() {
        unsafe {
            *file_time = 133_500_000_000_000_000 + super::now_ms() * 10_000;
        }
    }
}
extern "win64" fn local_time(system_time: *mut u16) {
    if !system_time.is_null() {
        unsafe { std::ptr::write_bytes(system_time, 0, 8) };
    }
}

extern "win64" fn tls_alloc() -> u32 {
    with_state(|state| {
        let index = state.next_tls;
        state.next_tls += 1;
        index
    })
    .unwrap_or(0)
}
extern "win64" fn tls_alloc1(_destructor: usize) -> u32 {
    tls_alloc()
}
extern "win64" fn tls_get(index: u32) -> usize {
    with_state(|state| state.tls_slots.get(&index).copied().unwrap_or(0)).unwrap_or(0)
}
extern "win64" fn tls_set(index: u32, value: usize) -> i32 {
    with_state(|state| {
        state.tls_slots.insert(index, value);
    });
    1
}

extern "win64" fn create_file_denied(
    name: usize,
    _access: u32,
    _share: u32,
    _security: usize,
    _disposition: u32,
    _flags: u32,
    _template: usize,
) -> usize {
    let _ = name;
    note_once(
        "CreateFile",
        "CreateFile is denied in the gauge shim".into(),
    );
    with_state(|state| state.last_error = 5);
    usize::MAX // INVALID_HANDLE_VALUE
}

extern "win64" fn load_library_denied(_name: usize) -> usize {
    note_once(
        "LoadLibrary",
        "LoadLibrary is denied in the gauge shim".into(),
    );
    0
}

extern "win64" fn multi_to_wide(
    _page: u32,
    _flags: u32,
    source: *const u8,
    source_len: i32,
    dest: *mut u16,
    dest_len: i32,
) -> i32 {
    let mut text = unsafe { shim_string(source) }.unwrap_or_default();
    if source_len >= 0 {
        text.truncate(source_len as *const () as usize);
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    if dest.is_null() || dest_len == 0 {
        return wide.len() as i32 + 1;
    }
    let count = wide.len().min(dest_len as *const () as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dest, count);
        *dest.add(count) = 0;
    }
    count as i32 + 1
}

extern "win64" fn wide_to_multi(
    _page: u32,
    _flags: u32,
    source: *const u16,
    source_len: i32,
    dest: *mut u8,
    dest_len: i32,
    _default: usize,
    _used: usize,
) -> i32 {
    let mut text = unsafe { shim_wide_string(source) }.unwrap_or_default();
    if source_len >= 0 {
        text = text
            .chars()
            .take(source_len as *const () as usize)
            .collect();
    }
    if dest.is_null() || dest_len == 0 {
        return text.len() as i32 + 1;
    }
    write_c_string(dest, dest_len as u32, &text) as i32 + 1
}

extern "win64" fn string_type_w(
    _info: u32,
    source: *const u16,
    count: i32,
    types: *mut u16,
) -> i32 {
    let text = unsafe { shim_wide_string(source) }.unwrap_or_default();
    let count = if count < 0 {
        text.chars().count()
    } else {
        count as usize
    };
    if !types.is_null() {
        for index in 0..count {
            unsafe { *types.add(index) = 0x0001 };
        }
    }
    1
}

extern "win64" fn lc_map_w(
    _locale: u32,
    _flags: u32,
    source: *const u16,
    _count: i32,
    dest: *mut u16,
    dest_len: i32,
) -> i32 {
    let text = unsafe { shim_wide_string(source) }.unwrap_or_default();
    let wide: Vec<u16> = text.encode_utf16().collect();
    if dest.is_null() || dest_len == 0 {
        return wide.len() as i32 + 1;
    }
    let count = wide.len().min(dest_len as *const () as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dest, count);
        *dest.add(count) = 0;
    }
    count as i32 + 1
}

extern "win64" fn environment_w() -> *const u16 {
    static EMPTY: [u16; 2] = [0, 0];
    EMPTY.as_ptr()
}
extern "win64" fn command_line_a() -> *const u8 {
    c"openesp".as_ptr().cast()
}
extern "win64" fn command_line_w() -> *const u16 {
    static LINE: [u16; 8] = [111, 112, 101, 110, 101, 115, 112, 0];
    LINE.as_ptr()
}
extern "win64" fn startup_info(info: *mut u8) {
    if !info.is_null() {
        unsafe { std::ptr::write_bytes(info, 0, 104) };
    }
}
extern "win64" fn debug_string_a(text: *const u8) {
    if let Some(text) = unsafe { shim_string(text) } {
        eprintln!("dll gauge debug: {text}");
    }
}
extern "win64" fn debug_string_w(text: *const u16) {
    if let Some(text) = unsafe { shim_wide_string(text) } {
        eprintln!("dll gauge debug: {text}");
    }
}
extern "win64" fn raise_exception(code: u32, _flags: u32, _args: u32, _info: usize) {
    note_once(
        "RaiseException",
        format!("gauge raised exception {code:#x}, ignored"),
    );
}
extern "win64" fn interlocked_inc(value: *mut i32) -> i32 {
    unsafe {
        *value += 1;
        *value
    }
}
extern "win64" fn interlocked_dec(value: *mut i32) -> i32 {
    unsafe {
        *value -= 1;
        *value
    }
}
extern "win64" fn interlocked_exchange(value: *mut i32, exchange: i32) -> i32 {
    unsafe { std::ptr::replace(value, exchange) }
}
extern "win64" fn interlocked_cas(value: *mut i32, exchange: i32, comparand: i32) -> i32 {
    unsafe {
        let current = *value;
        if current == comparand {
            *value = exchange;
        }
        current
    }
}
extern "win64" fn virtual_alloc(_addr: usize, size: usize, _kind: u32, _protect: u32) -> usize {
    alloc_block(size, true)
}
extern "win64" fn virtual_free(ptr: usize, _size: usize, _kind: u32) -> i32 {
    free_block(ptr);
    1
}
extern "win64" fn virtual_protect(_addr: usize, _size: usize, _protect: u32, old: *mut u32) -> i32 {
    if !old.is_null() {
        unsafe { *old = 0x04 };
    }
    1
}

// CRT

extern "win64" fn crt_malloc(size: usize) -> usize {
    alloc_block(size, false)
}
extern "win64" fn crt_calloc(count: usize, size: usize) -> usize {
    alloc_block(count.saturating_mul(size), true)
}
extern "win64" fn crt_free(ptr: usize) {
    free_block(ptr);
}
extern "win64" fn crt_realloc(ptr: usize, size: usize) -> usize {
    if ptr == 0 {
        return alloc_block(size, false);
    }
    if size == 0 {
        free_block(ptr);
        return 0;
    }
    let old = with_state(|state| state.heap.get(&ptr).copied()).flatten();
    let next = alloc_block(size, false);
    if next != 0 {
        if let Some(old) = old {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    ptr as *const u8,
                    next as *mut u8,
                    old.size().min(size),
                )
            };
        }
        free_block(ptr);
    }
    next
}
extern "win64" fn crt_memcpy(dest: usize, source: usize, count: usize) -> usize {
    unsafe { std::ptr::copy(source as *const u8, dest as *mut u8, count) };
    dest
}
extern "win64" fn crt_memset(dest: usize, value: i32, count: usize) -> usize {
    unsafe { std::ptr::write_bytes(dest as *mut u8, value as u8, count) };
    dest
}
extern "win64" fn crt_memcmp(a: usize, b: usize, count: usize) -> i32 {
    let a = unsafe { std::slice::from_raw_parts(a as *const u8, count) };
    let b = unsafe { std::slice::from_raw_parts(b as *const u8, count) };
    match a.cmp(b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}
extern "win64" fn crt_memchr(ptr: usize, value: i32, count: usize) -> usize {
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, count) };
    bytes
        .iter()
        .position(|byte| *byte == value as u8)
        .map(|index| ptr + index)
        .unwrap_or(0)
}
extern "win64" fn crt_strlen(ptr: *const u8) -> usize {
    unsafe { shim_string(ptr) }
        .map(|text| text.len())
        .unwrap_or(0)
}
extern "win64" fn crt_strnlen(ptr: *const u8, count: usize) -> usize {
    crt_strlen(ptr).min(count)
}
fn c_bytes(ptr: *const u8) -> Vec<u8> {
    unsafe { shim_string(ptr) }
        .map(|text| text.into_bytes())
        .unwrap_or_default()
}
extern "win64" fn crt_strcmp(a: *const u8, b: *const u8) -> i32 {
    match c_bytes(a).cmp(&c_bytes(b)) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}
extern "win64" fn crt_strncmp(a: *const u8, b: *const u8, count: usize) -> i32 {
    let a = c_bytes(a);
    let b = c_bytes(b);
    match a[..a.len().min(count)].cmp(&b[..b.len().min(count)]) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}
extern "win64" fn crt_strcpy(dest: *mut u8, source: *const u8) -> usize {
    let text = c_bytes(source);
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), dest, text.len());
        *dest.add(text.len()) = 0;
    }
    dest as usize
}
extern "win64" fn crt_strcpy_s(dest: *mut u8, size: usize, source: *const u8) -> i32 {
    let text = c_bytes(source);
    if text.len() + 1 > size {
        return 34;
    }
    crt_strcpy(dest, source);
    0
}
extern "win64" fn crt_strncpy(dest: *mut u8, source: *const u8, count: usize) -> usize {
    let text = c_bytes(source);
    let copied = text.len().min(count);
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), dest, copied);
        if copied < count {
            std::ptr::write_bytes(dest.add(copied), 0, count - copied);
        }
    }
    dest as usize
}
extern "win64" fn crt_strcat(dest: *mut u8, source: *const u8) -> usize {
    let at = crt_strlen(dest);
    crt_strcpy(unsafe { dest.add(at) }, source);
    dest as usize
}
extern "win64" fn crt_strchr(ptr: *const u8, value: i32) -> usize {
    let bytes = c_bytes(ptr);
    bytes
        .iter()
        .position(|byte| *byte == value as u8)
        .map(|index| ptr as usize + index)
        .unwrap_or(0)
}
extern "win64" fn crt_strrchr(ptr: *const u8, value: i32) -> usize {
    let bytes = c_bytes(ptr);
    bytes
        .iter()
        .rposition(|byte| *byte == value as u8)
        .map(|index| ptr as usize + index)
        .unwrap_or(0)
}
extern "win64" fn crt_strstr(haystack: *const u8, needle: *const u8) -> usize {
    let haystack_text = c_bytes(haystack);
    let needle_text = c_bytes(needle);
    if needle_text.is_empty() {
        return haystack as *const () as usize;
    }
    haystack_text
        .windows(needle_text.len())
        .position(|window| window == needle_text.as_slice())
        .map(|index| haystack as *const () as usize + index)
        .unwrap_or(0)
}

/// Minimal printf: %d %i %u %x %X %f %g %s %c %% with width and
/// precision digits skipped. Enough for gauge readouts; full
/// formatting is a documented gap.
fn format_c(format: &str, args: *const usize) -> String {
    let mut out = String::new();
    let mut arg = 0usize;
    let mut chars = format.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let mut spec = String::new();
        while let Some(next) = chars.peek() {
            if next.is_ascii_digit() || matches!(next, '.' | '-' | '+' | ' ' | '#' | 'l' | 'h') {
                spec.push(chars.next().unwrap());
            } else {
                break;
            }
        }
        let Some(kind) = chars.next() else { break };
        let raw = unsafe { *args.add(arg) };
        match kind {
            '%' => out.push('%'),
            'd' | 'i' => {
                arg += 1;
                out.push_str(&(raw as i32).to_string());
            }
            'u' => {
                arg += 1;
                out.push_str(&(raw as u32).to_string());
            }
            'x' => {
                arg += 1;
                out.push_str(&format!("{:x}", raw as u32));
            }
            'X' => {
                arg += 1;
                out.push_str(&format!("{:X}", raw as u32));
            }
            'f' | 'g' | 'e' => {
                arg += 1;
                let value = f64::from_bits(raw as u64);
                let precision = spec
                    .split('.')
                    .nth(1)
                    .and_then(|digits| digits.parse::<usize>().ok())
                    .unwrap_or(6);
                out.push_str(&format!("{:.*}", precision, value));
            }
            's' => {
                arg += 1;
                out.push_str(&unsafe { shim_string(raw as *const u8) }.unwrap_or_default());
            }
            'c' => {
                arg += 1;
                out.push(char::from(raw as u8));
            }
            _ => {
                out.push('%');
                out.push_str(&spec);
                out.push(kind);
            }
        }
    }
    out
}

extern "win64" fn crt_sprintf(buffer: *mut u8, format: *const u8, args: usize) -> i32 {
    // Variadic in C; the third slot is the first vararg and the
    // rest follow on the stack. Taking its address in a win64
    // function gives the home space, which the caller filled.
    let Some(format) = (unsafe { shim_string(format) }) else {
        return -1;
    };
    let text = format_c(&format, &args as *const usize);
    write_c_string(buffer, u32::MAX, &text);
    text.len() as i32
}
extern "win64" fn crt_sprintf_s(
    buffer: *mut u8,
    size: usize,
    format: *const u8,
    args: usize,
) -> i32 {
    let Some(format) = (unsafe { shim_string(format) }) else {
        return -1;
    };
    let text = format_c(&format, &args as *const usize);
    write_c_string(buffer, size as u32, &text);
    text.len() as i32
}
extern "win64" fn crt_vsprintf(buffer: *mut u8, format: *const u8, args: *const usize) -> i32 {
    let Some(format) = (unsafe { shim_string(format) }) else {
        return -1;
    };
    let text = format_c(&format, args);
    write_c_string(buffer, u32::MAX, &text);
    text.len() as i32
}
extern "win64" fn crt_vsprintf_s(
    buffer: *mut u8,
    size: usize,
    format: *const u8,
    args: *const usize,
) -> i32 {
    let Some(format) = (unsafe { shim_string(format) }) else {
        return -1;
    };
    let text = format_c(&format, args);
    write_c_string(buffer, size as u32, &text);
    text.len() as i32
}
extern "win64" fn crt_vsnprintf(
    buffer: *mut u8,
    size: usize,
    format: *const u8,
    args: *const usize,
) -> i32 {
    crt_vsprintf_s(buffer, size, format, args)
}
extern "win64" fn crt_snprintf(
    buffer: *mut u8,
    size: usize,
    format: *const u8,
    args: usize,
) -> i32 {
    let Some(format) = (unsafe { shim_string(format) }) else {
        return -1;
    };
    let text = format_c(&format, &args as *const usize);
    write_c_string(buffer, size as u32, &text);
    text.len() as i32
}
extern "win64" fn stdio_vsprintf(
    _options: u64,
    buffer: *mut u8,
    size: usize,
    format: *const u8,
    _locale: usize,
    args: *const usize,
) -> i32 {
    crt_vsprintf_s(buffer, size, format, args)
}
extern "win64" fn stdio_vfprintf(
    _options: u64,
    _stream: usize,
    _format: *const u8,
    _locale: usize,
    _args: *const usize,
) -> i32 {
    0
}

extern "win64" fn crt_atoi(ptr: *const u8) -> i32 {
    unsafe { shim_string(ptr) }
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}
extern "win64" fn crt_atof(ptr: *const u8) -> f64 {
    unsafe { shim_string(ptr) }
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0.0)
}
extern "win64" fn crt_abs(value: i32) -> i32 {
    value.abs()
}
extern "win64" fn crt_fabs(value: f64) -> f64 {
    value.abs()
}
extern "win64" fn crt_floor(value: f64) -> f64 {
    value.floor()
}
extern "win64" fn crt_ceil(value: f64) -> f64 {
    value.ceil()
}
extern "win64" fn crt_sqrt(value: f64) -> f64 {
    value.sqrt()
}
extern "win64" fn crt_sin(value: f64) -> f64 {
    value.sin()
}
extern "win64" fn crt_cos(value: f64) -> f64 {
    value.cos()
}
extern "win64" fn crt_tan(value: f64) -> f64 {
    value.tan()
}
extern "win64" fn crt_asin(value: f64) -> f64 {
    value.asin()
}
extern "win64" fn crt_acos(value: f64) -> f64 {
    value.acos()
}
extern "win64" fn crt_atan(value: f64) -> f64 {
    value.atan()
}
extern "win64" fn crt_atan2(y: f64, x: f64) -> f64 {
    y.atan2(x)
}
extern "win64" fn crt_pow(base: f64, exponent: f64) -> f64 {
    base.powf(exponent)
}
extern "win64" fn crt_exp(value: f64) -> f64 {
    value.exp()
}
extern "win64" fn crt_log(value: f64) -> f64 {
    value.ln()
}
extern "win64" fn crt_log10(value: f64) -> f64 {
    value.log10()
}
extern "win64" fn crt_fmod(a: f64, b: f64) -> f64 {
    a % b
}
extern "win64" fn crt_abort() {
    note_once(
        "abort",
        "gauge called abort or threw; returning to caller".into(),
    );
}
extern "win64" fn crt_exit(_code: i32) {
    note_once("exit", "gauge called exit; returning to caller".into());
}
extern "win64" fn crt_atexit(handler: usize) -> i32 {
    with_state(|state| state.atexit.push(handler));
    0
}
extern "win64" fn register_onexit(table: *mut usize, handler: usize) -> i32 {
    let _ = table;
    with_state(|state| state.atexit.push(handler));
    0
}
extern "win64" fn execute_onexit(_table: *mut usize) -> i32 {
    let handlers = with_state(|state| std::mem::take(&mut state.atexit)).unwrap_or_default();
    for handler in handlers.into_iter().rev() {
        if handler != 0 {
            unsafe {
                let handler: unsafe extern "win64" fn() = std::mem::transmute(handler);
                handler();
            }
        }
    }
    0
}
extern "win64" fn initterm(first: *const usize, last: *const usize) {
    let mut at = first;
    while at < last {
        let handler = unsafe { *at };
        if handler != 0 && handler != usize::MAX {
            unsafe {
                let handler: unsafe extern "win64" fn() = std::mem::transmute(handler);
                handler();
            }
        }
        at = unsafe { at.add(1) };
    }
}
extern "win64" fn initterm_e(first: *const usize, last: *const usize) -> i32 {
    initterm(first, last);
    0
}
extern "win64" fn errno_ptr() -> *mut i32 {
    with_state(|state| &mut state.last_error as *mut u32 as *mut i32)
        .unwrap_or(std::ptr::null_mut())
}

extern "win64" fn create_event(
    _security: usize,
    _manual: i32,
    _initial: i32,
    _name: usize,
) -> usize {
    note_once(
        "CreateEvent",
        "events are fake handles; waits return immediately".into(),
    );
    0x2_0000
}
extern "win64" fn private_profile_int(
    _section: usize,
    _key: usize,
    default: i32,
    _file: usize,
) -> i32 {
    default
}
extern "win64" fn private_profile_string(
    _section: usize,
    _key: usize,
    default: *const u8,
    buffer: *mut u8,
    size: u32,
    _file: usize,
) -> u32 {
    let text = unsafe { shim_string(default) }.unwrap_or_default();
    write_c_string(buffer, size, &text)
}
extern "win64" fn private_profile_string_w(
    _section: usize,
    _key: usize,
    default: *const u16,
    buffer: *mut u16,
    size: u32,
    _file: usize,
) -> u32 {
    let text = unsafe { shim_wide_string(default) }.unwrap_or_default();
    if buffer.is_null() || size == 0 {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let count = wide.len().min(size as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), buffer, count);
        *buffer.add(count) = 0;
    }
    count as u32
}
extern "win64" fn terminate_process(_process: usize, _code: u32) -> i32 {
    note_once(
        "TerminateProcess",
        "gauge tried to terminate the process; ignored".into(),
    );
    0
}
extern "win64" fn wide_strcmp(a: *const u16, b: *const u16) -> i32 {
    let a = unsafe { shim_wide_string(a) }
        .unwrap_or_default()
        .to_ascii_lowercase();
    let b = unsafe { shim_wide_string(b) }
        .unwrap_or_default()
        .to_ascii_lowercase();
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}
extern "win64" fn reg_denied(_a: usize, _b: usize, _c: usize, _d: usize, _e: usize) -> i32 {
    note_once(
        "registry",
        "registry access is denied in the gauge shim".into(),
    );
    2 // ERROR_FILE_NOT_FOUND
}
extern "win64" fn module_file_name_ex(
    _process: usize,
    _module: usize,
    buffer: *mut u8,
    size: u32,
) -> u32 {
    get_module_file_name_a(0, buffer, size)
}
extern "win64" fn path_combine_w(dest: *mut u16, dir: *const u16, file: *const u16) -> *mut u16 {
    let dir = unsafe { shim_wide_string(dir) }.unwrap_or_default();
    let file = unsafe { shim_wide_string(file) }.unwrap_or_default();
    let joined = if dir.is_empty() || file.contains(':') {
        file
    } else {
        format!("{}\\{file}", dir.trim_end_matches('\\'))
    };
    let wide: Vec<u16> = joined.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), dest, wide.len()) };
    dest
}
extern "win64" fn path_remove_spec_a(path: *mut u8) -> i32 {
    let text = unsafe { shim_string(path) }.unwrap_or_default();
    if let Some(at) = text.rfind(['\\', '/']) {
        write_c_string(path, u32::MAX, &text[..at]);
        1
    } else {
        0
    }
}
extern "win64" fn itoa_s(value: i32, buffer: *mut u8, size: usize, radix: i32) -> i32 {
    let text = match radix {
        16 => format!("{value:x}"),
        _ => value.to_string(),
    };
    write_c_string(buffer, size as u32, &text);
    0
}
extern "win64" fn wtoi(ptr: *const u16) -> i32 {
    unsafe { shim_wide_string(ptr) }
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}
extern "win64" fn strtoul(ptr: *const u8, end: *mut *const u8, radix: i32) -> u64 {
    let text = unsafe { shim_string(ptr) }.unwrap_or_default();
    let trimmed = text.trim_start();
    let digits: String = trimmed
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric())
        .collect();
    let value = u64::from_str_radix(&digits, radix.clamp(2, 36) as u32).unwrap_or(0);
    if !end.is_null() {
        unsafe { *end = ptr.add(text.len() - trimmed.len() + digits.len()) };
    }
    value
}
extern "win64" fn strcat_s(dest: *mut u8, size: usize, source: *const u8) -> i32 {
    let current = crt_strlen(dest);
    let text = c_bytes(source);
    if current + text.len() + 1 > size {
        return 34;
    }
    crt_strcat(dest, source);
    0
}
extern "win64" fn strncpy_s(dest: *mut u8, size: usize, source: *const u8, count: usize) -> i32 {
    let text = c_bytes(source);
    let copied = text.len().min(count).min(size.saturating_sub(1));
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), dest, copied);
        *dest.add(copied) = 0;
    }
    0
}
extern "win64" fn wcscpy_s(dest: *mut u16, size: usize, source: *const u16) -> i32 {
    let text = unsafe { shim_wide_string(source) }.unwrap_or_default();
    let wide: Vec<u16> = text.encode_utf16().collect();
    if wide.len() + 1 > size {
        return 34;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dest, wide.len());
        *dest.add(wide.len()) = 0;
    }
    0
}

/// Silent DirectSound object: vtable entries all return
/// DS_OK (0), CreateSoundBuffer hands back another stub so
/// play/stop/volume calls succeed without audio.
fn com_object() -> usize {
    static VTABLE: std::sync::OnceLock<[usize; 64]> = std::sync::OnceLock::new();
    static OBJECT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let vtable = VTABLE.get_or_init(|| {
        let mut table = [com_ok as *const () as usize; 64];
        table[3] = com_create_buffer as *const () as usize;
        table
    });
    *OBJECT.get_or_init(|| vtable.as_ptr() as usize) as *const usize as usize
}

extern "win64" fn com_ok(_this: usize, _a: usize, _b: usize, _c: usize) -> usize {
    0
}

extern "win64" fn com_create_buffer(
    _this: usize,
    _desc: usize,
    buffer: *mut usize,
    _outer: usize,
) -> usize {
    if !buffer.is_null() {
        unsafe { *buffer = com_object() };
    }
    0
}

extern "win64" fn direct_sound_create(_device: usize, object: *mut usize, _outer: usize) -> usize {
    note_once(
        "directsound",
        "DirectSound is silent in openESP, gauge audio will not play".into(),
    );
    if !object.is_null() {
        unsafe { *object = com_object() };
    }
    0
}

extern "win64" fn wsa_startup(_version: usize, data: *mut u8) -> usize {
    note_once(
        "sockets",
        "gauge sockets are not available, network features will fail".into(),
    );
    if !data.is_null() {
        unsafe { std::ptr::write_bytes(data, 0, 400) };
    }
    0
}

extern "win64" fn socket_fail() -> usize {
    usize::MAX
}

extern "win64" fn socket_error() -> usize {
    10093
}

extern "win64" fn set_timer(_window: usize, id: usize, interval_ms: u32, callback: usize) -> usize {
    with_state(|state| {
        let id = if id == 0 { state.timers.len() + 1 } else { id };
        state.timers.retain(|timer| timer.0 != id);
        state
            .timers
            .push((id, interval_ms.max(10), callback, std::time::Instant::now()));
        id
    })
    .unwrap_or(0)
}

extern "win64" fn kill_timer(_window: usize, id: usize) -> usize {
    with_state(|state| state.timers.retain(|timer| timer.0 != id));
    1
}
