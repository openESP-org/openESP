//! Windows named-pipe transport, the local transport Prepar3D
//! clients use by default. The pipe name is the caller's choice;
//! clients point SimConnect.cfg at it with Protocol=Pipe and
//! Port=<name>. Registry-based discovery is not implemented.

use super::*;
use std::io;

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::io::{self, Read, Write};

    type Handle = isize;
    const INVALID_HANDLE: Handle = -1;
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0;
    const PIPE_READMODE_BYTE: u32 = 0;
    const PIPE_WAIT: u32 = 0;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buffer_size: u32,
            in_buffer_size: u32,
            default_timeout: u32,
            security: *mut c_void,
        ) -> Handle;
        fn ConnectNamedPipe(pipe: Handle, overlapped: *mut c_void) -> i32;
        fn ReadFile(
            file: Handle,
            buffer: *mut u8,
            to_read: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            file: Handle,
            buffer: *const u8,
            to_write: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetCurrentProcess() -> Handle;
        fn DuplicateHandle(
            source_process: Handle,
            source: Handle,
            target_process: Handle,
            target: *mut Handle,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
        fn GetLastError() -> u32;
    }

    pub struct PipeStream {
        handle: Handle,
    }

    // A pipe handle can move between the reader and writer threads.
    unsafe impl Send for PipeStream {}

    impl Drop for PipeStream {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.handle) };
        }
    }

    impl PipeStream {
        pub fn create(name: &str) -> io::Result<Self> {
            let full = format!(r"\\.\pipe\{name}");
            let wide: Vec<u16> = full.encode_utf16().chain([0]).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    65536,
                    65536,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle })
        }

        pub fn connect(&self) -> io::Result<()> {
            let ok = unsafe { ConnectNamedPipe(self.handle, std::ptr::null_mut()) };
            if ok == 0 {
                let error = unsafe { GetLastError() };
                if error != ERROR_PIPE_CONNECTED {
                    return Err(io::Error::from_raw_os_error(error as i32));
                }
            }
            Ok(())
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            let mut target: Handle = 0;
            let process = unsafe { GetCurrentProcess() };
            let ok = unsafe {
                DuplicateHandle(
                    process,
                    self.handle,
                    process,
                    &mut target,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle: target })
        }
    }

    impl Read for PipeStream {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let mut read = 0u32;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                // A disconnected client reads as end of stream.
                return Ok(0);
            }
            Ok(read as usize)
        }
    }

    impl Write for PipeStream {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    buffer.as_ptr(),
                    buffer.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

impl Hub {
    /// Serve clients on a Windows named pipe called `name`, for
    /// example `openESP/SimConnect`. Errors on other platforms.
    pub fn add_pipe(&self, name: &str) -> io::Result<()> {
        #[cfg(windows)]
        {
            // Prove the name is usable before spawning the accept
            // loop; the first instance is handed to it.
            let first = windows::PipeStream::create(name)?;
            let sender = self.sender.clone();
            let name = name.to_owned();
            std::thread::spawn(move || {
                let mut next = Some(first);
                loop {
                    let pipe = match next.take() {
                        Some(pipe) => pipe,
                        None => match windows::PipeStream::create(&name) {
                            Ok(pipe) => pipe,
                            Err(_) => return,
                        },
                    };
                    if pipe.connect().is_err() {
                        continue;
                    }
                    let Ok(write_half) = pipe.try_clone() else {
                        continue;
                    };
                    if !accept_client(&sender, Box::new(pipe), Box::new(write_half)) {
                        return;
                    }
                }
            });
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "SimConnect named pipes are Windows only; use --simconnect-port",
            ))
        }
    }
}
