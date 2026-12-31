//! Helpers for the optional LAN-access mode: local IPv4 discovery, adapter
//! enumeration for choosing a specific listening address, and a narrowly
//! scoped Windows Firewall allowance.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};

#[cfg(windows)]
use super::i18n::{tr, tr_string};

/// Best-effort primary LAN IPv4 address: the local address the OS would use
/// for the default outbound route. `connect` on a UDP socket sends no packets.
pub(crate) fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// One active network adapter address offered in the listening-IP picker.
/// Only non-loopback, non-unspecified IPv4 addresses are returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LanInterface {
    pub(crate) name: String,
    pub(crate) ip: IpAddr,
}

impl LanInterface {
    /// Short label used in the select trigger: the adapter name when the
    /// platform provides one, followed by its IPv4 address.
    pub(crate) fn label(&self) -> String {
        if self.name.is_empty() {
            self.ip.to_string()
        } else {
            format!("{} · {}", self.name, self.ip)
        }
    }
}

fn usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_broadcast() && !ip.is_multicast()
}

/// Filter, de-duplicate by address and sort adapter rows so the picker order
/// stays stable across refreshes.
fn normalize_interfaces(raw: impl IntoIterator<Item = LanInterface>) -> Vec<LanInterface> {
    let mut seen = HashSet::new();
    let mut interfaces: Vec<LanInterface> = raw
        .into_iter()
        .filter(|interface| match interface.ip {
            IpAddr::V4(ip) => usable_lan_ipv4(ip),
            IpAddr::V6(_) => false,
        })
        .filter(|interface| seen.insert(interface.ip))
        .collect();
    interfaces.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.ip.cmp(&right.ip))
    });
    interfaces
}

#[cfg(windows)]
fn wide_string(pointer: *const u16) -> String {
    if pointer.is_null() {
        return String::new();
    }
    let mut length = 0usize;
    // SAFETY: adapter friendly names are NUL-terminated wide strings owned by
    // the buffer returned from GetAdaptersAddresses.
    unsafe {
        while *pointer.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length))
    }
}

#[cfg(windows)]
fn ipv4_from_socket(
    address: windows_sys::Win32::Networking::WinSock::SOCKET_ADDRESS,
) -> Option<Ipv4Addr> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    if address.lpSockaddr.is_null()
        || address.iSockaddrLength < std::mem::size_of::<SOCKADDR_IN>() as i32
    {
        return None;
    }
    // SAFETY: the socket address and its length come from the OS adapter list.
    // Check the family before interpreting the storage as SOCKADDR_IN.
    let ip = unsafe {
        let base = &*address.lpSockaddr;
        if base.sa_family != AF_INET {
            return None;
        }
        let socket = &*address.lpSockaddr.cast::<SOCKADDR_IN>();
        Ipv4Addr::from(socket.sin_addr.S_un.S_addr.to_ne_bytes())
    };
    usable_lan_ipv4(ip).then_some(ip)
}

#[cfg(windows)]
fn windows_lan_interfaces() -> Result<Vec<LanInterface>, u32> {
    use std::mem::size_of;
    use std::ptr;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::AF_INET;

    const ERROR_SUCCESS: u32 = 0;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    const ERROR_NO_DATA: u32 = 232;

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    // `Vec<usize>` keeps the buffer aligned for the adapter structs.
    let mut buffer: Vec<usize> = Vec::new();
    let mut first = ptr::null_mut();
    let mut loaded = false;
    for _ in 0..4 {
        let words = (size as usize).div_ceil(size_of::<usize>()).max(1);
        if buffer.len() < words {
            buffer.resize(words, 0);
        }
        first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `first` points to `size` writable bytes aligned for the
        // structure, and the API writes a linked list into that buffer.
        let status =
            unsafe { GetAdaptersAddresses(AF_INET as u32, flags, ptr::null(), first, &mut size) };
        if status == ERROR_SUCCESS {
            loaded = true;
            break;
        }
        if status == ERROR_NO_DATA {
            return Ok(Vec::new());
        }
        if status != ERROR_BUFFER_OVERFLOW {
            return Err(status);
        }
    }
    if !loaded {
        return Err(ERROR_BUFFER_OVERFLOW);
    }

    let mut raw = Vec::new();
    let mut current = first;
    while !current.is_null() {
        // SAFETY: every node in the linked list is owned by the buffer above
        // and remains valid until this function returns.
        let adapter = unsafe { &*current };
        if adapter.OperStatus == IfOperStatusUp {
            let name = wide_string(adapter.FriendlyName);
            let mut unicast = adapter.FirstUnicastAddress;
            while !unicast.is_null() {
                // SAFETY: each unicast node is part of the same OS-owned list.
                let address = unsafe { &*unicast };
                if let Some(ip) = ipv4_from_socket(address.Address) {
                    raw.push(LanInterface {
                        name: name.clone(),
                        ip: IpAddr::V4(ip),
                    });
                }
                unicast = address.Next;
            }
        }
        current = adapter.Next;
    }
    Ok(normalize_interfaces(raw))
}

