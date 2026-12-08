pub const RAC_64: bool = cfg!(all(
    target_pointer_width = "64",
    not(feature = "force_rac32")
));

#[cfg(all(target_pointer_width = "64", not(feature = "force_rac32")))]
mod imp {
    #[derive(Clone, Copy, Default)]
    pub struct RangeCoder {
        value: u64,
        range: u32,
        bits: i32,
        pos: usize,
        buf_max: usize,
        end: usize,
        eof: bool,
    }

    impl RangeCoder {
        pub fn prime(&mut self, _buf: &[u8]) {}

        pub fn new(start: usize, size: usize) -> Self {
            Self {
                value: 0,
                range: 255 - 1,
                bits: -8,
                pos: start,
                end: start + size,
                buf_max: if size >= 8 { start + size - 7 } else { start },
                eof: false,
            }
        }

        pub fn extend(&mut self, end: usize) {
            self.end = end;
            self.buf_max = if end - self.pos >= 8 {
                end - 7
            } else {
                self.pos
            };
        }

        pub fn end(&self) -> usize {
            self.end
        }

        pub fn overran(&self) -> bool {
            self.eof
        }

        #[cold]
        #[inline(never)]
        fn load_final_bytes(mut self, buf: &[u8]) -> Self {
            if self.pos < self.end {
                self.value = (self.value << 8) | u64::from(buf[self.pos]);
                self.pos += 1;
                self.bits += 8;
            } else if !self.eof {
                self.value <<= 8;
                self.bits += 8;
                self.eof = true;
            } else {
                self.bits = 0;
            }
            self
        }

        #[inline(always)]
        fn refill(&mut self, buf: &[u8]) {
            if self.pos < self.buf_max {
                let word = u64::from_be_bytes(
                    buf[self.pos..self.pos + 8]
                        .try_into()
                        .expect("the slice is 8 long"),
                );

                self.value = (self.value << 56) | (word >> 8);
                self.pos += 7;
                self.bits += 56;
            } else {
                *self = self.load_final_bytes(buf);
            }
        }

        // A zero with probability 255 subtracts one from the range and reads
        // no bits until the range needs normalizing or the code reaches it.
        #[inline(always)]
        pub fn skip_zeros_255(&mut self, buf: &[u8], limit: u8) -> u8 {
            if self.bits < 0 {
                self.refill(buf);
            }
            let value = (self.value >> self.bits) as u32;
            let n = self
                .range
                .saturating_sub(value.max(127))
                .min(u32::from(limit));
            self.range -= n;
            n as u8
        }

        #[inline(always)]
        pub fn get_prob(&mut self, buf: &[u8], prob: u8) -> u32 {
            let mut range = self.range;

            if self.bits < 0 {
                self.refill(buf);
            }

            let pos = self.bits;
            let split = (range * u32::from(prob)) >> 8;
            let value = (self.value >> pos) as u32;
            let bit = u32::from(value > split);

            if bit != 0 {
                range -= split;
                self.value -= u64::from(split + 1) << pos;
            } else {
                range = split + 1;
            }

            let shift = 7 ^ (31 ^ range.leading_zeros() as i32);

            range <<= shift;
            self.bits -= shift;
            self.range = range - 1;
            bit
        }

        #[inline(always)]
        pub fn get_prob_branchy(&mut self, buf: &[u8], prob: u8) -> bool {
            let range = self.range;

            if self.bits < 0 {
                self.refill(buf);
            }

            let pos = self.bits;
            let split = (range * u32::from(prob)) >> 8;
            let value = (self.value >> pos) as u32;

            if value > split {
                let shift = 7 ^ (31 ^ (range - split).leading_zeros() as i32);

                self.value -= u64::from(split + 1) << pos;
                self.range = ((range - split) << shift) - 1;
                self.bits = pos - shift;
                true
            } else {
                let shift = 7 ^ (31 ^ (split + 1).leading_zeros() as i32);

                self.range = ((split + 1) << shift) - 1;
                self.bits = pos - shift;
                false
            }
        }

        #[inline(always)]
        pub fn get_signed(&mut self, buf: &[u8], v: i32) -> i32 {
            if self.bits < 0 {
                self.refill(buf);
            }

            let pos = self.bits;
            let split = self.range >> 1;
            let value = (self.value >> pos) as u32;
            let mask = ((split.wrapping_sub(value)) as i32) >> 31;

            self.bits -= 1;
            self.range = (self.range.wrapping_add(mask as u32)) | 1;
            self.value -= u64::from((split + 1) & mask as u32) << pos;
            (v ^ mask) - mask
        }

