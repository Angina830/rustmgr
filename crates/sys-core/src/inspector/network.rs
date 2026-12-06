//! Per-process and system-wide TCP/UDP IPv4 & IPv6 socket enumeration via
//! `GetExtendedTcpTable` / `GetExtendedUdpTable` and `:PORT` search helpers.

use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP_STATE_CLOSE_WAIT, MIB_TCP_STATE_CLOSED,
    MIB_TCP_STATE_CLOSING, MIB_TCP_STATE_DELETE_TCB, MIB_TCP_STATE_ESTAB, MIB_TCP_STATE_FIN_WAIT1,
    MIB_TCP_STATE_FIN_WAIT2, MIB_TCP_STATE_LAST_ACK, MIB_TCP_STATE_LISTEN, MIB_TCP_STATE_SYN_RCVD,
    MIB_TCP_STATE_SYN_SENT, MIB_TCP_STATE_TIME_WAIT, MIB_TCP6ROW_OWNER_PID,
    MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

/// Transport & IP address family of an open network socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SocketProtocol {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

impl SocketProtocol {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp4 => "TCP4",
            Self::Tcp6 => "TCP6",
            Self::Udp4 => "UDP4",
            Self::Udp6 => "UDP6",
        }
    }
}

/// TCP connection state (`MIB_TCP_STATE_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TcpState {
    Closed,
    Listen,
    SynSent,
    SynRcvd,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    DeleteTcb,
    Unknown(u32),
}

impl TcpState {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw as i32 {
            MIB_TCP_STATE_CLOSED => Self::Closed,
            MIB_TCP_STATE_LISTEN => Self::Listen,
            MIB_TCP_STATE_SYN_SENT => Self::SynSent,
            MIB_TCP_STATE_SYN_RCVD => Self::SynRcvd,
            MIB_TCP_STATE_ESTAB => Self::Established,
            MIB_TCP_STATE_FIN_WAIT1 => Self::FinWait1,
            MIB_TCP_STATE_FIN_WAIT2 => Self::FinWait2,
            MIB_TCP_STATE_CLOSE_WAIT => Self::CloseWait,
            MIB_TCP_STATE_CLOSING => Self::Closing,
            MIB_TCP_STATE_LAST_ACK => Self::LastAck,
            MIB_TCP_STATE_TIME_WAIT => Self::TimeWait,
            MIB_TCP_STATE_DELETE_TCB => Self::DeleteTcb,
            _ => Self::Unknown(raw),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "CLOSED",
            Self::Listen => "LISTEN",
            Self::SynSent => "SYN_SENT",
            Self::SynRcvd => "SYN_RCVD",
            Self::Established => "ESTABLISHED",
            Self::FinWait1 => "FIN_WAIT1",
            Self::FinWait2 => "FIN_WAIT2",
            Self::CloseWait => "CLOSE_WAIT",
            Self::Closing => "CLOSING",
            Self::LastAck => "LAST_ACK",
            Self::TimeWait => "TIME_WAIT",
            Self::DeleteTcb => "DELETE_TCB",
            Self::Unknown(_) => "UNKNOWN",
        }
    }

    #[must_use]
    const fn sort_rank(self) -> u8 {
        match self {
            Self::Listen => 0,
            Self::Established => 1,
            Self::SynSent | Self::SynRcvd => 2,
            Self::CloseWait | Self::FinWait1 | Self::FinWait2 | Self::Closing | Self::LastAck => 3,
            Self::TimeWait => 4,
            Self::Closed | Self::DeleteTcb | Self::Unknown(_) => 5,
        }
    }
}

/// Single open TCP or UDP socket owned by a Windows process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketEntry {
    pub pid: u32,
    pub protocol: SocketProtocol,
    pub local_addr: IpAddr,
    pub local_port: u16,
    pub remote_addr: Option<IpAddr>,
    pub remote_port: Option<u16>,
    pub state: Option<TcpState>,
}

impl SocketEntry {
    /// Formats the local endpoint as `ip:port` (or `[ipv6]:port`).
    #[must_use]
    pub fn local_endpoint(&self) -> String {
        format_endpoint(self.local_addr, self.local_port)
    }

    /// Formats the remote endpoint as `ip:port` (or `*:*` for UDP / listening TCP).
    #[must_use]
    pub fn remote_endpoint(&self) -> String {
        match (self.remote_addr, self.remote_port, self.state) {
            (_, _, Some(TcpState::Listen)) | (None, _, _) => "*:*".to_string(),
            (Some(addr), Some(port), _) => format_endpoint(addr, port),
            (Some(addr), None, _) => addr.to_string(),
        }
    }

