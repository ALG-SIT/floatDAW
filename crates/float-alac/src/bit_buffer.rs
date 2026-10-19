//! Big-endian bit writer over a caller-owned byte buffer.
//!
//! Upstream reads and writes unaligned `u32` words through raw pointers, which
//! touches up to three bytes past the last written bit. This version performs
//! the same word update with bounds-checked byte access and ignores bytes past
//! the end of the buffer, which never hold written bits.

pub struct BitBuffer<'a> {
    pub buffer: &'a mut [u8],
    pub position: usize,
}

impl<'a> BitBuffer<'a> {
    pub fn new(buffer: &'a mut [u8]) -> BitBuffer<'a> {
        BitBuffer {
            buffer,
            position: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    fn load_word(&self, byte: usize) -> u32 {
        let mut bytes = [0u8; 4];
        for (offset, slot) in bytes.iter_mut().enumerate() {
            if let Some(value) = self.buffer.get(byte + offset) {
                *slot = *value;
            }
        }
        u32::from_be_bytes(bytes)
    }

    fn store_word(&mut self, byte: usize, word: u32) {
        for (offset, value) in word.to_be_bytes().into_iter().enumerate() {
            if let Some(slot) = self.buffer.get_mut(byte + offset) {
                *slot = value;
            }
        }
    }

    pub fn write_lte25(&mut self, bit_values: u32, num_bits: usize) {
        debug_assert!(num_bits > 0 && num_bits <= 25);
        debug_assert!(self.position + num_bits <= self.buffer.len() * 8);

        let byte = self.position >> 3;
        let shift = 32 - (self.position & 7) - num_bits;

        let curr = self.load_word(byte);

        let mask = ((!0u32) >> (32 - num_bits)) << shift;
        let main = ((bit_values << shift) & mask) | (curr & !mask);

        self.store_word(byte, main);

        self.position += num_bits;
    }

    pub fn write(&mut self, bit_values: u32, num_bits: usize) {
        debug_assert!(num_bits > 0 && num_bits <= 32);
        debug_assert!(self.position + num_bits <= self.buffer.len() * 8);

        let byte = self.position >> 3;
        let shift = 32 - ((self.position as i32) & 7) - (num_bits as i32);

        let curr = self.load_word(byte);

        if shift < 0 {
            let mask = (!0u32) >> -shift;
            let main = (bit_values >> -shift) | (curr & !mask);
            let tail = ((bit_values << (8 + shift)) & 0xff) as u8;

            self.store_word(byte, main);
            if let Some(slot) = self.buffer.get_mut(byte + 4) {
                *slot = tail;
            }
        } else {
            let mask = ((!0u32) >> (32 - num_bits)) << shift;
            let main = ((bit_values << shift) & mask) | (curr & !mask);

            self.store_word(byte, main);
        }

        self.position += num_bits;
    }

    /// Align bit buffer to next byte boundary, writing zeros if requested
    pub fn byte_align(&mut self) {
        let bit = self.position & 7;

        if bit == 0 {
            return;
        }

        self.write_lte25(0, 8 - bit);
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn set_position(&mut self, position: usize) {
        self.position = position;
    }
}

#[cfg(test)]
mod tests {
    use super::BitBuffer;

    #[test]
    fn writes_fields_across_byte_boundaries_without_touching_past_the_end() {
        let mut bytes = [0u8; 3];
        let mut bits = BitBuffer::new(&mut bytes);
        bits.write_lte25(0b101, 3);
        bits.write(0x1_2345, 17);
        bits.byte_align();
        assert_eq!(bits.position(), 24);
        assert_eq!(bytes, [0b1011_0010, 0x34, 0x50]);
    }
}
