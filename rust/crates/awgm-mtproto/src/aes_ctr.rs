//! Потоковый шифр AES-256-CTR (128-битный big-endian счётчик), оптимизированный
//! для 32-битных MIPS-роутеров.
//!
//! На целях с аппаратным AES (`aarch64`, `x86_64`) делегирует напрямую в
//! `ctr::Ctr128BE<aes::Aes256>`. На 32-битном MIPS (`mipsel` / `mips`, без
//! аппаратного AES) использует чистую Rust-реализацию T-table AES-256-CTR с
//! совмещённым проходом `apply_dual_keystream` для двойного `obfuscated2`-релея.

#[cfg(not(target_arch = "mips"))]
use ctr::cipher::{KeyIvInit as _, StreamCipher as _};

/// AES-256-CTR со 128-битным big-endian счётчиком (`Ctr128BE<Aes256>`).
pub struct Aes256Ctr {
    #[cfg(target_arch = "mips")]
    inner: TTableAes256Ctr,
    #[cfg(not(target_arch = "mips"))]
    inner: ctr::Ctr128BE<aes::Aes256>,
}

impl std::fmt::Debug for Aes256Ctr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Aes256Ctr([REDACTED])")
    }
}

impl Aes256Ctr {
    /// Создаёт экземпляр из 32-байтного ключа и 16-байтного начального счётчика (IV).
    #[inline]
    pub fn new(key: &[u8; 32], iv: &[u8; 16]) -> Self {
        #[cfg(target_arch = "mips")]
        {
            Self {
                inner: TTableAes256Ctr::new(key, iv),
            }
        }
        #[cfg(not(target_arch = "mips"))]
        {
            Self {
                inner: ctr::Ctr128BE::<aes::Aes256>::new_from_slices(key, iv)
                    .expect("AES-256-CTR принимает 32-байтный ключ и 16-байтный IV"),
            }
        }
    }

    /// Создаёт экземпляр из срезов (ключ строго 32 байта, IV строго 16 байт).
    #[inline]
    pub fn new_from_slices(key: &[u8], iv: &[u8]) -> Result<Self, &'static str> {
        let key_arr: &[u8; 32] = key.try_into().map_err(|_| "invalid_aes_key_len")?;
        let iv_arr: &[u8; 16] = iv.try_into().map_err(|_| "invalid_aes_iv_len")?;
        Ok(Self::new(key_arr, iv_arr))
    }

    /// Применяет `buf.len()` байт гаммы AES-256-CTR на месте.
    #[inline]
    pub fn apply_keystream(&mut self, buf: &mut [u8]) {
        self.inner.apply_keystream(buf);
    }

    /// Применяет обе гаммы на месте (`buf[i] ^= ks1[i] ^ ks2[i]`).
    #[inline]
    pub fn apply_dual_keystream(first: &mut Self, second: &mut Self, buf: &mut [u8]) {
        #[cfg(target_arch = "mips")]
        {
            TTableAes256Ctr::apply_dual_keystream(&mut first.inner, &mut second.inner, buf);
        }
        #[cfg(not(target_arch = "mips"))]
        {
            first.inner.apply_keystream(buf);
            second.inner.apply_keystream(buf);
        }
    }
}

#[cfg(any(target_arch = "mips", test))]
mod ttable {
    use zeroize::Zeroize as _;

    const fn gf_mul2(x: u8) -> u8 {
        let shifted = x << 1;
        if (x & 0x80) != 0 {
            shifted ^ 0x1b
        } else {
            shifted
        }
    }

    const fn gf_mul(mut a: u8, mut b: u8) -> u8 {
        let mut p = 0u8;
        let mut i = 0;
        while i < 8 {
            if (b & 1) != 0 {
                p ^= a;
            }
            a = gf_mul2(a);
            b >>= 1;
            i += 1;
        }
        p
    }

