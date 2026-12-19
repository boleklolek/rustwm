//! Implementación de `wl_shm`, `wl_shm_pool` y `wl_buffer` usando `mmap` de `libc`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::ptr;

use crate::wire::WaylandMessage;

pub const WL_SHM_FORMAT_EVENT: u16 = 0;
pub const WL_SHM_FORMAT_ARGB8888: u32 = 0;
pub const WL_SHM_FORMAT_XRGB8888: u32 = 1;

pub const WL_SHM_CREATE_POOL_OPCODE: u16 = 0;

pub const WL_SHM_POOL_CREATE_BUFFER_OPCODE: u16 = 0;
pub const WL_SHM_POOL_DESTROY_OPCODE: u16 = 1;
pub const WL_SHM_POOL_RESIZE_OPCODE: u16 = 2;

pub const WL_BUFFER_DESTROY_OPCODE: u16 = 0;
pub const WL_BUFFER_RELEASE_EVENT: u16 = 0;

const PROT_READ: i32 = 0x1;
const PROT_WRITE: i32 = 0x2;
const MAP_SHARED: i32 = 0x1;
const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

/// Pool de memoria compartida mapeada en modo solo lectura (`PROT_READ | MAP_SHARED`).
#[derive(Debug)]
pub struct ShmPool {
    fd: OwnedFd,
    ptr: *mut u8,
    size: usize,
    writable: bool,
}

