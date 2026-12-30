use crate::{backing::Backing, CoreError};
use std::sync::Arc;
pub(crate) const HANDLE_CAPACITY: usize = 4096;
pub(crate) enum Entry { Scope(u64), Buffer(Arc<Backing>), Lease(Arc<Backing>, usize, usize) }
pub(crate) struct Slot { generation: u32, entry: Option<Entry> }
pub(crate) struct Handles { slots: Vec<Slot> }
impl Handles {
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(HANDLE_CAPACITY);
        slots.resize_with(HANDLE_CAPACITY, || Slot { generation: 0, entry: None });
        Self { slots }
    }
    pub fn vacant(&self) -> Result<usize, CoreError> {
        self.slots.iter().position(|s| s.entry.is_none() && s.generation < 0x7fff_ffff)
            .ok_or(CoreError::LedgerFull)
    }
    pub fn insert_at(&mut self, index: usize, entry: Entry) -> u64 {
        let slot = &mut self.slots[index];
        slot.generation += 1;
        slot.entry = Some(entry);
        (u64::from(slot.generation) << 32) | (index as u64 + 1)
    }
    fn index(&self, id: u64) -> Result<usize, CoreError> {
        let low = (id & 0xffff_ffff) as usize;
        if low == 0 || low > self.slots.len() { return Err(CoreError::InvalidHandle); }
        let slot = &self.slots[low - 1];
        if u64::from(slot.generation) != id >> 32 || slot.entry.is_none() {
            Err(CoreError::InvalidHandle)
        } else { Ok(low - 1) }
    }
    pub fn get(&self, id: u64) -> Result<&Entry, CoreError> {
        self.slots[self.index(id)?].entry.as_ref().ok_or(CoreError::InvalidHandle)
    }
    pub fn remove(&mut self, id: u64) -> Result<Entry, CoreError> {
        let index = self.index(id)?;
        self.slots[index].entry.take().ok_or(CoreError::InvalidHandle)
    }
    pub fn is_live(&self, id: u64) -> bool { self.index(id).is_ok() }
    pub fn lease(&self, id: u64) -> Result<(Arc<Backing>, usize, usize), CoreError> {
        match self.get(id)? {
            Entry::Lease(b, off, len) => Ok((Arc::clone(b), *off, *len)),
            _ => Err(CoreError::InvalidHandle),
        }
    }
    pub fn buffer(&self, id: u64) -> Result<Arc<Backing>, CoreError> {
        match self.get(id)? { Entry::Buffer(b) => Ok(Arc::clone(b)), _ => Err(CoreError::InvalidHandle) }
    }
}
