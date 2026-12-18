//! Serialización del protocolo wire de Wayland y paso de descriptores (`SCM_RIGHTS`).
//!
//! Implementado únicamente con `std` y FFI directo a `libc` del sistema.

use std::ffi::c_void;
use std::io;
use std::mem::{align_of, size_of};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::ptr;

const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const MSG_NOSIGNAL: i32 = 0x4000;
const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;

#[repr(C)]
struct IoVec {
    iov_base: *mut c_void,
    iov_len: usize,
}

#[repr(C)]
struct MsgHdr {
    msg_name: *mut c_void,
    msg_namelen: u32,
    msg_iov: *mut IoVec,
    msg_iovlen: usize,
    msg_control: *mut c_void,
    msg_controllen: usize,
    msg_flags: i32,
}

#[repr(C)]
struct CMsgHdr {
    cmsg_len: usize,
    cmsg_level: i32,
    cmsg_type: i32,
}

unsafe extern "C" {
    fn sendmsg(sockfd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn recvmsg(sockfd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
}

const fn cmsg_align(len: usize) -> usize {
    let align = size_of::<usize>();
    (len + align - 1) & !(align - 1)
}

const fn cmsg_len(data_len: usize) -> usize {
    cmsg_align(size_of::<CMsgHdr>()) + data_len
}

const fn cmsg_space(data_len: usize) -> usize {
    cmsg_align(size_of::<CMsgHdr>()) + cmsg_align(data_len)
}

/// Mensaje del protocolo wire de Wayland (zero-copy sobre el buffer de lectura).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaylandMessage<'a> {
    pub object_id: u32,
    pub opcode: u16,
    pub size: usize,
    pub payload: &'a [u8],
}

impl<'a> WaylandMessage<'a> {
    /// Intenta parsear un mensaje completo desde el inicio de `buffer` sin asignar en heap.
    pub fn parse(buffer: &'a [u8]) -> Option<Self> {
        if buffer.len() < 8 {
            return None;
        }

        let object_id = u32::from_ne_bytes(buffer[0..4].try_into().ok()?);
        let opcode = u16::from_ne_bytes(buffer[4..6].try_into().ok()?);
        let size = u16::from_ne_bytes(buffer[6..8].try_into().ok()?) as usize;

        if buffer.len() < size || size < 8 {
            return None;
        }

        Some(Self {
            object_id,
            opcode,
            size,
            payload: &buffer[8..size],
        })
    }

    /// Serializa un mensaje Wayland listo para enviarse por el socket.
    pub fn serialize(object_id: u32, opcode: u16, payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()) as u16;
        let mut msg = Vec::with_capacity(size as usize);

        msg.extend_from_slice(&object_id.to_ne_bytes());
        msg.extend_from_slice(&opcode.to_ne_bytes());
        msg.extend_from_slice(&size.to_ne_bytes());
        msg.extend_from_slice(payload);

        msg
    }
}

/// Codifica una cadena en formato Wayland: longitud u32 (incluyendo `\0`) + bytes + padding a 4 bytes.
pub fn encode_wl_string(s: &str) -> Vec<u8> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);

    let length = bytes.len() as u32;
    let mut encoded = length.to_ne_bytes().to_vec();
    encoded.extend_from_slice(&bytes);

    while encoded.len() % 4 != 0 {
        encoded.push(0);
    }

    encoded
}

/// Decodifica una cadena Wayland desde `buf` y retorna `(cadena, bytes_consumidos)`.
pub fn decode_wl_string(buf: &[u8]) -> Option<(String, usize)> {
    if buf.len() < 4 {
        return None;
    }

    let len = u32::from_ne_bytes(buf[0..4].try_into().ok()?) as usize;
    if len == 0 {
        return Some((String::new(), 4));
    }

    let padded = (len + 3) & !3;
    let total = 4usize.checked_add(padded)?;
    if buf.len() < total {
        return None;
    }

    let str_bytes = &buf[4..4 + len];
    let without_nul = str_bytes.strip_suffix(&[0]).unwrap_or(str_bytes);
    let s = String::from_utf8(without_nul.to_vec()).ok()?;

    Some((s, total))
}

