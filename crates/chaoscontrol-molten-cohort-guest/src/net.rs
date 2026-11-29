// r[impl chaoscontrol.molten_cohort.kernel_transport]
//! Kernel IPv4 interface configuration through `ioctl`, without userspace
//! network tools. Shell only: every function performs a syscall.

use std::io;
use std::net::Ipv4Addr;

const SIOCGIFFLAGS: libc::c_ulong = 0x8913;
const SIOCSIFFLAGS: libc::c_ulong = 0x8914;
const SIOCSIFADDR: libc::c_ulong = 0x8916;
const SIOCSIFNETMASK: libc::c_ulong = 0x891c;
const IFF_UP: libc::c_short = 0x1;
const IFF_RUNNING: libc::c_short = 0x40;
const IFNAMSIZ: usize = 16;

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

fn name_bytes(name: &str) -> io::Result<[u8; IFNAMSIZ]> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() >= IFNAMSIZ {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "interface name",
        ));
    }
    let mut out = [0; IFNAMSIZ];
    out[..bytes.len()].copy_from_slice(bytes);
    Ok(out)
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
        let result = unsafe { libc::ioctl(self.0, request as libc::Ioctl, argument as *mut T) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

fn sockaddr(address: Ipv4Addr) -> libc::sockaddr_in {
    let mut sockaddr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sockaddr.sin_family = libc::AF_INET as libc::sa_family_t;
    sockaddr.sin_addr.s_addr = u32::from_ne_bytes(address.octets());
    sockaddr
}

/// Set `IFF_UP | IFF_RUNNING` on one interface.
pub fn bring_up(name: &str) -> io::Result<()> {
    let socket = ControlSocket::open()?;
    let mut request = IfReqFlags {
        name: name_bytes(name)?,
        flags: 0,
        pad: [0; 22],
    };
    socket.ioctl(SIOCGIFFLAGS, &mut request)?;
    request.flags |= IFF_UP | IFF_RUNNING;
    socket.ioctl(SIOCSIFFLAGS, &mut request)
}

/// Assign one IPv4 address and prefix to an interface, then bring it up.
pub fn configure_ipv4(name: &str, address: Ipv4Addr, prefix_length: u8) -> io::Result<()> {
    if prefix_length > 32 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "prefix length"));
    }
    let socket = ControlSocket::open()?;
    let mut request = IfReqAddr {
        name: name_bytes(name)?,
        addr: sockaddr(address),
        pad: [0; 8],
    };
    socket.ioctl(SIOCSIFADDR, &mut request)?;
    let mask = u32::MAX
        .checked_shl(32 - u32::from(prefix_length))
        .unwrap_or(0);
    request.addr = sockaddr(Ipv4Addr::from(mask));
    socket.ioctl(SIOCSIFNETMASK, &mut request)?;
    bring_up(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify chaoscontrol.molten_cohort.kernel_transport]
    #[test]
    fn ifreq_layouts_match_the_kernel_abi() {
        assert_eq!(std::mem::size_of::<IfReqFlags>(), 40);
        assert_eq!(std::mem::size_of::<IfReqAddr>(), 40);
        assert!(name_bytes("eth0").is_ok());
        assert!(name_bytes("").is_err());
        assert!(name_bytes("an-interface-name-too-long").is_err());
        let address = sockaddr(Ipv4Addr::new(10, 0, 0, 2));
        assert_eq!(address.sin_addr.s_addr.to_ne_bytes(), [10, 0, 0, 2]);
    }
}