        pub fn tokens(self) -> TokenCoder {
            TokenCoder {
                c: Self {
                    range: self.range + 1,
                    ..self
                },
                exponent: 24,
            }
        }
    }

    // Keep the unnormalized width so the next probability multiply can start
    // while leading_zeros finds its exponent. The exponent includes a bias
    // of 24: shifting a width by that exponent puts its leading bit at bit 31.
    #[derive(Clone, Copy)]
    pub struct TokenCoder {
        c: RangeCoder,
        exponent: u32,
    }

    impl TokenCoder {
        pub fn finish(self) -> RangeCoder {
            RangeCoder {
                range: self.width() - 1,
                ..self.c
            }
        }

        #[inline(always)]
        fn width(&self) -> u32 {
            ((u64::from(self.c.range) << self.exponent) >> 24) as u32
        }

        /* One past RangeCoder's split. */
        #[inline(always)]
        fn split(&self, prob: u8) -> u32 {
            let p = u32::from(prob);

            (((u64::from(self.c.range * p) << self.exponent)
                + (u64::from(256 - p) << 24))
                >> 32) as u32
        }

        #[inline(always)]
        fn set_range(&mut self, range: u32, pos: i32) {
            let exponent = range.leading_zeros();

            self.c.range = range;
            self.exponent = exponent;
            self.c.bits = pos + 24 - exponent as i32;
        }

        #[inline(always)]
        pub fn get_prob(&mut self, buf: &[u8], prob: u8) -> u32 {
            if self.c.bits < 0 {
                self.c.refill(buf);
            }

            let pos = self.c.bits;
            let split = self.split(prob);
            // Keep the reference coder's 32-bit comparison window even when a
            // malformed partition leaves the code above the range. Both shifts
            // can run together, and the high interval reuses the cutoff.
            let cutoff = u64::from(split) << pos;
            let bit =
                u32::from((self.c.value & (u64::from(u32::MAX) << pos)) >= cutoff);
            let range = if bit != 0 {
                self.c.value -= cutoff;
                self.width() - split
            } else {
                split
            };

            self.set_range(range, pos);
            bit
        }

        #[inline(always)]
        pub fn get_prob_branchy(&mut self, buf: &[u8], prob: u8) -> bool {
            self.get_prob(buf, prob) != 0
        }

        #[inline(always)]
        pub fn get_signed(&mut self, buf: &[u8], v: i32) -> i32 {
            if self.c.bits < 0 {
                self.c.refill(buf);
            }

            let pos = self.c.bits;
            let full = self.width();
            let split = (full + 1) >> 1;
            let value = (self.c.value >> pos) as u32;
            let mask = ((split - 1).wrapping_sub(value) as i32) >> 31;

            self.c.value -= u64::from(split & mask as u32) << pos;
            self.c.range = if mask != 0 { full - split } else { split };
            self.exponent = 25;
            self.c.bits = pos - 1;
            (v ^ mask) - mask
        }

        #[inline(always)]
        pub fn get_coeff(&mut self, buf: &[u8], probs: &[u8]) -> i32 {
            let mut v = 0;

            for &p in probs {
                if p == 0 {
                    break;
                }
                v = (v << 1) + self.get_prob(buf, p) as i32;
            }
            v
        }
    }
}

