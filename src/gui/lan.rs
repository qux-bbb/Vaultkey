//! Helpers for the optional LAN-access mode: primary local IPv4 discovery
//! and a narrowly scoped Windows Firewall allowance.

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
}
