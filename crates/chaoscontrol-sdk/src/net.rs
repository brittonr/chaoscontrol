//! Safe Linux KVM guest networking bring-up helpers.
//!
//! Configures IPv4 interfaces directly through Linux socket ioctls
//! (`SIOCSIFADDR`, `SIOCSIFNETMASK`, `SIOCGIFFLAGS`, `SIOCSIFFLAGS`) with zero
//! shell or `iproute2` dependency so guests can keep `#![forbid(unsafe_code)]`.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::fd::FromRawFd;

const SIOCGIFFLAGS: libc::c_ulong = 0x8913;
const SIOCSIFFLAGS: libc::c_ulong = 0x8914;
const SIOCSIFADDR: libc::c_ulong = 0x8916;
const SIOCSIFNETMASK: libc::c_ulong = 0x891c;
const IFF_UP: libc::c_short = 0x1;
const IFF_RUNNING: libc::c_short = 0x40;
const IFNAMSIZ: usize = 16;

const VIRTIO_PAIR_MAX_VM_ID: u32 = 252;
const VIRTIO_PAIR_MAX_ATTEMPTS: usize = 100;
const VIRTIO_PAIR_SPIN_ITERS: usize = 100_000;

#[repr(C)]
struct IfReqFlags {
    name: [u8; IFNAMSIZ],
    flags: libc::c_short,
    pad: [u8; 22],
}

#[repr(C)]
struct IfReqAddr {
    name: [u8; IFNAMSIZ],
    addr: libc::sockaddr_in,
    pad: [u8; 8],
}

fn validate_interface_name(iface: &str) -> io::Result<[u8; IFNAMSIZ]> {
    let bytes = iface.as_bytes();
    if bytes.is_empty() || bytes.len() >= IFNAMSIZ || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "interface name must be 1..16 bytes without NUL bytes",
        ));
    }
    let mut out = [0u8; IFNAMSIZ];
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(out)
}

fn validate_prefix_len(prefix_len: u8) -> io::Result<Ipv4Addr> {
    if prefix_len > 32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPv4 prefix length must be <= 32",
        ));
    }
    let mask = u32::MAX
        .checked_shl(32 - u32::from(prefix_len))
        .unwrap_or(0);
    Ok(Ipv4Addr::from(mask))
}

fn validate_virtio_pair_ip(vm_id: u32) -> io::Result<Ipv4Addr> {
    if vm_id > VIRTIO_PAIR_MAX_VM_ID {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("vm_id must be < {} (got {vm_id})", VIRTIO_PAIR_MAX_VM_ID + 1),
        ));
    }
    let host_octet = u8::try_from(vm_id + 1).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "vm_id overflowed IPv4 octet")
    })?;
    Ok(Ipv4Addr::new(10, 0, 0, host_octet))
}

struct ControlSocket(libc::c_int);

