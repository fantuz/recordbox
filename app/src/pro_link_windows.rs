//! Windows-only passive LINK diagnostics. Never announces or serves files.
use crate::pro_link_packet::{decode, Event};
use std::{
    collections::BTreeMap,
    io,
    mem::{size_of, MaybeUninit},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    os::windows::io::{FromRawSocket, RawSocket},
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA},
    NetworkManagement::{
        IpHelper::{
            GetAdaptersAddresses, GetIfEntry2, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
            GAA_FLAG_SKIP_MULTICAST, IF_TYPE_ETHERNET_CSMACD, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
        },
        Ndis::NET_IF_OPER_STATUS_UP,
    },
    Networking::WinSock::{
        bind, getsockopt, setsockopt, WSACleanup, WSAGetLastError, WSASocketW, WSAStartup, AF_INET,
        INVALID_SOCKET, IPPROTO_IP, IPPROTO_UDP, IP_ADD_IFLIST, IP_GET_IFLIST, IP_IFLIST, SOCKADDR,
        SOCKADDR_IN, SOCKET, SOCK_DGRAM, WSADATA, WSA_FLAG_NO_HANDLE_INHERIT,
    },
};

const MAX_ADAPTER_BYTES: usize = 1024 * 1024;
const MAX_INTERFACES: usize = 256;
const MAX_ADDRS: usize = 128;
const PORT: u16 = 50_000;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct AdapterKey {
    luid: u64,
    address: Ipv4Addr,
}
impl AdapterKey {
    fn text(self) -> String {
        format!("{}:{}", self.luid, self.address)
    }
    fn parse(text: &str) -> Option<Self> {
        let (luid, address) = text.split_once(':')?;
        let address: Ipv4Addr = address.parse().ok()?;
        if !address.is_link_local() {
            return None;
        }
        Some(Self {
            luid: luid.parse().ok()?,
            address,
        })
    }
}

struct Adapter {
    key: AdapterKey,
    index: u32,
    alias: String,
}

fn wired_candidate(if_type: u32, oper_status: i32, flags: u8) -> bool {
    // MIB_IF_ROW2.InterfaceAndOperStatusFlags: first bit is HardwareInterface.
    if_type == IF_TYPE_ETHERNET_CSMACD && oper_status == NET_IF_OPER_STATUS_UP && flags & 1 != 0
}

fn adapters() -> io::Result<Vec<Adapter>> {
    let mut need = 15 * 1024u32;
    for _ in 0..3 {
        let n = need as usize;
        if n == 0 || n > MAX_ADAPTER_BYTES {
            return Err(io::Error::other(
                "Windows adapter list exceeds the supported size",
            ));
        }
        // Vec<u64> provides natural alignment for IP_ADAPTER_ADDRESSES_LH.
        let mut storage = vec![0u64; n.div_ceil(size_of::<u64>())];
        let head = storage.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                ptr::null(),
                head,
                &mut need,
            )
        };
        if status == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if status == ERROR_NO_DATA {
            return Ok(Vec::new());
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let mut result = Vec::new();
        let mut cursor = head;
        for _ in 0..MAX_INTERFACES {
            // The pointers are owned by the successful Win32 call and live in storage.
            let Some(adapter) = (unsafe { cursor.as_ref() }) else {
                break;
            };
            cursor = adapter.Next;
            let mut row = MIB_IF_ROW2 {
                InterfaceLuid: adapter.Luid,
                ..Default::default()
            };
            if unsafe { GetIfEntry2(&mut row) } != 0
                || row.InterfaceIndex == 0
                || !wired_candidate(
                    row.Type,
                    row.OperStatus,
                    row.InterfaceAndOperStatusFlags._bitfield,
                )
            {
                continue;
            }
            let alias_len = row
                .Alias
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(row.Alias.len());
            let alias: String = String::from_utf16_lossy(&row.Alias[..alias_len])
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect();
            let mut cursor = adapter.FirstUnicastAddress;
            for _ in 0..MAX_ADDRS {
                let Some(addr) = (unsafe { cursor.as_ref() }) else {
                    break;
                };
                cursor = addr.Next;
                let raw = addr.Address.lpSockaddr;
                if raw.is_null()
                    || addr.Address.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                    || unsafe { (*raw).sa_family } != AF_INET
                {
                    continue;
                }
                let ip = unsafe { (*raw.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr };
                let address = Ipv4Addr::from(ip.to_ne_bytes());
                if address.is_link_local() {
                    result.push(Adapter {
                        key: AdapterKey {
                            luid: unsafe { row.InterfaceLuid.Value },
                            address,
                        },
                        index: row.InterfaceIndex,
                        alias: alias.clone(),
                    });
                }
            }
        }
        result.sort_by(|a, b| (&a.alias, a.key.address).cmp(&(&b.alias, b.key.address)));
        result.dedup_by_key(|a| a.key);
        return Ok(result);
    }
    Err(io::Error::other(
        "The Windows adapter list changed; try again",
    ))
}

pub(crate) fn adapter_list() -> io::Result<String> {
    Ok(adapters()?
        .into_iter()
        .take(64)
        .map(|a| format!("{}\t{} ({})", a.key.text(), a.alias.trim(), a.key.address))
        .collect::<Vec<_>>()
        .join("\n"))
}

struct Winsock;
impl Winsock {
    fn start() -> io::Result<Self> {
        let mut data = MaybeUninit::<WSADATA>::uninit();
        let status = unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
        if status == 0 {
            Ok(Self)
        } else {
            Err(io::Error::from_raw_os_error(status))
        }
    }
}
impl Drop for Winsock {
    fn drop(&mut self) {
        unsafe {
            WSACleanup();
        }
    }
}