/// Envía bytes y opcionalmente descriptores de archivo (`SCM_RIGHTS`) sobre un `UnixStream`.
pub fn send_msg(stream: &UnixStream, data: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
    if data.is_empty() && fds.is_empty() {
        return Ok(0);
    }

    let mut iov = IoVec {
        iov_base: data.as_ptr() as *mut c_void,
        iov_len: data.len(),
    };

    let mut stack_ctrl = [0usize; 16];
    let mut heap_ctrl = Vec::new();
    let fds_byte_len = fds.len() * size_of::<RawFd>();
    let needed_space = if fds.is_empty() {
        0
    } else {
        cmsg_space(fds_byte_len)
    };

    let (msg_control, msg_controllen) = if fds.is_empty() {
        (ptr::null_mut(), 0)
    } else {
        let mut stack_fds = [0 as RawFd; 16];
        let mut heap_fds = Vec::new();
        let raw_fds: &[RawFd] = if fds.len() <= stack_fds.len() {
            for (dst, fd) in stack_fds.iter_mut().zip(fds.iter()) {
                *dst = fd.as_raw_fd();
            }
            &stack_fds[..fds.len()]
        } else {
            heap_fds.extend(fds.iter().map(|fd| fd.as_raw_fd()));
            &heap_fds
        };

        let needed_words = needed_space.div_ceil(size_of::<usize>());
        let ctrl_ptr = if needed_words <= stack_ctrl.len() {
            stack_ctrl.as_mut_ptr() as *mut u8
        } else {
            heap_ctrl.resize(needed_words, 0usize);
            heap_ctrl.as_mut_ptr() as *mut u8
        };

        let hdr = CMsgHdr {
            cmsg_len: cmsg_len(fds_byte_len),
            cmsg_level: SOL_SOCKET,
            cmsg_type: SCM_RIGHTS,
        };
        // SAFETY: `ctrl_ptr` está alineado a `usize` (>= `align_of::<CMsgHdr>()`) y tiene capacidad `needed_space`.
        unsafe {
            ptr::write(ctrl_ptr.cast::<CMsgHdr>(), hdr);
            let data_ptr = ctrl_ptr.add(cmsg_align(size_of::<CMsgHdr>()));
            ptr::copy_nonoverlapping(
                raw_fds.as_ptr().cast::<u8>(),
                data_ptr,
                fds_byte_len,
            );
        }
        (ctrl_ptr.cast::<c_void>(), needed_space)
    };

    let msg = MsgHdr {
        msg_name: ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control,
        msg_controllen,
        msg_flags: 0,
    };

    loop {
        // SAFETY: `stream` es un descriptor válido y `msg` apunta a buffers válidos durante la llamada.
        let n = unsafe { sendmsg(stream.as_raw_fd(), &msg, MSG_NOSIGNAL) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// Recibe bytes y descriptores de archivo (`SCM_RIGHTS`) envueltos en `OwnedFd`.
pub fn recv_msg(stream: &UnixStream, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = IoVec {
        iov_base: buf.as_mut_ptr().cast::<c_void>(),
        iov_len: buf.len(),
    };

    // Espacio alineado a `usize` para hasta ~60 FDs en datos auxiliares.
    let mut control_words = [0usize; 32];
    let control_capacity = size_of_val(&control_words);

    let mut msg = MsgHdr {
        msg_name: ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control_words.as_mut_ptr().cast::<c_void>(),
        msg_controllen: control_capacity,
        msg_flags: 0,
    };

    let bytes_read = loop {
        msg.msg_controllen = control_capacity;
        // SAFETY: `stream` es un descriptor válido y `msg` apunta a buffers mutables válidos.
        let n = unsafe { recvmsg(stream.as_raw_fd(), &mut msg, MSG_CMSG_CLOEXEC) };
        if n >= 0 {
            break n as usize;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    };

    let mut fds = Vec::new();
    let ctrl_len = msg.msg_controllen.min(control_capacity);
    let ctrl_base = control_words.as_ptr().cast::<u8>();
    let mut offset = 0usize;
    let hdr_align_size = cmsg_align(size_of::<CMsgHdr>());

    while offset + size_of::<CMsgHdr>() <= ctrl_len {
        // SAFETY: `offset` se avanza con `cmsg_align`, manteniendo alineación para `CMsgHdr`.
        let hdr = unsafe {
            debug_assert!((ctrl_base.add(offset) as usize).is_multiple_of(align_of::<CMsgHdr>()));
            ptr::read(ctrl_base.add(offset).cast::<CMsgHdr>())
        };

        if hdr.cmsg_len < size_of::<CMsgHdr>() || offset + hdr.cmsg_len > ctrl_len {
            break;
        }

        if hdr.cmsg_level == SOL_SOCKET && hdr.cmsg_type == SCM_RIGHTS && hdr.cmsg_len >= hdr_align_size {
            let payload_len = hdr.cmsg_len - hdr_align_size;
            let fd_count = payload_len / size_of::<RawFd>();
            let data_ptr = unsafe { ctrl_base.add(offset + hdr_align_size) };

            for i in 0..fd_count {
                // SAFETY: `i * size_of::<RawFd>()` está dentro de `payload_len` y contiene un FD recién recibido.
                let raw_fd = unsafe {
                    ptr::read_unaligned(data_ptr.add(i * size_of::<RawFd>()).cast::<RawFd>())
                };
                if raw_fd >= 0 {
                    fds.push(unsafe { OwnedFd::from_raw_fd(raw_fd) });
                }
            }
        }

        let step = cmsg_align(hdr.cmsg_len);
        if step == 0 {
            break;
        }
        offset += step;
    }

    Ok((bytes_read, fds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::AsFd;

    #[test]
    fn roundtrip_wayland_message() {
        let payload = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let bytes = WaylandMessage::serialize(42, 3, &payload);
        let parsed = WaylandMessage::parse(&bytes).expect("debe parsear el mensaje");

        assert_eq!(parsed.object_id, 42);
        assert_eq!(parsed.opcode, 3);
        assert_eq!(parsed.size, 16);
        assert_eq!(parsed.payload, payload);
    }

    #[test]
    fn encode_and_decode_wl_string_padding() {
        let encoded = encode_wl_string("wl_shm");
        // "wl_shm\0" = 7 bytes -> padded a 8 bytes + 4 bytes longitud = 12 bytes
        assert_eq!(encoded.len(), 12);

        let (decoded, consumed) = decode_wl_string(&encoded).expect("debe decodificar string");
        assert_eq!(decoded, "wl_shm");
        assert_eq!(consumed, 12);
    }

    #[test]
    fn pass_fd_via_scm_rights() {
        let (sock_a, sock_b) = UnixStream::pair().expect("UnixStream::pair");
        let (pipe_read, mut pipe_write) = io::pipe().expect("io::pipe");

        pipe_write.write_all(b"rustwm-wayland").expect("escribir en pipe");
        drop(pipe_write);

        let msg = WaylandMessage::serialize(2, 0, &[0xAA, 0xBB, 0xCC, 0xDD]);
        let sent = send_msg(&sock_a, &msg, &[pipe_read.as_fd()]).expect("send_msg");
        assert_eq!(sent, msg.len());
        drop(pipe_read);

        let mut buf = [0u8; 256];
        let (n, fds) = recv_msg(&sock_b, &mut buf).expect("recv_msg");
        assert_eq!(n, msg.len());
        assert_eq!(fds.len(), 1);

        let parsed = WaylandMessage::parse(&buf[..n]).expect("parsear mensaje recibido");
        assert_eq!(parsed.object_id, 2);
        assert_eq!(parsed.payload, [0xAA, 0xBB, 0xCC, 0xDD]);

        let mut received_file = std::fs::File::from(fds.into_iter().next().unwrap());
        let mut content = String::new();
        received_file.read_to_string(&mut content).expect("leer desde OwnedFd recibido");
        assert_eq!(content, "rustwm-wayland");
    }
}