    const fn gf_inv(a: u8) -> u8 {
        let a2 = gf_mul(a, a);
        let a3 = gf_mul(a2, a);
        let a6 = gf_mul(a3, a3);
        let a7 = gf_mul(a6, a);
        let a14 = gf_mul(a7, a7);
        let a15 = gf_mul(a14, a);
        let a30 = gf_mul(a15, a15);
        let a31 = gf_mul(a30, a);
        let a62 = gf_mul(a31, a31);
        let a63 = gf_mul(a62, a);
        let a126 = gf_mul(a63, a63);
        let a127 = gf_mul(a126, a);
        gf_mul(a127, a127)
    }

    const fn build_sbox() -> [u8; 256] {
        let mut sbox = [0u8; 256];
        let mut i = 0usize;
        while i < 256 {
            let y = gf_inv(i as u8);
            sbox[i] = y
                ^ y.rotate_left(1)
                ^ y.rotate_left(2)
                ^ y.rotate_left(3)
                ^ y.rotate_left(4)
                ^ 0x63;
            i += 1;
        }
        sbox
    }

    const fn build_te(rot: u32) -> [u32; 256] {
        let mut te = [0u32; 256];
        let mut i = 0usize;
        while i < 256 {
            let s = SBOX[i];
            let s2 = gf_mul2(s);
            let s3 = s2 ^ s;
            let w = u32::from_be_bytes([s2, s, s, s3]);
            te[i] = w.rotate_right(rot);
            i += 1;
        }
        te
    }

    const SBOX: [u8; 256] = build_sbox();
    const TE0: [u32; 256] = build_te(0);
    const TE1: [u32; 256] = build_te(8);
    const TE2: [u32; 256] = build_te(16);
    const TE3: [u32; 256] = build_te(24);

    const RCON: [u32; 7] = [
        0x0100_0000,
        0x0200_0000,
        0x0400_0000,
        0x0800_0000,
        0x1000_0000,
        0x2000_0000,
        0x4000_0000,
    ];

    #[inline(always)]
    fn sub_word(w: u32) -> u32 {
        ((SBOX[(w >> 24) as u8 as usize] as u32) << 24)
            | ((SBOX[(w >> 16) as u8 as usize] as u32) << 16)
            | ((SBOX[(w >> 8) as u8 as usize] as u32) << 8)
            | (SBOX[w as u8 as usize] as u32)
    }