/// Enumerate active network adapter IPv4 addresses for the desktop picker.
/// Returns an empty list when enumeration fails; the UI still offers the
/// "all adapters" option and reports that no specific address was found.
#[cfg(windows)]
pub(crate) fn lan_interfaces() -> Vec<LanInterface> {
    match windows_lan_interfaces() {
        Ok(interfaces) => interfaces,
        Err(code) => {
            tracing::warn!(code, "无法枚举本机网卡地址");
            Vec::new()
        }
    }
}

/// Non-Windows fallback: offer only the primary outbound-route IPv4 address.
#[cfg(not(windows))]
pub(crate) fn lan_interfaces() -> Vec<LanInterface> {
    normalize_interfaces(
        detect_lan_ipv4()
            .map(|ip| LanInterface {
                name: String::new(),
                ip: IpAddr::V4(ip),
            })
            .into_iter(),
    )
}

pub(crate) fn firewall_rule_name(port: u16) -> String {
    format!("Vaultkey LAN Proxy TCP {port}")
}

/// Build the elevated PowerShell payload that allows only this executable,
/// this TCP port, Private firewall profiles and the local subnet.
pub(crate) fn firewall_script(port: u16, exe: &std::path::Path) -> String {
    let rule = firewall_rule_name(port).replace('\'', "''");
    let exe = exe.display().to_string().replace('\'', "''");
    format!(
        "$ErrorActionPreference = 'Stop'\n$ruleName = '{rule}'\nGet-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule\nNew-NetFirewallRule -DisplayName $ruleName -Direction Inbound -Action Allow -Protocol TCP -LocalPort {port} -Program '{exe}' -Profile Private -RemoteAddress LocalSubnet -Enabled True | Out-Null\n"
    )
}

#[cfg(windows)]
fn encode_powershell(script: &str) -> String {
    use base64::Engine as _;
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

#[cfg(windows)]
pub(crate) fn allow_windows_firewall(port: u16) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| {
        tr_string(
            format!("无法定位 Vaultkey 可执行文件：{e}"),
            format!("Could not locate the Vaultkey executable: {e}"),
        )
    })?;
    let inner = firewall_script(port, &exe);
    let inner_b64 = encode_powershell(&inner);
    // A narrow UAC elevation that runs only the generated firewall rule and
    // exits. Encoding avoids quoting issues for paths with spaces or quotes.
    let outer = format!(
        "$p = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-EncodedCommand','{inner_b64}' -Verb RunAs -Wait -PassThru; exit $p.ExitCode"
    );
    let outer_b64 = encode_powershell(&outer);
    let status = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &outer_b64,
        ])
        .status()
        .map_err(|e| {
            tr_string(
                format!("无法启动 Windows 防火墙助手：{e}"),
                format!("Could not start the Windows Firewall helper: {e}"),
            )
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(tr(
            "未完成防火墙放行（可能取消了管理员授权）。请重试，或手动允许 Vaultkey 在专用网络入站。",
            "Firewall access was not granted (the administrator prompt may have been cancelled). Try again, or manually allow Vaultkey on private networks.",
        )
        .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firewall_script_is_narrowly_scoped_and_escapes_quotes() {
        let script = firewall_script(
            8787,
            std::path::Path::new(r"C:\Users\O'Brien\Vaultkey\vaultkey.exe"),
        );
        assert!(script.contains("Vaultkey LAN Proxy TCP 8787"));
        assert!(script.contains("-LocalPort 8787"));
        assert!(script.contains("-Profile Private"));
        assert!(script.contains("-RemoteAddress LocalSubnet"));
        assert!(script.contains("-Protocol TCP"));
        assert!(script.contains("-Direction Inbound"));
        assert!(script.contains("-Action Allow"));
        assert!(script.contains(r"C:\Users\O''Brien\Vaultkey\vaultkey.exe"));
    }

    #[test]
    fn interfaces_exclude_loopback_unspecified_and_duplicates() {
        let input = vec![
            LanInterface {
                name: "Wi-Fi".to_string(),
                ip: "192.168.1.20".parse().unwrap(),
            },
            LanInterface {
                name: "Loopback".to_string(),
                ip: "127.0.0.1".parse().unwrap(),
            },
            LanInterface {
                name: "Any".to_string(),
                ip: "0.0.0.0".parse().unwrap(),
            },
            LanInterface {
                name: "Wi-Fi duplicate".to_string(),
                ip: "192.168.1.20".parse().unwrap(),
            },
            LanInterface {
                name: "Tailscale".to_string(),
                ip: "100.64.1.2".parse().unwrap(),
            },
            LanInterface {
                name: "Broadcast".to_string(),
                ip: "255.255.255.255".parse().unwrap(),
            },
            LanInterface {
                name: "IPv6".to_string(),
                ip: "fd00::1".parse().unwrap(),
            },
        ];
        let interfaces = normalize_interfaces(input);
        let addresses: Vec<String> = interfaces.iter().map(|i| i.ip.to_string()).collect();
        assert_eq!(addresses, ["100.64.1.2", "192.168.1.20"]);
        assert_eq!(interfaces[0].name, "Tailscale");
        assert_eq!(interfaces[1].label(), "Wi-Fi · 192.168.1.20");
    }

    #[test]
    fn interface_label_falls_back_to_the_address() {
        let interface = LanInterface {
            name: String::new(),
            ip: "10.0.0.5".parse().unwrap(),
        };
        assert_eq!(interface.label(), "10.0.0.5");
    }
}