#[cfg(not(all(target_pointer_width = "64", not(feature = "force_rac32"))))]
mod imp {
    static NORM_SHIFT: [u8; 257] = [
        8, 7, 6, 6, 5, 5, 5, 5, 4, 4, 4, 4, 4, 4, 4, 4, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
        3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
        2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    #[derive(Clone, Copy, Default)]
    pub struct RangeCoder {
        high: u32,
        bits: i32,
        pos: usize,
        end: usize,
        code_word: u32,
        eof: bool,
    }

    impl RangeCoder {
        pub fn new(start: usize, size: usize) -> Self {
            Self {
                high: 255,
                bits: -8 * (size.min(3) as i32 - 1),
                pos: start,
                end: start + size,
                code_word: 0,
                eof: false,
            }
        }

        pub fn prime(&mut self, buf: &[u8]) {
            let mut word = 0u32;

            for _ in 0..3 {
                let byte = if self.pos < self.end {
                    let b = buf[self.pos];
                    self.pos += 1;
                    b
                } else {
                    0
                };

                word = word << 8 | u32::from(byte);
            }
            self.code_word = word;
        }

        pub fn extend(&mut self, end: usize) {
            self.end = end;
        }

        pub fn end(&self) -> usize {
            self.end
        }

        pub fn overran(&self) -> bool {
            self.eof
        }

        #[inline(always)]
        fn renorm(&mut self, buf: &[u8]) -> u32 {
            let shift = i32::from(NORM_SHIFT[self.high as usize]);
            let mut bits = self.bits;
            let mut code_word = self.code_word;

            self.high <<= shift;
            code_word <<= shift;
            bits += shift;

            if bits >= 0 {
                if self.end - self.pos >= 2 {
                    let hi = u32::from(buf[self.pos]);
                    let lo = u32::from(buf[self.pos + 1]);

                    self.pos += 2;
                    code_word |= (hi << 8 | lo) << bits;
                    bits -= 16;
                } else if self.pos < self.end {
                    code_word |= u32::from(buf[self.pos]) << (bits + 8);
                    self.pos += 1;
                    bits -= 8;
                } else if bits > 0 {
                    // Priming and refills may look ahead, but only consumed
                    // virtual bits make the partition invalid.
                    self.eof = true;
                    bits = 0;
                }
            }
            self.bits = bits;
            code_word
        }

        #[inline(always)]
        pub fn get_prob(&mut self, buf: &[u8], prob: u8) -> u32 {
            let code_word = self.renorm(buf);
            let low = 1 + (((self.high - 1) * u32::from(prob)) >> 8);
            let low_shift = low << 16;
            let bit = u32::from(code_word >= low_shift);

            self.high = if bit != 0 { self.high - low } else { low };
            self.code_word = if bit != 0 {
                code_word - low_shift
            } else {
                code_word
            };
            bit
        }

        #[inline(always)]
        pub fn get_prob_branchy(&mut self, buf: &[u8], prob: u8) -> bool {
            let code_word = self.renorm(buf);
            let low = 1 + (((self.high - 1) * u32::from(prob)) >> 8);
            let low_shift = low << 16;

            if code_word >= low_shift {
                self.high -= low;
                self.code_word = code_word - low_shift;
                true
            } else {
                self.high = low;
                self.code_word = code_word;
                false
            }
        }

        #[inline(always)]
        pub fn get_signed(&mut self, buf: &[u8], v: i32) -> i32 {
            let code_word = self.renorm(buf);
            let low = self.high.div_ceil(2);
            let negative = code_word >= low << 16;

            // The signed-bit shortcut normalizes by exactly one bit, even
            // when this leaves range 256. Match VP8GetSigned's rounding.
            self.high = if negative { self.high - low } else { low } << 1;
            self.code_word = (code_word - if negative { low << 16 } else { 0 }) << 1;
            self.bits += 1;
            if negative {
                -v
            } else {
                v
            }
        }

        pub fn skip_zeros_255(&mut self, _buf: &[u8], _limit: u8) -> u8 {
            0
        }

        pub fn tokens(self) -> Self {
            self
        }

        pub fn finish(self) -> Self {
            self
        }
    }

    pub type TokenCoder = RangeCoder;
}

pub use imp::{RangeCoder, TokenCoder};

impl RangeCoder {
    pub fn start(buf: &[u8], start: usize, size: usize) -> Self {
        let mut c = Self::new(start, size);

        c.prime(buf);
        c
    }

    #[inline(always)]
    pub fn get(&mut self, buf: &[u8]) -> u32 {
        self.get_prob(buf, 128)
    }

    pub fn get_uint(&mut self, buf: &[u8], bits: u32) -> i32 {
        let mut value = 0;

        for _ in 0..bits {
            value = (value << 1) | self.get(buf) as i32;
        }
        value
    }

    pub fn get_sint(&mut self, buf: &[u8], bits: u32) -> i32 {
        if self.get(buf) == 0 {
            return 0;
        }
        let v = self.get_uint(buf, bits);

        if self.get(buf) != 0 {
            -v
        } else {
            v
        }
    }

    #[inline(always)]
    pub fn get_tree(&mut self, buf: &[u8], tree: &[[i8; 2]], probs: &[u8]) -> usize {
        let mut i = 0i32;

        loop {
            let node = tree[i as usize];
            let bit = self.get_prob(buf, probs[i as usize]);

            i = i32::from(node[bit as usize]);
            if i <= 0 {
                return (-i) as usize;
            }
        }
    }

