use crate::{ledger, CoreError};
use std::{fs::File, os::fd::AsRawFd, os::unix::fs::FileExt, ptr::NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub(crate) struct Bytes {
    pub data: Option<Storage>, pub count: usize, pub sealed: bool,
}

pub(crate) enum Storage {
    Memory(Vec<u8>),
    Disk(MappedFile),
}

impl Storage {
    pub(crate) fn bytes(&self, count: usize) -> &[u8] {
        match self {
            Self::Memory(data) => &data[..count],
            Self::Disk(data) => unsafe { std::slice::from_raw_parts(data.address.as_ptr(), count) },
        }
    }

    pub(crate) fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<(), CoreError> {
        match self {
            Self::Memory(data) => {
                data.truncate(offset);
                data.extend_from_slice(bytes);
                Ok(())
            }
            Self::Disk(data) => data.file.write_all_at(bytes, offset as u64).map_err(|_| CoreError::Budget),
        }
    }
}

pub(crate) struct MappedFile {
    file: File,
    address: NonNull<u8>,
    len: usize,
}

// The read-only mapping is owned by this value. Backing locks serialize writes
// before sealing, and sealed buffers stay alive for every native lease.
unsafe impl Send for MappedFile {}

impl MappedFile {
    fn allocate(len: usize) -> Result<Self, CoreError> {
        let file = tempfile::tempfile().map_err(|_| CoreError::Budget)?;
        file.set_len(len as u64).map_err(|_| CoreError::Budget)?;
        let mapping = unsafe {
            libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, file.as_raw_fd(), 0)
        };
        if mapping == libc::MAP_FAILED { return Err(CoreError::Budget); }
        let address = NonNull::new(mapping.cast()).ok_or(CoreError::Budget)?;
        Ok(Self { file, address, len })
    }
}

impl Drop for MappedFile {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.address.as_ptr().cast(), self.len); }
    }
}
pub(crate) struct Backing {
    pub owner: u64, pub capacity: u64, pub bytes: Mutex<Bytes>, pub charged: AtomicBool,
}
impl Backing {
    pub(crate) fn sealed(owner: u64, data: Box<[u8]>, disk: bool) -> Result<Self, CoreError> {
        let count = data.len();
        let storage = if disk {
            let mut storage = Storage::Disk(MappedFile::allocate(count)?);
            storage.write(0, &data)?;
            storage
        } else {
            Storage::Memory(data.into_vec())
        };
        Ok(Self { owner, capacity: count as u64, charged: AtomicBool::new(false),
            bytes: Mutex::new(Bytes { data: Some(storage), count, sealed: true }) })
    }

    pub fn allocate(owner: u64, capacity: u64, disk: bool) -> Result<Self, CoreError> {
        let count = usize::try_from(capacity).map_err(|_| CoreError::Overflow)?;
        let data = if disk {
            Storage::Disk(MappedFile::allocate(count)?)
        } else {
            let mut data = Vec::new();
            data.try_reserve_exact(count).map_err(|_| CoreError::Allocation)?;
            Storage::Memory(data)
        };
        // Reserve once under the existing credit. Only the appended prefix is initialized.
        // No growth or pointer movement is allowed once a sealed lease is visible.
        Ok(Self { owner, capacity, charged: AtomicBool::new(false),
            bytes: Mutex::new(Bytes { data: Some(data), count: 0, sealed: false }) })
    }
}
impl Drop for Backing {
    fn drop(&mut self) {
        let bytes = match self.bytes.get_mut() { Ok(b) => b, Err(e) => e.into_inner() };
        drop(bytes.data.take()); // Actual deallocation precedes returning either budget credit.
        if !self.charged.load(Ordering::Acquire) { return; }
        if let Ok(mut ledger) = ledger::lock(true) {
            ledger.bytes -= self.capacity;
            ledger.destroyed += 1;
            if let Ok(index) = ledger.index(self.owner) {
                let scope = ledger.scope_mut(index);
                scope.bytes -= self.capacity;
                scope.backings -= 1;
                scope.destroyed += 1;
            }
            ledger.reap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_backing_preserves_written_bytes_and_reuses_unpublished_offsets() {
        let backing = Backing::allocate(1, 4096, true).unwrap();
        let mut bytes = backing.bytes.lock().unwrap();
        let data = bytes.data.as_mut().unwrap();
        assert!(matches!(data, Storage::Disk(_)));
        data.write(0, b"audio").unwrap();
        data.write(5, b"draft").unwrap();
        data.write(5, b"clip").unwrap();
        assert_eq!(data.bytes(9), b"audioclip");
    }

    #[test]
    fn delayed_cache_can_reserve_selected_limits_without_allocating_them() {
        use crate::{clock_now_ns, resource, tests::v1_scope, CoreError};
        v1_scope::idle();
        for (index, mib) in [500, 1_024, 2_048].into_iter().enumerate() {
            let mut limits = v1_scope::limits();
            limits.storage_bytes = mib * 1024 * 1024;
            limits.resource_bytes = 128 * 1024 * 1024;
            let f = v1_scope::Fixture::media_session(780 + index as u64, limits);
            let scope = f.scope.resource_scope_handle();
            assert_eq!(f.scope.snapshot().allocated_bytes, 0);
            assert_eq!(resource::create(scope, 129 * 1024 * 1024, clock_now_ns()), Err(CoreError::Budget));
            let handle = resource::create(scope, 4_096, clock_now_ns()).unwrap();
            assert_eq!(f.scope.snapshot().allocated_bytes, 4_096);
            resource::release(handle, false, None).unwrap();
            f.finish();
        }
    }
}
