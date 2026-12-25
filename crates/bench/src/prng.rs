//! Zero-dependency deterministic PRNG used for benchmark pre-fill and random workloads.

#[derive(Debug, Clone)]
pub struct Xoshiro256PlusPlus {
    s: [u64; 4],
}

impl Xoshiro256PlusPlus {
    pub fn from_seed(seed: u64) -> Self {
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        Self {
            s: [next(), next(), next(), next()],
        }
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let res = (self.s[0].wrapping_add(self.s[3]))
            .rotate_left(23)
            .wrapping_add(self.s[0]);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        res
    }

    pub fn fill_bytes(&mut self, buf: &mut [u8]) {
        let (chunks, rem) = buf.as_chunks_mut::<8>();
        for c in chunks {
            *c = self.next_u64().to_le_bytes();
        }
        if !rem.is_empty() {
            rem.copy_from_slice(&self.next_u64().to_le_bytes()[..rem.len()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_is_deterministic_and_different_seeds_diverge() {
        let mut a = Xoshiro256PlusPlus::from_seed(0x1234_5678_9ABC_DEF0);
        let mut b = Xoshiro256PlusPlus::from_seed(0x1234_5678_9ABC_DEF0);
        let mut c = Xoshiro256PlusPlus::from_seed(0x1234_5678_9ABC_DEF1);

        for _ in 0..256 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_ne!(a.next_u64(), c.next_u64());
    }

    #[test]
    fn fill_bytes_matches_u64_stream_and_handles_remainders() {
        for len in [0usize, 1, 7, 8, 9, 15, 16, 17, 64] {
            let mut filler = Xoshiro256PlusPlus::from_seed(99);
            let mut buf = vec![0u8; len];
            filler.fill_bytes(&mut buf);

            let mut reference = Xoshiro256PlusPlus::from_seed(99);
            let mut expected = Vec::with_capacity(len);
            while expected.len() < len {
                expected.extend_from_slice(&reference.next_u64().to_le_bytes());
            }
            expected.truncate(len);

            assert_eq!(buf, expected, "len={len}");
            // Both streams consumed ceil(len / 8) full words.
            assert_eq!(filler.next_u64(), reference.next_u64());
        }
    }

    #[test]
    fn empty_fill_does_not_advance_state() {
        let mut a = Xoshiro256PlusPlus::from_seed(7);
        let mut b = Xoshiro256PlusPlus::from_seed(7);
        a.fill_bytes(&mut []);
        assert_eq!(a.next_u64(), b.next_u64());
    }
}