    /// Returns `true` if `port` matches either `local_port` or `remote_port`.
    #[must_use]
    pub const fn matches_port(&self, port: u16) -> bool {
        self.local_port == port || matches!(self.remote_port, Some(rp) if rp == port)
    }
}

fn format_endpoint(addr: IpAddr, port: u16) -> String {
    match addr {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    }
}

#[inline]
const fn port_from_network_dword(raw: u32) -> u16 {
    u16::from_be((raw & 0xFFFF) as u16)
}

/// Parses a port search query such as `":3000"`, `":8080"`, or `"port:443"` into a valid TCP/UDP port (`1..=65535`).
#[must_use]
pub fn parse_port_query(query: &str) -> Option<u16> {
    let trimmed = query.trim();
    let digits = if let Some(rest) = trimmed.strip_prefix(':') {
        rest.trim()
    } else if trimmed
        .as_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"port:"))
    {
        // SAFETY: `prefix` matched 5 ASCII bytes (`"port:"`), so index 5 is a UTF-8 char boundary.
        trimmed[5..].trim()
    } else {
        return None;
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = digits.parse().ok()?;
    if port == 0 { None } else { Some(port) }
}

/// Enumerates all system-wide IPv4 & IPv6 TCP and UDP sockets with owning PIDs.
#[must_use]
pub fn enumerate_all_sockets() -> Vec<SocketEntry> {
    let mut out = Vec::with_capacity(256);
    collect_tcp4(&mut out);
    collect_tcp6(&mut out);
    collect_udp4(&mut out);
    collect_udp6(&mut out);
    sort_sockets(&mut out);
    out
}

/// Enumerates all open IPv4 & IPv6 TCP and UDP sockets owned by `pid`.
#[must_use]
pub fn enumerate_process_sockets(pid: u32) -> Vec<SocketEntry> {
    let mut sockets: Vec<SocketEntry> = enumerate_all_sockets()
        .into_iter()
        .filter(|s| s.pid == pid)
        .collect();
    sort_sockets(&mut sockets);
    sockets
}

/// Finds all live sockets matching `port` (either local or remote port) across all processes.
#[must_use]
pub fn find_sockets_by_port(port: u16) -> Vec<SocketEntry> {
    if port == 0 {
        return Vec::new();
    }
    enumerate_all_sockets()
        .into_iter()
        .filter(|s| s.matches_port(port))
        .collect()
}

fn sort_sockets(sockets: &mut [SocketEntry]) {
    sockets.sort_by(|a, b| {
        let rank_a = a.state.map_or(10, TcpState::sort_rank);
        let rank_b = b.state.map_or(10, TcpState::sort_rank);
        rank_a
            .cmp(&rank_b)
            .then_with(|| a.protocol.cmp(&b.protocol))
            .then_with(|| a.local_port.cmp(&b.local_port))
            .then_with(|| a.remote_port.cmp(&b.remote_port))
            .then_with(|| a.pid.cmp(&b.pid))
    });
}

fn query_tcp_table_raw(af: u32) -> Option<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: Query required buffer size with null pointer.
    let initial =
        unsafe { GetExtendedTcpTable(null_mut(), &mut size, 0, af, TCP_TABLE_OWNER_PID_ALL, 0) };
    if initial != ERROR_INSUFFICIENT_BUFFER && initial != NO_ERROR {
        return None;
    }
    let mut buf = vec![0u8; (size as usize).max(4096) + 2048];
    for _ in 0..5 {
        let mut len = buf.len() as u32;
        // SAFETY: `buf` is valid writable memory of `len` bytes.
        let rc = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr().cast::<c_void>(),
                &mut len,
                0,
                af,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if rc == NO_ERROR {
            buf.truncate((len as usize).min(buf.len()));
            return Some(buf);
        }
        if rc == ERROR_INSUFFICIENT_BUFFER {
            let next_len = (len as usize).max(buf.len().saturating_mul(2)) + 2048;
            buf.resize(next_len.min(32 * 1024 * 1024), 0);
            continue;
        }
        break;
    }
    None
}

