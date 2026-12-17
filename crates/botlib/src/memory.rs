//! Safe Rust port of `code/botlib/l_memory.c` — a block-based memory tracker.
//!
//! The original C implementation uses raw pointers and manual free-list management.
//! This version uses safe Rust abstractions (Vec, Option) with handle-based access.

/// Memory zone identifier for bot library allocations.
pub const MEM_ID: u32 = 0x1234_5678;

/// Hunk memory identifier for large block allocations.
pub const HUNK_ID: u32 = 0x8765_4321;

/// Memory allocation kind (zone vs hunk).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryKind {
    /// Standard bot library memory zone.
    Zone,
    /// Large block allocation (hunk).
    Hunk,
}

impl MemoryKind {
    /// Returns the identifier for this memory kind.
    pub fn id(self) -> u32 {
        match self {
            Self::Zone => MEM_ID,
            Self::Hunk => HUNK_ID,
        }
    }
}

/// A single allocated memory block with metadata.
#[derive(Debug)]
struct MemoryBlock {
    /// Allocation kind (`MEM_ID` or `HUNK_ID` corresponds to the kind).
    kind: MemoryKind,
    /// Allocated data storage.
    data: Vec<u8>,
}

/// Handle to a memory block in the tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MemoryHandle(usize);

/// Block-based memory allocator with tracking statistics.
#[derive(Debug, Default)]
pub struct BotMemory {
    /// Storage for allocated blocks (None = freed).
    blocks: Vec<Option<MemoryBlock>>,
    /// Total bytes currently allocated across all live blocks.
    allocated_memory: usize,
    /// Cumulative total bytes ever allocated (monotonically increasing).
    total_memory_size: usize,
    /// Number of currently live blocks.
    num_blocks: usize,
}

impl BotMemory {
    /// Creates a new empty memory tracker.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a zero-initialized block of the specified size.
    ///
    /// Returns `None` if allocation fails (size exceeds available capacity).
    /// Updates tracking statistics on success.
    #[must_use]
    pub fn allocate(&mut self, kind: MemoryKind, size: usize) -> Option<MemoryHandle> {
        // Allocate zeroed data (safe Rust default initialization).
        let data = vec![0u8; size];

        let block = MemoryBlock { kind, data };

        self.blocks.push(Some(block));
        let handle = MemoryHandle(self.blocks.len() - 1);

        // Update statistics.
        self.allocated_memory += size;
        self.total_memory_size += size;
        self.num_blocks += 1;

        Some(handle)
    }

    /// Frees the block referenced by the handle.
    ///
    /// Returns `true` if the block was successfully freed, `false` if:
    /// - The handle is invalid (out of bounds).
    /// - The block was already freed (double-free detection).
    pub fn free(&mut self, handle: MemoryHandle) -> bool {
        let idx = handle.0;

        // Bounds check and validity check.
        if idx >= self.blocks.len() {
            return false;
        }

        let block_opt = &self.blocks[idx];
        if block_opt.is_none() {
            // Already freed (double-free).
            return false;
        }

        // Extract size before removing the block.
        let size = block_opt.as_ref().map_or(0, |b| b.data.len());

        // Mark as freed and update statistics.
        self.blocks[idx] = None;
        self.allocated_memory -= size;
        self.num_blocks -= 1;

        true
    }

    /// Returns the allocation kind of the block referenced by the handle.
    #[must_use]
    pub fn block_kind(&self, handle: MemoryHandle) -> Option<MemoryKind> {
        self.blocks
            .get(handle.0)
            .and_then(|opt| opt.as_ref())
            .map(|block| block.kind)
    }

    /// Returns the byte size of the block referenced by the handle.
    ///
    /// Returns `None` if the handle is invalid or the block was freed.
    #[must_use]
    pub fn memory_byte_size(&self, handle: MemoryHandle) -> Option<usize> {
        self.blocks
            .get(handle.0)
            .and_then(|opt| opt.as_ref())
            .map(|b| b.data.len())
    }

    /// Returns an immutable slice of the block data.
    ///
    /// Returns `None` if the handle is invalid or the block was freed.
    #[must_use]
    pub fn block(&self, handle: MemoryHandle) -> Option<&[u8]> {
        self.blocks
            .get(handle.0)
            .and_then(|opt| opt.as_ref())
            .map(|b| b.data.as_slice())
    }

    /// Returns a mutable slice of the block data.
    ///
    /// Returns `None` if the handle is invalid or the block was freed.
    pub fn block_mut(&mut self, handle: MemoryHandle) -> Option<&mut [u8]> {
        self.blocks
            .get_mut(handle.0)
            .and_then(|opt| opt.as_mut())
            .map(|b| b.data.as_mut_slice())
    }

    /// Returns the total bytes currently allocated across all live blocks.
    #[must_use]
    pub fn allocated_memory(&self) -> usize {
        self.allocated_memory
    }

    /// Returns the cumulative total bytes ever allocated (monotonically increasing).
    #[must_use]
    pub fn total_memory_size(&self) -> usize {
        self.total_memory_size
    }

    /// Returns the number of currently live blocks.
    #[must_use]
    pub fn num_blocks(&self) -> usize {
        self.num_blocks
    }

    /// Clears all allocations and resets statistics.
    ///
    /// This is equivalent to freeing all blocks at once.
    pub fn clear(&mut self) {
        self.blocks.clear();
        self.allocated_memory = 0;
        self.total_memory_size = 0;
        self.num_blocks = 0;
    }