impl ShmPool {
    /// Mapea `size` bytes del descriptor `fd` (lectura/escritura si el FD lo permite).
    pub fn from_fd(fd: OwnedFd, size: usize) -> io::Result<Self> {
        if size == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "el tamaño de wl_shm_pool debe ser mayor a 0",
            ));
        }

        // SAFETY: `fd` es un descriptor válido propiedad de `OwnedFd` y `size > 0`.
        let (mapped, writable) = unsafe {
            let rw = mmap(
                ptr::null_mut(),
                size,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd.as_raw_fd(),
                0,
            );
            if rw != MAP_FAILED {
                (rw, true)
            } else {
                (
                    mmap(ptr::null_mut(), size, PROT_READ, MAP_SHARED, fd.as_raw_fd(), 0),
                    false,
                )
            }
        };
        if mapped == MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            fd,
            ptr: mapped.cast::<u8>(),
            size,
            writable,
        })
    }

    /// Re-mapea el pool a un nuevo tamaño (solo si crece o cambia).
    pub fn resize(&mut self, new_size: usize) -> io::Result<()> {
        if new_size == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "el nuevo tamaño de wl_shm_pool debe ser mayor a 0",
            ));
        }

        // SAFETY: `self.fd` sigue abierto y `new_size > 0`.
        let prot = if self.writable {
            PROT_READ | PROT_WRITE
        } else {
            PROT_READ
        };
        let new_mapped = unsafe {
            mmap(
                ptr::null_mut(),
                new_size,
                prot,
                MAP_SHARED,
                self.fd.as_raw_fd(),
                0,
            )
        };
        if new_mapped == MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `self.ptr` y `self.size` provienen de una llamada exitosa a `mmap`.
        unsafe {
            munmap(self.ptr.cast::<c_void>(), self.size);
        }

        self.ptr = new_mapped.cast::<u8>();
        self.size = new_size;
        Ok(())
    }

    /// Retorna una vista inmutable de los bytes mapeados.
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` apunta a `self.size` bytes mapeados con `PROT_READ` hasta `Drop`.
        unsafe { std::slice::from_raw_parts(self.ptr, self.size) }
    }

    /// Retorna una vista mutable de los bytes mapeados si el pool es escribible.
    pub fn as_mut_slice(&mut self) -> Option<&mut [u8]> {
        if !self.writable {
            return None;
        }
        // SAFETY: `self.ptr` apunta a `self.size` bytes mapeados con `PROT_READ | PROT_WRITE`.
        Some(unsafe { std::slice::from_raw_parts_mut(self.ptr, self.size) })
    }

    pub fn size(&self) -> usize {
        self.size
    }
}

impl Drop for ShmPool {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.size > 0 {
            // SAFETY: `self.ptr` y `self.size` provienen de un `mmap` exitoso.
            unsafe {
                munmap(self.ptr.cast::<c_void>(), self.size);
            }
        }
    }
}

/// Metadatos de un `wl_buffer` respaldado por un `ShmPool`.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ShmBuffer {
    pub pool_id: u32,
    pool_uid: u64,
    pub offset: usize,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub generation: u64,
}

impl ShmBuffer {
    /// Lee la región de píxeles correspondiente desde `pool`.
    pub fn pixels<'a>(&self, pool: &'a ShmPool) -> Option<&'a [u8]> {
        let byte_len = (self.stride as usize).checked_mul(self.height as usize)?;
        let end = self.offset.checked_add(byte_len)?;
        pool.as_slice().get(self.offset..end)
    }
}

/// Almacén de pools y buffers SHM de un cliente Wayland.
#[derive(Debug, Default)]
pub struct ShmState {
    pub pools: HashMap<u32, u64>,
    pool_storage: HashMap<u64, ShmPool>,
    next_pool_uid: u64,
    pub buffers: HashMap<u32, ShmBuffer>,
}

impl ShmState {
    pub fn create_pool(&mut self, pool_id: u32, fd: OwnedFd, size: i32) -> io::Result<()> {
        if size <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tamaño de pool inválido",
            ));
        }
        let pool = ShmPool::from_fd(fd, size as usize)?;
        let uid = self.next_pool_uid;
        self.next_pool_uid += 1;
        self.pool_storage.insert(uid, pool);
        self.pools.insert(pool_id, uid);
        Ok(())
    }

    pub fn create_buffer(
        &mut self,
        pool_id: u32,
        buffer_id: u32,
        offset: i32,
        width: i32,
        height: i32,
        stride: i32,
        format: u32,
    ) -> io::Result<()> {
        if offset < 0 || width <= 0 || height <= 0 || stride < width * 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "dimensiones o stride de wl_buffer inválidos",
            ));
        }

        let &pool_uid = self.pools.get(&pool_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "wl_shm_pool inexistente")
        })?;
        let pool = self.pool_storage.get(&pool_uid).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "wl_shm_pool inexistente")
        })?;

        let required = (offset as usize)
            .checked_add((stride as usize).checked_mul(height as usize).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "overflow en tamaño de buffer")
            })?)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "overflow en offset de buffer")
            })?;

        if required > pool.size() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "wl_buffer excede el tamaño del wl_shm_pool",
            ));
        }

        self.buffers.insert(
            buffer_id,
            ShmBuffer {
                pool_id,
                pool_uid,
                offset: offset as usize,
                width: width as u32,
                height: height as u32,
                stride: stride as u32,
                format,
                generation: 1,
            },
        );
        Ok(())
    }

    pub fn mark_committed(&mut self, buffer_id: u32) {
        if let Some(buf) = self.buffers.get_mut(&buffer_id) {
            buf.generation = buf.generation.wrapping_add(1);
        }
    }

    pub fn resize_pool(&mut self, pool_id: u32, new_size: i32) -> io::Result<()> {
        if new_size <= 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "nuevo tamaño de pool inválido",
            ));
        }
        let &pool_uid = self.pools.get(&pool_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "wl_shm_pool inexistente")
        })?;
        let pool = self.pool_storage.get_mut(&pool_uid).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "wl_shm_pool inexistente")
        })?;
        pool.resize(new_size as usize)
    }

    fn cleanup_pool_if_unused(&mut self, pool_uid: u64) {
        let still_named = self.pools.values().any(|&uid| uid == pool_uid);
        let still_referenced = self.buffers.values().any(|b| b.pool_uid == pool_uid);
        if !still_named && !still_referenced {
            self.pool_storage.remove(&pool_uid);
        }
    }

    pub fn destroy_pool(&mut self, pool_id: u32) {
        if let Some(pool_uid) = self.pools.remove(&pool_id) {
            self.cleanup_pool_if_unused(pool_uid);
        }
    }

    pub fn destroy_buffer(&mut self, buffer_id: u32) {
        if let Some(buf) = self.buffers.remove(&buffer_id) {
            self.cleanup_pool_if_unused(buf.pool_uid);
        }
    }

    /// Obtiene los bytes de un buffer si tanto el buffer como su pool existen.
    #[allow(dead_code)]
    pub fn buffer_pixels(&self, buffer_id: u32) -> Option<(&ShmBuffer, &[u8])> {
        let buf = self.buffers.get(&buffer_id)?;
        let pool = self.pool_storage.get(&buf.pool_uid)?;
        let pixels = buf.pixels(pool)?;
        Some((buf, pixels))
    }

    /// Devuelve copia de metadatos y slice mutable del buffer SHM (para `screencopy`).
    pub fn buffer_pixels_mut(&mut self, buffer_id: u32) -> Option<(ShmBuffer, &mut [u8])> {
        let buf = self.buffers.get(&buffer_id)?.clone();
        let byte_len = (buf.stride as usize).checked_mul(buf.height as usize)?;
        let end = buf.offset.checked_add(byte_len)?;
        let pool = self.pool_storage.get_mut(&buf.pool_uid)?;
        let slice = pool.as_mut_slice()?.get_mut(buf.offset..end)?;
        Some((buf, slice))
    }
}

/// Serializa el evento `wl_shm::format`.
pub fn serialize_shm_format(shm_id: u32, format: u32) -> Vec<u8> {
    WaylandMessage::serialize(shm_id, WL_SHM_FORMAT_EVENT, &format.to_ne_bytes())
}

/// Serializa el evento `wl_buffer::release`.
#[allow(dead_code)]
pub fn serialize_buffer_release(buffer_id: u32) -> Vec<u8> {
    WaylandMessage::serialize(buffer_id, WL_BUFFER_RELEASE_EVENT, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;

    fn create_temp_shm_file(name: &str, data: &[u8]) -> (OwnedFd, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "rustwm_wayland_test_{}_{}.bin",
            std::process::id(),
            name
        ));
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)
            .expect("abrir archivo temporal");
        file.write_all(data).expect("escribir datos");
        file.flush().expect("flush");
        (OwnedFd::from(file), path)
    }

    #[test]
    fn shm_pool_mmap_and_create_buffer() {
        // 2x2 píxeles ARGB8888 (4 bytes * 4 píxeles = 16 bytes)
        let pixels: [u8; 16] = [
            0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66, 0xFF,
            0x77, 0x88, 0x99, 0xFF, 0xAA, 0xBB, 0xCC, 0xFF,
        ];
        let (fd, path) = create_temp_shm_file("pool_buffer", &pixels);

        let mut state = ShmState::default();
        state.create_pool(10, fd, 16).expect("create_pool");
        state
            .create_buffer(10, 11, 0, 2, 2, 8, WL_SHM_FORMAT_ARGB8888)
            .expect("create_buffer");

        let (buf, mapped_pixels) = state.buffer_pixels(11).expect("buffer_pixels");
        assert_eq!(buf.width, 2);
        assert_eq!(buf.height, 2);
        assert_eq!(buf.stride, 8);
        assert_eq!(mapped_pixels, &pixels);

        state.destroy_buffer(11);
        state.destroy_pool(10);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn buffer_remains_valid_after_pool_destroy() {
        let pixels: [u8; 16] = [0xAA; 16];
        let (fd, path) = create_temp_shm_file("pool_destroy_keep_buf", &pixels);

        let mut state = ShmState::default();
        state.create_pool(10, fd, 16).expect("create_pool");
        state
            .create_buffer(10, 11, 0, 2, 2, 8, WL_SHM_FORMAT_ARGB8888)
            .expect("create_buffer");

        // Destruir el pool antes de leer el buffer (comportamiento estándar de Wayland)
        state.destroy_pool(10);

        let (buf, mapped_pixels) = state.buffer_pixels(11).expect("buffer sigue válido");
        assert_eq!(buf.width, 2);
        assert_eq!(mapped_pixels, &pixels);

        state.destroy_buffer(11);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn shm_pool_rejects_out_of_bounds_buffer() {
        let (fd, path) = create_temp_shm_file("oob", &[0u8; 8]);
        let mut state = ShmState::default();
        state.create_pool(10, fd, 8).expect("create_pool");

        let err = state
            .create_buffer(10, 11, 0, 2, 2, 8, WL_SHM_FORMAT_XRGB8888)
            .expect_err("debe rechazar buffer mayor al pool");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let _ = std::fs::remove_file(path);
    }
}