fn query_udp_table_raw(af: u32) -> Option<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: Query required buffer size with null pointer.
    let initial =
        unsafe { GetExtendedUdpTable(null_mut(), &mut size, 0, af, UDP_TABLE_OWNER_PID, 0) };
    if initial != ERROR_INSUFFICIENT_BUFFER && initial != NO_ERROR {
        return None;
    }
    let mut buf = vec![0u8; (size as usize).max(4096) + 2048];
    for _ in 0..5 {
        let mut len = buf.len() as u32;
        // SAFETY: `buf` is valid writable memory of `len` bytes.
        let rc = unsafe {
            GetExtendedUdpTable(
                buf.as_mut_ptr().cast::<c_void>(),
                &mut len,
                0,
                af,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if rc == NO_ERROR {
            buf.truncate((len as usize).min(buf.len()));
            return Some(buf);
        }
        if rc == ERROR_INSUFFICIENT_BUFFER {
            let next_len = (len as usize).max(buf.len().saturating_mul(2)) + 2048;
            buf.resize(next_len.min(32 * 1024 * 1024), 0);
            continue;
        }
        break;
    }
    None
}

fn collect_tcp4(out: &mut Vec<SocketEntry>) {
    let Some(buf) = query_tcp_table_raw(u32::from(AF_INET)) else {
        return;
    };
    let rows_off = offset_of!(MIB_TCPTABLE_OWNER_PID, table);
    if buf.len() < rows_off {
        return;
    }
    let count = u32::from_ne_bytes(buf[0..4].try_into().expect("4 bytes")) as usize;
    let stride = size_of::<MIB_TCPROW_OWNER_PID>();
    let max_rows = buf.len().saturating_sub(rows_off) / stride;
    for i in 0..count.min(max_rows) {
        // SAFETY: `rows_off + i * stride + stride <= buf.len()`.
        let row = unsafe {
            std::ptr::read_unaligned(
                buf.as_ptr()
                    .add(rows_off + i * stride)
                    .cast::<MIB_TCPROW_OWNER_PID>(),
            )
        };
        let state = TcpState::from_raw(row.dwState);
        let local_addr = IpAddr::V4(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()));
        let remote_addr = IpAddr::V4(Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes()));
        let local_port = port_from_network_dword(row.dwLocalPort);
        let remote_port = if state == TcpState::Listen {
            0
        } else {
            port_from_network_dword(row.dwRemotePort)
        };
        out.push(SocketEntry {
            pid: row.dwOwningPid,
            protocol: SocketProtocol::Tcp4,
            local_addr,
            local_port,
            remote_addr: Some(remote_addr),
            remote_port: Some(remote_port),
            state: Some(state),
        });
    }
}

fn collect_tcp6(out: &mut Vec<SocketEntry>) {
    let Some(buf) = query_tcp_table_raw(u32::from(AF_INET6)) else {
        return;
    };
    let rows_off = offset_of!(MIB_TCP6TABLE_OWNER_PID, table);
    if buf.len() < rows_off {
        return;
    }
    let count = u32::from_ne_bytes(buf[0..4].try_into().expect("4 bytes")) as usize;
    let stride = size_of::<MIB_TCP6ROW_OWNER_PID>();
    let max_rows = buf.len().saturating_sub(rows_off) / stride;
    for i in 0..count.min(max_rows) {
        // SAFETY: `rows_off + i * stride + stride <= buf.len()`.
        let row = unsafe {
            std::ptr::read_unaligned(
                buf.as_ptr()
                    .add(rows_off + i * stride)
                    .cast::<MIB_TCP6ROW_OWNER_PID>(),
            )
        };
        let state = TcpState::from_raw(row.dwState);
        let local_addr = IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr));
        let remote_addr = IpAddr::V6(Ipv6Addr::from(row.ucRemoteAddr));
        let local_port = port_from_network_dword(row.dwLocalPort);
        let remote_port = if state == TcpState::Listen {
            0
        } else {
            port_from_network_dword(row.dwRemotePort)
        };
        out.push(SocketEntry {
            pid: row.dwOwningPid,
            protocol: SocketProtocol::Tcp6,
            local_addr,
            local_port,
            remote_addr: Some(remote_addr),
            remote_port: Some(remote_port),
            state: Some(state),
        });
    }
}

fn collect_udp4(out: &mut Vec<SocketEntry>) {
    let Some(buf) = query_udp_table_raw(u32::from(AF_INET)) else {
        return;
    };
    let rows_off = offset_of!(MIB_UDPTABLE_OWNER_PID, table);
    if buf.len() < rows_off {
        return;
    }
    let count = u32::from_ne_bytes(buf[0..4].try_into().expect("4 bytes")) as usize;
    let stride = size_of::<MIB_UDPROW_OWNER_PID>();
    let max_rows = buf.len().saturating_sub(rows_off) / stride;
    for i in 0..count.min(max_rows) {
        // SAFETY: `rows_off + i * stride + stride <= buf.len()`.
        let row = unsafe {
            std::ptr::read_unaligned(
                buf.as_ptr()
                    .add(rows_off + i * stride)
                    .cast::<MIB_UDPROW_OWNER_PID>(),
            )
        };
        out.push(SocketEntry {
            pid: row.dwOwningPid,
            protocol: SocketProtocol::Udp4,
            local_addr: IpAddr::V4(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes())),
            local_port: port_from_network_dword(row.dwLocalPort),
            remote_addr: None,
            remote_port: None,
            state: None,
        });
    }
}