    #[inline(always)]
    fn xor_block_words(chunk: &mut [u8; 16], k: [u32; 4]) {
        let w0 = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) ^ k[0].to_be();
        let w1 = u32::from_ne_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) ^ k[1].to_be();
        let w2 = u32::from_ne_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]) ^ k[2].to_be();
        let w3 = u32::from_ne_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]) ^ k[3].to_be();
        chunk[0..4].copy_from_slice(&w0.to_ne_bytes());
        chunk[4..8].copy_from_slice(&w1.to_ne_bytes());
        chunk[8..12].copy_from_slice(&w2.to_ne_bytes());
        chunk[12..16].copy_from_slice(&w3.to_ne_bytes());
    }

    #[inline(always)]
    fn write_block_be(dst: &mut [u8; 16], k: [u32; 4]) {
        dst[0..4].copy_from_slice(&k[0].to_be_bytes());
        dst[4..8].copy_from_slice(&k[1].to_be_bytes());
        dst[8..12].copy_from_slice(&k[2].to_be_bytes());
        dst[12..16].copy_from_slice(&k[3].to_be_bytes());
    }

    /// Реализация AES-256-CTR (128-битный big-endian счётчик) на T-таблицах.
    pub(super) struct TTableAes256Ctr {
        rk: [u32; 60],
        ctr: [u32; 4],
        ks_buf: [u8; 16],
        ks_pos: usize,
    }

    impl Drop for TTableAes256Ctr {
        fn drop(&mut self) {
            self.rk.zeroize();
            self.ctr.zeroize();
            self.ks_buf.zeroize();
            self.ks_pos = 16;
        }
    }

    impl TTableAes256Ctr {
        pub(super) fn new(key: &[u8; 32], iv: &[u8; 16]) -> Self {
            let mut rk = [0u32; 60];
            for (dst, src) in rk[..8].iter_mut().zip(key.as_chunks::<4>().0) {
                *dst = u32::from_be_bytes(*src);
            }
            for i in 8..60 {
                let mut temp = rk[i - 1];
                if (i & 7) == 0 {
                    temp = sub_word(temp.rotate_left(8)) ^ RCON[(i >> 3) - 1];
                } else if (i & 7) == 4 {
                    temp = sub_word(temp);
                }
                rk[i] = rk[i - 8] ^ temp;
            }
            let ctr = [
                u32::from_be_bytes([iv[0], iv[1], iv[2], iv[3]]),
                u32::from_be_bytes([iv[4], iv[5], iv[6], iv[7]]),
                u32::from_be_bytes([iv[8], iv[9], iv[10], iv[11]]),
                u32::from_be_bytes([iv[12], iv[13], iv[14], iv[15]]),
            ];
            Self {
                rk,
                ctr,
                ks_buf: [0u8; 16],
                ks_pos: 16,
            }
        }

        #[inline(always)]
        fn inc_ctr(&mut self) {
            let (c3, carry) = self.ctr[3].overflowing_add(1);
            self.ctr[3] = c3;
            if carry {
                let (c2, carry) = self.ctr[2].overflowing_add(1);
                self.ctr[2] = c2;
                if carry {
                    let (c1, carry) = self.ctr[1].overflowing_add(1);
                    self.ctr[1] = c1;
                    if carry {
                        self.ctr[0] = self.ctr[0].wrapping_add(1);
                    }
                }
            }
        }

        #[inline(never)]
        fn next_block_words(&mut self) -> [u32; 4] {
            let mut s0 = self.ctr[0] ^ self.rk[0];
            let mut s1 = self.ctr[1] ^ self.rk[1];
            let mut s2 = self.ctr[2] ^ self.rk[2];
            let mut s3 = self.ctr[3] ^ self.rk[3];
            self.inc_ctr();
            let rk = &self.rk;

            let mut r = 4;
            while r < 52 {
                let t0 = TE0[(s0 >> 24) as u8 as usize]
                    ^ TE1[(s1 >> 16) as u8 as usize]
                    ^ TE2[(s2 >> 8) as u8 as usize]
                    ^ TE3[s3 as u8 as usize]
                    ^ rk[r];
                let t1 = TE0[(s1 >> 24) as u8 as usize]
                    ^ TE1[(s2 >> 16) as u8 as usize]
                    ^ TE2[(s3 >> 8) as u8 as usize]
                    ^ TE3[s0 as u8 as usize]
                    ^ rk[r + 1];
                let t2 = TE0[(s2 >> 24) as u8 as usize]
                    ^ TE1[(s3 >> 16) as u8 as usize]
                    ^ TE2[(s0 >> 8) as u8 as usize]
                    ^ TE3[s1 as u8 as usize]
                    ^ rk[r + 2];
                let t3 = TE0[(s3 >> 24) as u8 as usize]
                    ^ TE1[(s0 >> 16) as u8 as usize]
                    ^ TE2[(s1 >> 8) as u8 as usize]
                    ^ TE3[s2 as u8 as usize]
                    ^ rk[r + 3];

                s0 = TE0[(t0 >> 24) as u8 as usize]
                    ^ TE1[(t1 >> 16) as u8 as usize]
                    ^ TE2[(t2 >> 8) as u8 as usize]
                    ^ TE3[t3 as u8 as usize]
                    ^ rk[r + 4];
                s1 = TE0[(t1 >> 24) as u8 as usize]
                    ^ TE1[(t2 >> 16) as u8 as usize]
                    ^ TE2[(t3 >> 8) as u8 as usize]
                    ^ TE3[t0 as u8 as usize]
                    ^ rk[r + 5];
                s2 = TE0[(t2 >> 24) as u8 as usize]
                    ^ TE1[(t3 >> 16) as u8 as usize]
                    ^ TE2[(t0 >> 8) as u8 as usize]
                    ^ TE3[t1 as u8 as usize]
                    ^ rk[r + 6];
                s3 = TE0[(t3 >> 24) as u8 as usize]
                    ^ TE1[(t0 >> 16) as u8 as usize]
                    ^ TE2[(t1 >> 8) as u8 as usize]
                    ^ TE3[t2 as u8 as usize]
                    ^ rk[r + 7];

                r += 8;
            }

            let t0 = TE0[(s0 >> 24) as u8 as usize]
                ^ TE1[(s1 >> 16) as u8 as usize]
                ^ TE2[(s2 >> 8) as u8 as usize]
                ^ TE3[s3 as u8 as usize]
                ^ rk[52];
            let t1 = TE0[(s1 >> 24) as u8 as usize]
                ^ TE1[(s2 >> 16) as u8 as usize]
                ^ TE2[(s3 >> 8) as u8 as usize]
                ^ TE3[s0 as u8 as usize]
                ^ rk[53];
            let t2 = TE0[(s2 >> 24) as u8 as usize]
                ^ TE1[(s3 >> 16) as u8 as usize]
                ^ TE2[(s0 >> 8) as u8 as usize]
                ^ TE3[s1 as u8 as usize]
                ^ rk[54];
            let t3 = TE0[(s3 >> 24) as u8 as usize]
                ^ TE1[(s0 >> 16) as u8 as usize]
                ^ TE2[(s1 >> 8) as u8 as usize]
                ^ TE3[s2 as u8 as usize]
                ^ rk[55];

            let o0 = (((SBOX[(t0 >> 24) as u8 as usize] as u32) << 24)
                | ((SBOX[(t1 >> 16) as u8 as usize] as u32) << 16)
                | ((SBOX[(t2 >> 8) as u8 as usize] as u32) << 8)
                | (SBOX[t3 as u8 as usize] as u32))
                ^ rk[56];
            let o1 = (((SBOX[(t1 >> 24) as u8 as usize] as u32) << 24)
                | ((SBOX[(t2 >> 16) as u8 as usize] as u32) << 16)
                | ((SBOX[(t3 >> 8) as u8 as usize] as u32) << 8)
                | (SBOX[t0 as u8 as usize] as u32))
                ^ rk[57];
            let o2 = (((SBOX[(t2 >> 24) as u8 as usize] as u32) << 24)
                | ((SBOX[(t3 >> 16) as u8 as usize] as u32) << 16)
                | ((SBOX[(t0 >> 8) as u8 as usize] as u32) << 8)
                | (SBOX[t1 as u8 as usize] as u32))
                ^ rk[58];
            let o3 = (((SBOX[(t3 >> 24) as u8 as usize] as u32) << 24)
                | ((SBOX[(t0 >> 16) as u8 as usize] as u32) << 16)
                | ((SBOX[(t1 >> 8) as u8 as usize] as u32) << 8)
                | (SBOX[t2 as u8 as usize] as u32))
                ^ rk[59];

            [o0, o1, o2, o3]
        }

        pub(super) fn apply_keystream(&mut self, mut buf: &mut [u8]) {
            if buf.is_empty() {
                return;
            }
            if self.ks_pos < 16 {
                let p = self.ks_pos;
                let take = (16 - p).min(buf.len());
                for (b, &ks) in buf[..take].iter_mut().zip(&self.ks_buf[p..p + take]) {
                    *b ^= ks;
                }
                self.ks_pos = p + take;
                buf = &mut buf[take..];
                if buf.is_empty() {
                    return;
                }
            }

            let (chunks, rem) = buf.as_chunks_mut::<16>();
            for chunk in chunks {
                let k = self.next_block_words();
                xor_block_words(chunk, k);
            }

            if !rem.is_empty() {
                let k = self.next_block_words();
                write_block_be(&mut self.ks_buf, k);
                for (b, &ks) in rem.iter_mut().zip(self.ks_buf.iter()) {
                    *b ^= ks;
                }
                self.ks_pos = rem.len();
            }
        }

        pub(super) fn apply_dual_keystream(
            first: &mut Self,
            second: &mut Self,
            mut buf: &mut [u8],
        ) {
            if buf.is_empty() {
                return;
            }
            if first.ks_pos != second.ks_pos {
                first.apply_keystream(buf);
                second.apply_keystream(buf);
                return;
            }

            if first.ks_pos < 16 {
                let p = first.ks_pos;
                let take = (16 - p).min(buf.len());
                for ((b, &k1), &k2) in buf[..take]
                    .iter_mut()
                    .zip(&first.ks_buf[p..p + take])
                    .zip(&second.ks_buf[p..p + take])
                {
                    *b ^= k1 ^ k2;
                }
                first.ks_pos = p + take;
                second.ks_pos = p + take;
                buf = &mut buf[take..];
                if buf.is_empty() {
                    return;
                }
            }

            let (chunks, rem) = buf.as_chunks_mut::<16>();
            for chunk in chunks {
                let a = first.next_block_words();
                let b = second.next_block_words();
                xor_block_words(chunk, [a[0] ^ b[0], a[1] ^ b[1], a[2] ^ b[2], a[3] ^ b[3]]);
            }

            if !rem.is_empty() {
                let a = first.next_block_words();
                let b = second.next_block_words();
                write_block_be(&mut first.ks_buf, a);
                write_block_be(&mut second.ks_buf, b);
                for ((b, &k1), &k2) in rem
                    .iter_mut()
                    .zip(first.ks_buf.iter())
                    .zip(second.ks_buf.iter())
                {
                    *b ^= k1 ^ k2;
                }
                first.ks_pos = rem.len();
                second.ks_pos = rem.len();
            }
        }
    }
}

