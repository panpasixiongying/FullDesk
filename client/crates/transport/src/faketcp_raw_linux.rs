//! Linux `AF_INET` + `SOCK_RAW` + `IPPROTO_TCP` + `IP_HDRINCL` 真实原始报文后端（需 `CAP_NET_RAW`）。
//!
//! @author kongweiguang

#![cfg(target_os = "linux")]

use std::{
    ffi::c_void,
    io,
    mem::size_of,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    os::fd::RawFd,
    time::{Duration, Instant},
};

use super::{FakeTcpCarrierKind, RawIpv4Transport};

const AF_INET: i32 = 2;
const SOCK_RAW: i32 = 3;
const IPPROTO_IP: i32 = 0;
const IPPROTO_TCP: i32 = 6;
const IP_HDRINCL: i32 = 3;
const SOL_SOCKET: i32 = 1;
const SO_RCVTIMEO: i32 = 20;

#[repr(C)]
struct TimeVal {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct SockAddrIn {
    sin_family: u16,
    sin_port: u16,
    sin_addr: u32,
    sin_zero: [u8; 8],
}

unsafe extern "C" {
    fn socket(domain: i32, ty: i32, protocol: i32) -> i32;
    fn setsockopt(fd: i32, level: i32, optname: i32, optval: *const c_void, optlen: u32) -> i32;
    fn sendto(
        fd: i32,
        buf: *const c_void,
        len: usize,
        flags: i32,
        addr: *const SockAddrIn,
        addrlen: u32,
    ) -> isize;
    fn recvfrom(
        fd: i32,
        buf: *mut c_void,
        len: usize,
        flags: i32,
        src_addr: *mut c_void,
        addrlen: *mut u32,
    ) -> isize;
    fn close(fd: i32) -> i32;
}

pub(super) fn probe_linux_raw_socket_ready() -> Result<(), String> {
    let fd = unsafe { socket(AF_INET, SOCK_RAW, IPPROTO_TCP) };
    if fd < 0 {
        return Err(format!(
            "创建 Linux SOCK_RAW 失败（需 CAP_NET_RAW）：{}",
            io::Error::last_os_error()
        ));
    }
    unsafe {
        let _ = close(fd);
    }
    Ok(())
}

pub(super) struct LinuxRawSocketTransport {
    fd: RawFd,
    local_ip: Ipv4Addr,
    remote: SocketAddrV4,
}

impl Drop for LinuxRawSocketTransport {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                let _ = close(self.fd);
            }
            self.fd = -1;
        }
    }
}

impl LinuxRawSocketTransport {
    pub(super) fn open(remote: SocketAddrV4, _local_port: u16) -> io::Result<Self> {
        let local_ip = if remote.ip().is_loopback() {
            Ipv4Addr::LOCALHOST
        } else {
            let probe = std::net::UdpSocket::bind("0.0.0.0:0")?;
            probe.connect(remote)?;
            match probe.local_addr()? {
                SocketAddr::V4(v4) => *v4.ip(),
                SocketAddr::V6(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "无法解析 IPv4 本地出站地址",
                    ));
                }
            }
        };

        let fd = unsafe { socket(AF_INET, SOCK_RAW, IPPROTO_TCP) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let one: i32 = 1;
        let rc = unsafe {
            setsockopt(
                fd,
                IPPROTO_IP,
                IP_HDRINCL,
                (&one as *const i32).cast::<c_void>(),
                size_of::<i32>() as u32,
            )
        };
        if rc != 0 {
            let err = io::Error::last_os_error();
            unsafe {
                let _ = close(fd);
            }
            return Err(err);
        }
        let tv = TimeVal {
            tv_sec: 0,
            tv_usec: 10_000,
        };
        unsafe {
            let _ = setsockopt(
                fd,
                SOL_SOCKET,
                SO_RCVTIMEO,
                (&tv as *const TimeVal).cast::<c_void>(),
                size_of::<TimeVal>() as u32,
            );
        }
        Ok(Self {
            fd,
            local_ip,
            remote,
        })
    }
}

impl RawIpv4Transport for LinuxRawSocketTransport {
    fn carrier_kind(&self) -> FakeTcpCarrierKind {
        FakeTcpCarrierKind::RawSocket
    }

    fn local_ip(&self) -> Ipv4Addr {
        self.local_ip
    }

    fn send_ipv4(&mut self, packet: &[u8]) -> io::Result<()> {
        let dst = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: 0,
            sin_addr: u32::from_ne_bytes(self.remote.ip().octets()),
            sin_zero: [0; 8],
        };
        let sent = unsafe {
            sendto(
                self.fd,
                packet.as_ptr().cast::<c_void>(),
                packet.len(),
                0,
                &dst,
                size_of::<SockAddrIn>() as u32,
            )
        };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn recv_ipv4(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + timeout;
        let mut buf = vec![0u8; 4096];
        loop {
            let n = unsafe {
                recvfrom(
                    self.fd,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if n > 0 {
                buf.truncate(n as usize);
                return Ok(Some(buf));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
}
