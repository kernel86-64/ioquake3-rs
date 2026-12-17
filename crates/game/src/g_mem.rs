pub const POOLSIZE: usize = 256 * 1024;

#[derive(Debug)]
pub struct GameMemory {
    pool: Vec<u8>,
    alloc_point: usize,
}

impl Default for GameMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl GameMemory {
    pub fn new() -> Self {
        Self {
            pool: vec![0; POOLSIZE],
            alloc_point: 0,
        }
    }

    pub fn init(&mut self) {
        self.alloc_point = 0;
        self.pool.fill(0);
    }

    pub fn alloc(&mut self, size: usize) -> Option<usize> {
        let aligned_size = (size + 31) & !31;
        let new_alloc_point = self.alloc_point.checked_add(aligned_size)?;

        if new_alloc_point > POOLSIZE {
            return None;
        }

        let offset = self.alloc_point;
        self.alloc_point = new_alloc_point;
        Some(offset)
    }

    pub fn alloc_point(&self) -> usize {
        self.alloc_point
    }

    pub fn remaining(&self) -> usize {
        POOLSIZE - self.alloc_point
    }

    pub fn pool(&self) -> &[u8] {
        &self.pool[..self.alloc_point]
    }

    pub fn write(&mut self, offset: usize, data: &[u8]) -> bool {
        if offset + data.len() > POOLSIZE {
            return false;
        }
        self.pool[offset..offset + data.len()].copy_from_slice(data);
        true
    }

    pub fn read(&self, offset: usize, len: usize) -> Option<&[u8]> {
        if offset + len > POOLSIZE {
            return None;
        }
        Some(&self.pool[offset..offset + len])
    }

    pub fn status_line(&self) -> String {
        format!(
            "Game memory status: {} out of {} bytes allocated",
            self.alloc_point, POOLSIZE
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_alloc() {
        let mut mem = GameMemory::new();
        assert_eq!(mem.alloc(17), Some(0));
        assert_eq!(mem.alloc_point(), 32);

        let data = b"hello";
        assert!(mem.write(0, data));
        assert_eq!(mem.read(0, 5), Some(&b"hello"[..]));
    }

    #[test]
    fn test_alloc_64() {
        let mut mem = GameMemory::new();
        assert_eq!(mem.alloc(17), Some(0));
        assert_eq!(mem.alloc_point(), 32);

        assert_eq!(mem.alloc(64), Some(32));
        assert_eq!(mem.alloc_point(), 96);
    }

    #[test]
    fn test_alloc_too_large() {
        let mut mem = GameMemory::new();
        let initial_point = mem.alloc_point();

        assert_eq!(mem.alloc(POOLSIZE + 1), None);
        assert_eq!(mem.alloc_point(), initial_point);
    }

    #[test]
    fn test_init_resets() {
        let mut mem = GameMemory::new();
        mem.alloc(100);
        mem.write(0, b"test");

        mem.init();

        assert_eq!(mem.alloc_point(), 0);
        assert_eq!(mem.read(0, 4), Some(&[0, 0, 0, 0][..]));
    }

    #[test]
    fn test_status_line() {
        let mut mem = GameMemory::new();
        assert_eq!(
            mem.status_line(),
            "Game memory status: 0 out of 262144 bytes allocated"
        );

        mem.alloc(50);
        assert_eq!(
            mem.status_line(),
            "Game memory status: 64 out of 262144 bytes allocated"
        );
    }

    #[test]
    fn test_alignment_multiple_sizes() {
        let mut mem = GameMemory::new();

        assert_eq!(mem.alloc(1), Some(0));
        assert_eq!(mem.alloc_point(), 32);

        assert_eq!(mem.alloc(31), Some(32));
        assert_eq!(mem.alloc_point(), 64);

        assert_eq!(mem.alloc(32), Some(64));
        assert_eq!(mem.alloc_point(), 96);

        assert_eq!(mem.alloc(33), Some(96));
        assert_eq!(mem.alloc_point(), 160);
    }

    #[test]
    fn test_remaining() {
        let mut mem = GameMemory::new();
        assert_eq!(mem.remaining(), POOLSIZE);

        mem.alloc(32);
        assert_eq!(mem.remaining(), POOLSIZE - 32);
    }

    #[test]
    fn test_write_bounds_check() {
        let mut mem = GameMemory::new();
        assert!(!mem.write(POOLSIZE - 1, b"ab"));
        assert!(mem.write(0, b"ok"));
    }

    #[test]
    fn test_read_bounds_check() {
        let mem = GameMemory::new();
        assert!(mem.read(POOLSIZE - 1, 2).is_none());
        assert!(mem.read(0, 4).is_some());
    }
}
