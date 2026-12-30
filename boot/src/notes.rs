//! What the kernel has to tell for the loader: the screen is erased between them.

use core::fmt;

/// What does not fit is lost.
pub struct Notes {
    text: [u8; 512],
    len: usize,
}

impl Notes {
    pub const fn new() -> Self {
        Self { text: [0; 512], len: 0 }
    }

    /// UTF-8.
    pub fn bytes(&self) -> &[u8] {
        &self.text[..self.len]
    }
}

impl fmt::Write for Notes {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let room = &mut self.text[self.len..];
        let text = &text[..text.floor_char_boundary(room.len())];
        room[..text.len()].copy_from_slice(text.as_bytes());
        self.len += text.len();
        Ok(())
    }
}