fn collect_udp6(out: &mut Vec<SocketEntry>) {
    let Some(buf) = query_udp_table_raw(u32::from(AF_INET6)) else {
        return;
    };
    let rows_off = offset_of!(MIB_UDP6TABLE_OWNER_PID, table);
    if buf.len() < rows_off {
        return;
    }
    let count = u32::from_ne_bytes(buf[0..4].try_into().expect("4 bytes")) as usize;
    let stride = size_of::<MIB_UDP6ROW_OWNER_PID>();
    let max_rows = buf.len().saturating_sub(rows_off) / stride;
    for i in 0..count.min(max_rows) {
        // SAFETY: `rows_off + i * stride + stride <= buf.len()`.
        let row = unsafe {
            std::ptr::read_unaligned(
                buf.as_ptr()
                    .add(rows_off + i * stride)
                    .cast::<MIB_UDP6ROW_OWNER_PID>(),
            )
        };
        out.push(SocketEntry {
            pid: row.dwOwningPid,
            protocol: SocketProtocol::Udp6,
            local_addr: IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr)),
            local_port: port_from_network_dword(row.dwLocalPort),
            remote_addr: None,
            remote_port: None,
            state: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, UdpSocket};

    #[test]
    fn parses_port_queries_strictly() {
        assert_eq!(parse_port_query(":3000"), Some(3000));
        assert_eq!(parse_port_query(" :8080 "), Some(8080));
        assert_eq!(parse_port_query("port:443"), Some(443));
        assert_eq!(parse_port_query("PORT:65535"), Some(65535));
        assert_eq!(parse_port_query(":0"), None);
        assert_eq!(parse_port_query(":70000"), None);
        assert_eq!(parse_port_query(":abc"), None);
        assert_eq!(parse_port_query("chrome"), None);
        assert_eq!(parse_port_query("3000"), None);
        // Non-ASCII / Cyrillic / emoji inputs whose byte length >= 6 must never panic on char boundaries.
        assert_eq!(parse_port_query("абв"), None);
        assert_eq!(parse_port_query("проводник"), None);
        assert_eq!(parse_port_query("тест"), None);
        assert_eq!(parse_port_query("порт:3000"), None);
        assert_eq!(parse_port_query("🚀abc"), None);
    }

    #[test]
    fn detects_live_tcp_and_udp_sockets_for_current_process() {
        let my_pid = std::process::id();
        let tcp = TcpListener::bind("127.0.0.1:0").expect("bind loopback TCP4");
        let tcp_port = tcp.local_addr().expect("tcp local_addr").port();
        let udp = UdpSocket::bind("127.0.0.1:0").expect("bind loopback UDP4");
        let udp_port = udp.local_addr().expect("udp local_addr").port();

        let sockets = enumerate_process_sockets(my_pid);
        let found_tcp = sockets.iter().find(|s| {
            s.protocol == SocketProtocol::Tcp4
                && s.local_port == tcp_port
                && s.state == Some(TcpState::Listen)
        });
        assert!(
            found_tcp.is_some(),
            "must detect live TCP4 listener on port {tcp_port}; got {sockets:?}"
        );

        let found_udp = sockets
            .iter()
            .find(|s| s.protocol == SocketProtocol::Udp4 && s.local_port == udp_port);
        assert!(
            found_udp.is_some(),
            "must detect live UDP4 socket on port {udp_port}; got {sockets:?}"
        );

        let by_port = find_sockets_by_port(tcp_port);
        assert!(
            by_port
                .iter()
                .any(|s| s.pid == my_pid && s.local_port == tcp_port),
            "find_sockets_by_port({tcp_port}) must return current PID"
        );

        // IPv6 loopback check (optional if IPv6 disabled on host).
        if let Ok(tcp6) = TcpListener::bind("[::1]:0") {
            let p6 = tcp6.local_addr().expect("tcp6 local_addr").port();
            let by_p6 = find_sockets_by_port(p6);
            assert!(
                by_p6.iter().any(|s| s.pid == my_pid
                    && s.protocol == SocketProtocol::Tcp6
                    && s.local_port == p6),
                "must detect IPv6 TCP listener on port {p6}"
            );
            drop(tcp6);
        }

        drop(tcp);
        drop(udp);
    }
}