#[cfg(any(target_arch = "mips", test))]
use ttable::TTableAes256Ctr;

#[cfg(test)]
mod tests {
    use super::{Aes256Ctr, TTableAes256Ctr};

    // Сверка MIPS T-table реализации побайтно с `ctr::Ctr128BE<aes::Aes256>`
    // на границах блоков, переносе счётчика и совмещённом `apply_dual_keystream`.
    #[test]
    fn ttable_matches_reference_aes256_ctr_including_dual_and_carry() {
        let key1 = [0x42u8; 32];
        let iv1 = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xff, 0xff,
            0xff, 0xfe,
        ];
        let key2 = [0xa5u8; 32];
        let iv2 = [0x10u8; 16];

        let mut ref1 = Aes256Ctr::new(&key1, &iv1);
        let mut tt1 = TTableAes256Ctr::new(&key1, &iv1);

        let mut buf_ref = vec![0x5au8; 113];
        let mut buf_tt = buf_ref.clone();
        for &(start, end) in &[(0, 3), (3, 19), (19, 64), (64, 113)] {
            ref1.apply_keystream(&mut buf_ref[start..end]);
            tt1.apply_keystream(&mut buf_tt[start..end]);
        }
        assert_eq!(buf_ref, buf_tt);

        let mut ref_a = Aes256Ctr::new(&key1, &iv1);
        let mut ref_b = Aes256Ctr::new(&key2, &iv2);
        let mut tt_a = TTableAes256Ctr::new(&key1, &iv1);
        let mut tt_b = TTableAes256Ctr::new(&key2, &iv2);

        let mut dual_ref = vec![0xc3u8; 97];
        let mut dual_tt = dual_ref.clone();
        for &(start, end) in &[(0, 7), (7, 40), (40, 97)] {
            Aes256Ctr::apply_dual_keystream(&mut ref_a, &mut ref_b, &mut dual_ref[start..end]);
            TTableAes256Ctr::apply_dual_keystream(&mut tt_a, &mut tt_b, &mut dual_tt[start..end]);
        }
        assert_eq!(dual_ref, dual_tt);
    }
}