fn sock_error(action: &str) -> io::Error {
    let cause = io::Error::from_raw_os_error(unsafe { WSAGetLastError() });
    io::Error::other(format!("{action}: {cause}"))
}

fn option(raw: SOCKET, name: i32, value: u32) -> io::Result<()> {
    if unsafe {
        setsockopt(
            raw,
            IPPROTO_IP,
            name,
            (&raw const value).cast(),
            size_of::<u32>() as i32,
        )
    } != 0
    {
        return Err(sock_error(
            "Windows could not restrict this socket to the selected Ethernet adapter",
        ));
    }
    Ok(())
}

fn open_listener(index: u32, port: u16) -> io::Result<UdpSocket> {
    if index == 0 {
        return Err(io::Error::other("No wired interface selected"));
    }
    let raw = unsafe {
        WSASocketW(
            i32::from(AF_INET),
            SOCK_DGRAM,
            IPPROTO_UDP,
            ptr::null(),
            0,
            WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if raw == INVALID_SOCKET {
        return Err(sock_error("Could not open a LINK UDP socket"));
    }
    // Transfer ownership immediately so every failure also closes the socket.
    let socket = unsafe { UdpSocket::from_raw_socket(raw as RawSocket) };
    // Apply and verify the receive restriction before binding. No wildcard
    // listening fallback if the Winsock provider doesn't enforce the list.
    option(raw, IP_IFLIST, 1)?;
    option(raw, IP_ADD_IFLIST, index)?;
    let mut actual = 0u32;
    let mut size = size_of::<u32>() as i32;
    if unsafe {
        getsockopt(
            raw,
            IPPROTO_IP,
            IP_GET_IFLIST,
            (&raw mut actual).cast(),
            &mut size,
        )
    } != 0
    {
        return Err(sock_error(
            "Could not verify the Windows Ethernet restriction",
        ));
    }
    if size != size_of::<u32>() as i32 || actual != index {
        return Err(io::Error::other(
            "Windows did not confirm the selected adapter as the only allowed interface",
        ));
    }
    let address = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: port.to_be(),
        ..Default::default()
    };
    if unsafe {
        bind(
            raw,
            (&raw const address).cast::<SOCKADDR>(),
            size_of::<SOCKADDR_IN>() as i32,
        )
    } != 0
    {
        return Err(sock_error(
            "Could not listen on UDP 50000; another DJ application may be using it",
        ));
    }
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    Ok(socket)
}

pub(crate) fn discover(selection: &str) -> io::Result<String> {
    let key = AdapterKey::parse(selection)
        .ok_or_else(|| io::Error::other("Select a wired LINK adapter first"))?;
    let adapter = adapters()?
        .into_iter()
        .find(|a| a.key == key)
        .ok_or_else(|| {
            io::Error::other("The selected adapter changed or disconnected; find adapters again")
        })?;
    // Keep Winsock active until after the socket drops.
    let _winsock = Winsock::start()?;
    let socket = open_listener(adapter.index, PORT)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut peers = BTreeMap::new();
    let mut bytes = [0; 256];
    while Instant::now() < deadline {
        match socket.recv_from(&mut bytes) {
            Ok((n, SocketAddr::V4(source)))
                if source.ip().is_link_local() && *source.ip() != key.address =>
            {
                if let Some(Event::Peer { name, number }) = decode(PORT, &bytes[..n]) {
                    if peers.len() < 64 {
                        peers.insert((*source.ip(), number), name.to_owned());
                    }
                }
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) || e.raw_os_error() == Some(10040) => {} // bounded buffer, ignore oversize datagrams
            Err(e) => return Err(e),
        }
    }
    if peers.is_empty() {
        return Ok("No LINK peers heard in 5 seconds. Check the cable, adapter, and that the decks are powered up.".into());
    }
    Ok(peers
        .into_iter()
        .map(|((ip, number), name)| format!("{name} · player {number} · {ip}"))
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn winsock_enforces_a_single_receive_interface_on_loopback() -> io::Result<()> {
        use windows_sys::Win32::NetworkManagement::IpHelper::GetBestInterface;
        let _winsock = Winsock::start()?;
        let address = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
        let mut index = 0;
        let result = unsafe { GetBestInterface(address, &mut index) };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let listener = open_listener(index, 0)?;
        let port = listener.local_addr()?.port();
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        sender.send_to(b"LINK loopback test", (Ipv4Addr::LOCALHOST, port))?;
        let mut bytes = [0u8; 32];
        let (n, source) = listener.recv_from(&mut bytes)?;
        assert!(source.ip().is_loopback());
        assert_eq!(&bytes[..n], b"LINK loopback test");
        Ok(())
    }

    #[test]
    fn wlan_virtual_and_disconnected_adapters_are_not_candidates() {
        assert!(wired_candidate(
            IF_TYPE_ETHERNET_CSMACD,
            NET_IF_OPER_STATUS_UP,
            1
        ));
        assert!(!wired_candidate(71, NET_IF_OPER_STATUS_UP, 1));
        assert!(!wired_candidate(
            IF_TYPE_ETHERNET_CSMACD,
            NET_IF_OPER_STATUS_UP,
            0
        ));
        assert!(!wired_candidate(IF_TYPE_ETHERNET_CSMACD, 2, 1));
        assert!(AdapterKey::parse("123:169.254.10.11").is_some());
        assert!(AdapterKey::parse("123:192.168.1.2").is_none());
    }
}
