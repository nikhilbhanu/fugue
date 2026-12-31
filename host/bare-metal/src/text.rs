//! A line of text that takes no memory to write, and that any thread may read.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

/// Ends at the first 0. Read while it is written it is a mix of two texts, and no worse.
pub struct Text([AtomicU8; 160]);

impl Text {
    pub const fn new() -> Self {
        Text([const { AtomicU8::new(0) }; 160])
    }

    /// What does not fit is left out.
    pub fn write(&self, what: fmt::Arguments) {
        let mut pen = Pen { text: &self.0[..self.0.len() - 1] };
        let _ = pen.write_fmt(what);
        // Ordering rationale: whether there is a text at all is said elsewhere.
        pen.text.iter().for_each(|b| b.store(0, Relaxed));
    }

    /// Up to the 0, which is not in it.
    pub fn bytes(&self) -> impl Iterator<Item = u8> {
        // Ordering rationale: as in `write`.
        self.0.iter().map(|b| b.load(Relaxed)).take_while(|b| *b != 0)
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only whole characters are written.
        let mut bytes = [0; 160];
        let n = bytes.iter_mut().zip(self.bytes()).map(|(to, b)| *to = b).count();
        f.write_str(core::str::from_utf8(&bytes[..n]).unwrap_or_default())
    }
}

/// What is left to write on.
struct Pen<'a> {
    text: &'a [AtomicU8],
}

impl Write for Pen<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            let Some((here, rest)) = self.text.split_at_checked(c.len_utf8()) else { return Err(fmt::Error) };
            // Ordering rationale: as in `Text::write`.
            here.iter().zip(c.encode_utf8(&mut [0; 4]).bytes()).for_each(|(to, b)| to.store(b, Relaxed));
            self.text = rest;
        }
        Ok(())
    }
}