    #[inline(always)]
    pub fn get_coeff(&mut self, buf: &[u8], probs: &[u8]) -> i32 {
        let mut v = 0;

        for &p in probs {
            if p == 0 {
                break;
            }
            v = (v << 1) + self.get_prob(buf, p) as i32;
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_buffer_reports_overrun_rather_than_reading() {
        let buf = [];
        let mut c = RangeCoder::start(&buf, 0, 0);

        for _ in 0..64 {
            c.get(&buf);
        }
        assert!(c.overran());
    }

    #[test]
    fn short_partitions_report_only_consumed_virtual_bits() {
        // Uniform zero bits consume the first byte after two decisions, then
        // eight decisions per byte. Priming must not itself signal EOF.
        for (size, decisions) in [(0, 0), (1, 2), (2, 10), (3, 18), (4, 26)] {
            let buf = [0; 4];
            let mut c = RangeCoder::start(&buf[..size], 0, size);

            assert!(!c.overran());
            for _ in 0..decisions {
                assert_eq!(c.get(&buf[..size]), 0);
                assert!(!c.overran());
            }
            c.get(&buf[..size]);
            assert!(c.overran());
        }
    }

    #[test]
    fn signed_bits_preserve_the_full_normalized_range() {
        let buf = [0, 128, 0];
        let mut c = RangeCoder::start(&buf, 0, buf.len());

        assert_eq!(c.get_signed(&buf, 1), 1);
        assert_eq!(c.get_prob(&buf, 1), 1);
        assert!(!c.overran());
    }

    #[test]
    fn a_uniform_stream_decodes_its_own_bits() {
        let zeros = [0u8; 32];
        let ones = [0xffu8; 32];
        let mut a = RangeCoder::start(&zeros, 0, zeros.len());
        let mut b = RangeCoder::start(&ones, 0, ones.len());

        assert_eq!(a.get_uint(&zeros, 16), 0);
        assert_eq!(b.get_uint(&ones, 16), 0xffff);
    }

    #[test]
    fn a_tree_walk_ends_on_a_leaf() {
        let buf = [0u8; 16];
        let tree = [[-1i8, 1], [-2, -3]];
        let probs = [128u8, 128];
        let mut c = RangeCoder::start(&buf, 0, buf.len());

        assert_eq!(c.get_tree(&buf, &tree, &probs), 1);
    }

    #[test]
    fn runs_of_unchanged_probabilities_match_individual_decisions() {
        for buf in [&[][..], &[0; 16], &[0xff; 16], &[0x71, 0xe8, 0x49, 0xab]] {
            let mut single = RangeCoder::start(buf, 0, buf.len());
            let mut batched = single;
            for limit in [1, 127, 255, 32, 255, 7].into_iter().cycle().take(100) {
                let zeros = batched.skip_zeros_255(buf, limit);
                assert!(zeros <= limit);
                for _ in 0..zeros {
                    assert!(!single.get_prob_branchy(buf, 255));
                }
                // A batch can stop at a normalization or a nonzero symbol.
                assert_eq!(single.get_prob(buf, 255), batched.get_prob(buf, 255));
                assert_eq!(single.get_prob(buf, limit), batched.get_prob(buf, limit));
                assert_eq!(single.overran(), batched.overran());
            }
        }
    }

    #[test]
    fn the_token_coder_decides_like_the_range_coder() {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        // Short enough that the decisions run past its end.
        let buf: Vec<u8> = (0..300).map(|_| next() as u8).collect();
        let mut a = RangeCoder::start(&buf, 0, buf.len());
        let mut t = a.tokens();

        for k in 0..6000 {
            let r = next();
            let p = r as u8;

            match (r >> 8) % 3 {
                0 => assert_eq!(a.get_prob(&buf, p), t.get_prob(&buf, p)),
                1 => {
                    assert_eq!(a.get_prob_branchy(&buf, p), t.get_prob_branchy(&buf, p))
                }
                _ => assert_eq!(a.get_signed(&buf, 5), t.get_signed(&buf, 5)),
            }
            if k % 97 == 0 {
                t = t.finish().tokens();
            }
        }
        assert!(a.overran());
        assert!(t.finish().overran());
    }

    #[test]
    fn the_token_coder_follows_a_value_that_outgrew_its_range() {
        // A partition opening with 0xff starts with its value above the
        // range, and the gap doubles with every shift, so value >> bits
        // soon passes 2^24.
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };

        for n in 0..400 {
            let mut buf: Vec<u8> = (0..64).map(|_| next() as u8).collect();

            buf[..1 + n % 6].fill(0xff);

            let mut a = RangeCoder::start(&buf, 0, buf.len());
            let mut t = a.tokens();

            for _ in 0..200 {
                let p = next() as u8;

                assert_eq!(a.get_prob_branchy(&buf, p), t.get_prob_branchy(&buf, p));
            }
        }
    }
}
