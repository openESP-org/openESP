//! SimConnect.xml server configuration and MSFS discovery.
//!
//! MSFS writes a SimConnect.xml with SimConnect.Comm sections
//! (Protocol Pipe, IPv4 or IPv6, Scope, Port, MaxClients,
//! MaxRecvSize, Disabled) and serves the default pipe
//! `Microsoft Flight Simulator\SimConnect` plus a custom pipe,
//! so a client with no SimConnect.cfg finds it by pipe name.
//! Older FSX clients also read the dynamic IPv4 port from
//! HKCU\Software\Microsoft\Microsoft Games\Flight Simulator,
//! value SimConnect_Port_IPv4. openESP parses the same file,
//! serves the same default pipe name on Windows, and writes
//! that registry value when it binds a TCP port, restoring the
//! previous value on shutdown where it can.

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommProtocol {
    Pipe,
    Ipv4,
    Ipv6,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommConfig {
    pub description: String,
    pub protocol: CommProtocol,
    pub scope: String,
    /// Pipe name for Pipe, port number text for IPv4 and IPv6.
    /// Port 0 means the default pipe or a dynamic port.
    pub port: String,
    pub address: Option<String>,
    pub max_clients: u32,
    pub max_recv_size: u32,
    pub disabled: bool,
}

/// The pipe a no-config MSFS client looks for first.
pub const DEFAULT_PIPE: &str = r"Microsoft Flight Simulator\SimConnect";
/// The second pipe in the stock MSFS SimConnect.xml.
pub const CUSTOM_PIPE: &str = r"Custom\SimConnect";
pub const REGISTRY_KEY: &str = r"Software\Microsoft\Microsoft Games\Flight Simulator";
pub const REGISTRY_PORT_VALUE: &str = "SimConnect_Port_IPv4";

impl CommConfig {
    /// Pipe name this section serves, resolving port 0 to the
    /// default FSX/MSFS pipe.
    pub fn pipe_name(&self) -> Option<String> {
        if self.protocol != CommProtocol::Pipe || self.disabled {
            return None;
        }
        Some(if self.port == "0" || self.port.is_empty() {
            DEFAULT_PIPE.to_owned()
        } else {
            self.port.clone()
        })
    }

    pub fn tcp_port(&self) -> Option<u16> {
        if self.protocol == CommProtocol::Pipe || self.disabled {
            return None;
        }
        self.port.parse().ok()
    }
}

/// The stock MSFS server configuration: IPv4 500, IPv6 501,
/// the custom pipe and the default pipe. Dynamic-port sections
/// are omitted; MSFS 2024 deprecated them and writes no
/// registry port for them.
pub fn default_msfs() -> Vec<CommConfig> {
    let comm = |description: &str, protocol: CommProtocol, port: &str| CommConfig {
        description: description.into(),
        protocol,
        scope: "local".into(),
        port: port.into(),
        address: None,
        max_clients: 64,
        max_recv_size: 41088,
        disabled: false,
    };
    vec![
        comm("Static IP4 port", CommProtocol::Ipv4, "500"),
        comm("Static IP6 port", CommProtocol::Ipv6, "501"),
        comm("Custom Pipe", CommProtocol::Pipe, CUSTOM_PIPE),
        comm("Default FSX Pipe", CommProtocol::Pipe, "0"),
    ]
}

fn child_text(node: roxmltree::Node, tag: &str) -> Option<String> {
    node.children()
        .find(|child| child.has_tag_name(tag))
        .and_then(|child| child.text())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn child_bool(node: roxmltree::Node, tag: &str) -> bool {
    child_text(node, tag).is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

/// Parse a SimConnect.xml server configuration.
pub fn parse_simconnect_xml(text: &str) -> Result<Vec<CommConfig>, String> {
    let document =
        roxmltree::Document::parse(text).map_err(|error| format!("SimConnect.xml: {error}"))?;
    let root = document.root_element();
    if !root.has_tag_name("SimBase.Document") {
        return Err(format!(
            "SimConnect.xml: root is {}, not SimBase.Document",
            root.tag_name().name()
        ));
    }
    let mut comms = Vec::new();
    for node in root
        .children()
        .filter(|child| child.has_tag_name("SimConnect.Comm"))
    {
        let protocol = match child_text(node, "Protocol")
            .unwrap_or_else(|| "Pipe".into())
            .to_ascii_lowercase()
            .as_str()
        {
            // Auto is the legacy synonym for Pipe.
            "pipe" | "auto" => CommProtocol::Pipe,
            "ipv4" => CommProtocol::Ipv4,
            "ipv6" => CommProtocol::Ipv6,
            other => return Err(format!("SimConnect.xml: unknown protocol {other}")),
        };
        comms.push(CommConfig {
            description: child_text(node, "Descr").unwrap_or_default(),
            protocol,
            scope: child_text(node, "Scope").unwrap_or_else(|| "local".into()),
            port: child_text(node, "Port").unwrap_or_else(|| "0".into()),
            address: child_text(node, "Address"),
            max_clients: child_text(node, "MaxClients")
                .and_then(|value| value.parse().ok())
                .unwrap_or(64),
            max_recv_size: child_text(node, "MaxRecvSize")
                .and_then(|value| value.parse().ok())
                .unwrap_or(41088),
            disabled: child_bool(node, "Disabled"),
        });
    }
    Ok(comms)
}

/// Writes SimConnect_Port_IPv4 so no-config FSX-era clients find
/// the TCP port. Restores the previous value on drop. Windows
/// only; elsewhere this is a no-op that reports unsupported.
pub struct RegistryPort {
    #[cfg(windows)]
    previous: Option<u32>,
    #[cfg(windows)]
    written: u32,
}

impl RegistryPort {
    pub fn write(port: u16) -> io::Result<Self> {
        #[cfg(windows)]
        {
            let previous = windows::read_dword(REGISTRY_KEY, REGISTRY_PORT_VALUE);
            windows::write_dword(REGISTRY_KEY, REGISTRY_PORT_VALUE, u32::from(port))?;
            Ok(Self {
                previous,
                written: u32::from(port),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = port;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "SimConnect registry discovery is Windows only",
            ))
        }
    }
}

impl Drop for RegistryPort {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            // Only restore if nobody else overwrote our value.
            if windows::read_dword(REGISTRY_KEY, REGISTRY_PORT_VALUE) == Some(self.written) {
                match self.previous {
                    Some(value) => {
                        let _ = windows::write_dword(REGISTRY_KEY, REGISTRY_PORT_VALUE, value);
                    }
                    None => windows::delete_value(REGISTRY_KEY, REGISTRY_PORT_VALUE),
                }
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::io;

    type Handle = isize;
    const HKEY_CURRENT_USER: Handle = -2147483647;
    const KEY_SET_VALUE: u32 = 0x0002;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const REG_DWORD: u32 = 4;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegCreateKeyExW(
            key: Handle,
            sub_key: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            access: u32,
            security: *mut std::ffi::c_void,
            result: *mut Handle,
            disposition: *mut u32,
        ) -> i32;
        fn RegQueryValueExW(
            key: Handle,
            name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            size: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            key: Handle,
            name: *const u16,
            reserved: u32,
            kind: u32,
            data: *const u8,
            size: u32,
        ) -> i32;
        fn RegDeleteValueW(key: Handle, name: *const u16) -> i32;
        fn RegCloseKey(key: Handle) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn open_key(path: &str, access: u32) -> io::Result<Handle> {
        let mut handle: Handle = 0;
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(path).as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                access,
                std::ptr::null_mut(),
                &mut handle,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        Ok(handle)
    }

    pub fn read_dword(path: &str, name: &str) -> Option<u32> {
        let key = open_key(path, KEY_QUERY_VALUE).ok()?;
        let mut value = 0u32;
        let mut size = 4u32;
        let status = unsafe {
            RegQueryValueExW(
                key,
                wide(name).as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                (&mut value as *mut u32).cast::<u8>(),
                &mut size,
            )
        };
        unsafe { RegCloseKey(key) };
        (status == 0 && size == 4).then_some(value)
    }

    pub fn write_dword(path: &str, name: &str, value: u32) -> io::Result<()> {
        let key = open_key(path, KEY_SET_VALUE)?;
        let status = unsafe {
            RegSetValueExW(
                key,
                wide(name).as_ptr(),
                0,
                REG_DWORD,
                (&value as *const u32).cast::<u8>(),
                4,
            )
        };
        unsafe { RegCloseKey(key) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        Ok(())
    }

    pub fn delete_value(path: &str, name: &str) {
        if let Ok(key) = open_key(path, KEY_SET_VALUE) {
            unsafe {
                RegDeleteValueW(key, wide(name).as_ptr());
                RegCloseKey(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stock_msfs_simconnect_xml() {
        let comms = parse_simconnect_xml(
            r#"<?xml version="1.0" encoding="utf-8"?>
<SimBase.Document Type="SimConnect" version="1,0">
  <Descr>SimConnect Server Configuration</Descr>
  <Filename>SimConnect.xml</Filename>
  <SimConnect.Comm>
    <Disabled>False</Disabled>
    <Descr>Static IP4 port</Descr>
    <Protocol>IPv4</Protocol>
    <Scope>local</Scope>
    <Port>500</Port>
    <MaxClients>64</MaxClients>
    <MaxRecvSize>41088</MaxRecvSize>
  </SimConnect.Comm>
  <SimConnect.Comm>
    <Descr>Custom Pipe</Descr>
    <Protocol>Pipe</Protocol>
    <Scope>local</Scope>
    <Port>Custom\SimConnect</Port>
    <MaxClients>64</MaxClients>
    <MaxRecvSize>41088</MaxRecvSize>
  </SimConnect.Comm>
  <SimConnect.Comm>
    <Descr>Default FSX Pipe</Descr>
    <Protocol>Pipe</Protocol>
    <Scope>local</Scope>
    <Port>0</Port>
    <MaxClients>64</MaxClients>
    <MaxRecvSize>41088</MaxRecvSize>
  </SimConnect.Comm>
  <SimConnect.Comm>
    <Disabled>True</Disabled>
    <Protocol>IPv6</Protocol>
    <Scope>local</Scope>
    <Port>501</Port>
  </SimConnect.Comm>
</SimBase.Document>"#,
        )
        .unwrap();
        assert_eq!(comms.len(), 4);
        assert_eq!(comms[0].tcp_port(), Some(500));
        assert_eq!(comms[1].pipe_name().as_deref(), Some(CUSTOM_PIPE));
        assert_eq!(comms[2].pipe_name().as_deref(), Some(DEFAULT_PIPE));
        assert_eq!(comms[3].tcp_port(), None);
        assert!(parse_simconnect_xml("<Other/>").is_err());
    }

    #[test]
    fn default_msfs_serves_discovery_pipe_and_port() {
        let comms = default_msfs();
        assert!(
            comms
                .iter()
                .any(|comm| comm.pipe_name().as_deref() == Some(DEFAULT_PIPE))
        );
        assert!(comms.iter().any(|comm| comm.tcp_port() == Some(500)));
    }
}