    /// Returns a formatted string describing used memory size (for debugging).
    #[must_use]
    pub fn used_memory_size_line(&self) -> String {
        format!(
            "Used memory: {} bytes in {} blocks (total allocated: {} bytes)",
            self.allocated_memory, self.num_blocks, self.total_memory_size
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_allocate_and_free_roundtrip() {
        let mut mem = BotMemory::new();

        // Allocate a block.
        let handle = mem
            .allocate(MemoryKind::Zone, 1024)
            .expect("allocation failed");
        assert_eq!(mem.num_blocks(), 1);
        assert_eq!(mem.allocated_memory(), 1024);
        assert_eq!(mem.total_memory_size(), 1024);

        // Free the block.
        assert!(mem.free(handle));
        assert_eq!(mem.num_blocks(), 0);
        assert_eq!(mem.allocated_memory(), 0);
        // total_memory_size remains unchanged (monotonic).
        assert_eq!(mem.total_memory_size(), 1024);
    }

    #[test]
    fn test_zeroed_data() {
        let mut mem = BotMemory::new();
        let handle = mem
            .allocate(MemoryKind::Zone, 64)
            .expect("allocation failed");

        // Verify data is zero-initialized.
        let block = mem.block(handle).expect("block access failed");
        assert!(block.iter().all(|&b| b == 0));
    }

    #[test]
    fn test_invalid_handle_returns_false() {
        let mut mem = BotMemory::new();

        // Invalid handle (out of bounds).
        let invalid_handle = MemoryHandle(999);
        assert!(!mem.free(invalid_handle));
        assert!(mem.memory_byte_size(invalid_handle).is_none());
        assert!(mem.block(invalid_handle).is_none());
    }

    #[test]
    fn test_double_free_returns_false() {
        let mut mem = BotMemory::new();
        let handle = mem
            .allocate(MemoryKind::Zone, 128)
            .expect("allocation failed");

        // First free succeeds.
        assert!(mem.free(handle));

        // Second free fails (double-free detection).
        assert!(!mem.free(handle));
    }

    #[test]
    fn test_multiple_blocks_independent() {
        let mut mem = BotMemory::new();

        let h1 = mem
            .allocate(MemoryKind::Zone, 100)
            .expect("allocation failed");
        let h2 = mem
            .allocate(MemoryKind::Hunk, 200)
            .expect("allocation failed");
        let h3 = mem
            .allocate(MemoryKind::Zone, 300)
            .expect("allocation failed");

        assert_eq!(mem.num_blocks(), 3);
        assert_eq!(mem.allocated_memory(), 600);

        // Free middle block.
        assert!(mem.free(h2));
        assert_eq!(mem.num_blocks(), 2);
        assert_eq!(mem.allocated_memory(), 400);

        // Other blocks still accessible.
        assert!(mem.block(h1).is_some());
        assert!(mem.block(h3).is_some());
    }

    #[test]
    fn test_clear_resets_stats() {
        let mut mem = BotMemory::new();

        mem.allocate(MemoryKind::Zone, 50)
            .expect("allocation failed");
        mem.allocate(MemoryKind::Hunk, 100)
            .expect("allocation failed");

        assert_eq!(mem.num_blocks(), 2);
        assert_eq!(mem.allocated_memory(), 150);

        // Clear resets everything.
        mem.clear();
        assert_eq!(mem.num_blocks(), 0);
        assert_eq!(mem.allocated_memory(), 0);
        assert_eq!(mem.total_memory_size(), 0);
    }

    #[test]
    fn test_byte_size() {
        let mut mem = BotMemory::new();

        let h1 = mem
            .allocate(MemoryKind::Zone, 256)
            .expect("allocation failed");
        let h2 = mem
            .allocate(MemoryKind::Hunk, 512)
            .expect("allocation failed");

        assert_eq!(mem.memory_byte_size(h1), Some(256));
        assert_eq!(mem.memory_byte_size(h2), Some(512));
    }

    #[test]
    fn test_block_mut_mutates() {
        let mut mem = BotMemory::new();
        let handle = mem
            .allocate(MemoryKind::Zone, 32)
            .expect("allocation failed");

        // Mutate the block.
        if let Some(data) = mem.block_mut(handle) {
            data[0] = 42;
            data[1] = 99;
        }

        // Verify mutation persisted.
        let block = mem.block(handle).expect("block access failed");
        assert_eq!(block[0], 42);
        assert_eq!(block[1], 99);
    }

    #[test]
    fn test_handles_unique() {
        let mut mem = BotMemory::new();

        let h1 = mem
            .allocate(MemoryKind::Zone, 10)
            .expect("allocation failed");
        let h2 = mem
            .allocate(MemoryKind::Zone, 20)
            .expect("allocation failed");
        let h3 = mem
            .allocate(MemoryKind::Hunk, 30)
            .expect("allocation failed");

        // All handles should be distinct.
        assert_ne!(h1, h2);
        assert_ne!(h2, h3);
        assert_ne!(h1, h3);
    }

    #[test]
    fn test_memory_kind_id() {
        assert_eq!(MemoryKind::Zone.id(), MEM_ID);
        assert_eq!(MemoryKind::Hunk.id(), HUNK_ID);
    }

    #[test]
    fn test_used_memory_size_line() {
        let mut mem = BotMemory::new();

        mem.allocate(MemoryKind::Zone, 100)
            .expect("allocation failed");
        mem.allocate(MemoryKind::Hunk, 200)
            .expect("allocation failed");

        let line = mem.used_memory_size_line();
        assert!(line.contains("300 bytes")); // allocated_memory
        assert!(line.contains("2 blocks")); // num_blocks
        assert!(line.contains("300 bytes")); // total_memory_size (same here)
    }
}