impl ControlSocket {
    fn open() -> io::Result<Self> {
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(fd))
    }

    fn ioctl<T>(&self, request: libc::c_ulong, argument: &mut T) -> io::Result<()> {
        let rc = unsafe {
            libc::ioctl(
                self.0,
                request as libc::Ioctl,
                std::ptr::from_mut(argument),
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

fn ipv4_sockaddr(ip: Ipv4Addr) -> libc::sockaddr_in {
    let mut addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    addr.sin_family = libc::AF_INET as libc::sa_family_t;
    addr.sin_addr.s_addr = u32::from_ne_bytes(ip.octets());
    addr
}

/// Assign an IPv4 address and subnet mask to a Linux network interface and
/// bring it up (`IFF_UP | IFF_RUNNING`).
///
/// Validates that `iface` is 1..16 non-NUL bytes and `prefix_len <= 32`.
pub fn configure_ipv4_interface(iface: &str, ip: Ipv4Addr, prefix_len: u8) -> io::Result<()> {
    let name = validate_interface_name(iface)?;
    let netmask = validate_prefix_len(prefix_len)?;

    let socket = ControlSocket::open()?;
    let mut addr_req = IfReqAddr {
        name,
        addr: ipv4_sockaddr(ip),
        pad: [0u8; 8],
    };
    socket.ioctl(SIOCSIFADDR, &mut addr_req)?;

    addr_req.addr = ipv4_sockaddr(netmask);
    socket.ioctl(SIOCSIFNETMASK, &mut addr_req)?;

    let mut flags_req = IfReqFlags {
        name,
        flags: 0,
        pad: [0u8; 22],
    };
    socket.ioctl(SIOCGIFFLAGS, &mut flags_req)?;
    flags_req.flags |= IFF_UP | IFF_RUNNING;
    socket.ioctl(SIOCSIFFLAGS, &mut flags_req)
}

/// Configure and bring up the Linux loopback interface (`lo`, `127.0.0.1/8`).
pub fn bring_up_loopback() -> io::Result<()> {
    configure_ipv4_interface("lo", Ipv4Addr::LOCALHOST, 8)
}

/// Bring up `lo` (`127.0.0.1/8`) and `eth0` at `10.0.0.<vm_id + 1>/24`,
/// retrying `eth0` up to 100 times while `virtio-net` probes.
///
/// Rejects `vm_id >= 253` with [`io::ErrorKind::InvalidInput`].
pub fn configure_virtio_pair(vm_id: u32) -> io::Result<Ipv4Addr> {
    let eth0_ip = validate_virtio_pair_ip(vm_id)?;
    bring_up_loopback()?;

    let mut last_err = io::Error::other("virtio-net eth0 did not appear");
    for attempt in 0..VIRTIO_PAIR_MAX_ATTEMPTS {
        match configure_ipv4_interface("eth0", eth0_ip, 24) {
            Ok(()) => return Ok(eth0_ip),
            Err(err) => {
                last_err = err;
                if attempt + 1 < VIRTIO_PAIR_MAX_ATTEMPTS {
                    if crate::is_in_vm() {
                        crate::lifecycle::progress();
                    }
                    std::thread::yield_now();
                    for _ in 0..VIRTIO_PAIR_SPIN_ITERS {
                        core::hint::spin_loop();
                    }
                }
            }
        }
    }
    Err(last_err)
}

/// Open a non-blocking IPv4 [`TcpStream`] using `SOCK_NONBLOCK` + zero-timeout `poll(0)`
/// so KVM guests yield via [`crate::lifecycle::progress`] instead of blocking in kernel
/// `HLT` during `NetworkPartition` SYN drops.
///
/// The returned stream has `nonblocking = true` and `nodelay = true`.
pub fn connect_tcp_nonblocking(addr: SocketAddr, max_polls: usize) -> io::Result<TcpStream> {
    let SocketAddr::V4(v4) = addr else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only IPv4 virtio-net addresses are supported",
        ));
    };
    let fd = unsafe {
        libc::socket(
            libc::AF_INET,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { TcpStream::from_raw_fd(fd) };
    let _ = stream.set_nodelay(true);

    let mut sockaddr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sockaddr.sin_family = libc::AF_INET as libc::sa_family_t;
    sockaddr.sin_port = v4.port().to_be();
    sockaddr.sin_addr.s_addr = u32::from_ne_bytes(v4.ip().octets());

    let rc = unsafe {
        libc::connect(
            fd,
            std::ptr::from_ref(&sockaddr).cast(),
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    if rc == 0 {
        return Ok(stream);
    }
    let err = io::Error::last_os_error();
    if !matches!(err.raw_os_error(), Some(libc::EINPROGRESS | libc::EINTR)) {
        return Err(err);
    }
    for _ in 0..max_polls {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        let poll_rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        match poll_rc.cmp(&0) {
            std::cmp::Ordering::Less => {
                let poll_err = io::Error::last_os_error();
                if poll_err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(poll_err);
            }
            std::cmp::Ordering::Greater => {
                if (pfd.revents & libc::POLLNVAL) != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid socket descriptor during poll",
                    ));
                }
                if let Some(so_err) = stream.take_error()? {
                    return Err(so_err);
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLHUP)) != 0
                    && (pfd.revents & libc::POLLOUT) == 0
                {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        "socket closed or errored during nonblock connect",
                    ));
                }
                stream.peer_addr()?;
                return Ok(stream);
            }
            std::cmp::Ordering::Equal => {
                if crate::is_in_vm() {
                    crate::lifecycle::progress();
                }
                std::thread::yield_now();
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "virtio-net nonblock connect poll budget exhausted",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Ipv6Addr, SocketAddrV6, TcpListener};

    #[test]
    fn configure_ipv4_interface_validates_iface_and_prefix_len() {
        let err = configure_ipv4_interface("", Ipv4Addr::LOCALHOST, 8).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = configure_ipv4_interface("0123456789abcdef", Ipv4Addr::LOCALHOST, 8).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = configure_ipv4_interface("eth\0", Ipv4Addr::LOCALHOST, 24).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = configure_ipv4_interface("eth0", Ipv4Addr::new(10, 0, 0, 1), 33).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn validate_prefix_len_computes_expected_netmasks() {
        assert_eq!(validate_prefix_len(0).unwrap(), Ipv4Addr::new(0, 0, 0, 0));
        assert_eq!(validate_prefix_len(8).unwrap(), Ipv4Addr::new(255, 0, 0, 0));
        assert_eq!(
            validate_prefix_len(24).unwrap(),
            Ipv4Addr::new(255, 255, 255, 0)
        );
        assert_eq!(
            validate_prefix_len(32).unwrap(),
            Ipv4Addr::new(255, 255, 255, 255)
        );
        assert_eq!(
            validate_prefix_len(33).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn configure_virtio_pair_validates_vm_id_bounds() {
        assert_eq!(validate_virtio_pair_ip(0).unwrap(), Ipv4Addr::new(10, 0, 0, 1));
        assert_eq!(validate_virtio_pair_ip(1).unwrap(), Ipv4Addr::new(10, 0, 0, 2));
        assert_eq!(
            validate_virtio_pair_ip(252).unwrap(),
            Ipv4Addr::new(10, 0, 0, 253)
        );

        let err = configure_virtio_pair(253).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let err = configure_virtio_pair(u32::MAX).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn connect_tcp_nonblocking_rejects_ipv6() {
        let addr = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 8080, 0, 0));
        let err = connect_tcp_nonblocking(addr, 16).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn connect_tcp_nonblocking_connects_to_loopback_listener_and_exchanges_bytes() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();

        let mut client = connect_tcp_nonblocking(addr, 10_000).unwrap();
        assert_eq!(client.peer_addr().unwrap(), addr);
        assert!(client.nodelay().unwrap());

        let (mut server, _) = listener.accept().unwrap();
        client.set_nonblocking(false).unwrap();

        client.write_all(b"ping").unwrap();
        let mut req = [0u8; 4];
        server.read_exact(&mut req).unwrap();
        assert_eq!(&req, b"ping");

        server.write_all(b"pong").unwrap();
        let mut resp = [0u8; 4];
        client.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"pong");
    }

    #[test]
    fn connect_tcp_nonblocking_returns_connection_refused_on_closed_port() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let closed_addr = listener.local_addr().unwrap();
        drop(listener);

        let err = connect_tcp_nonblocking(closed_addr, 10_000).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
    }

    #[test]
    fn connect_tcp_nonblocking_zero_max_polls_times_out_or_fails_immediately() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let closed_addr = listener.local_addr().unwrap();
        drop(listener);

        let err = connect_tcp_nonblocking(closed_addr, 0).unwrap_err();
        assert!(
            matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused
            ),
            "expected TimedOut or immediate ConnectionRefused, got {err:?}"
        );
    }
}
