//! Параметры AWG нового сервера (B11). Случайность — параметром.
#![cfg_attr(not(test), expect(dead_code, reason = "потребитель — М3"))]

use std::io::{self, Read};

use awgm_proto::tunnel::AwgParams;

use crate::data::Mode;
use crate::keys;

/// Число из `low..=high`; смещение от остатка на таких диапазонах неразличимо.
fn pick(random: &mut impl Read, low: u32, high: u32) -> io::Result<u32> {
    let mut b = [0; 4];
    random.read_exact(&mut b)?;
    Ok(low + u32::from_le_bytes(b) % (high - low + 1))
}

pub fn generate(mode: Mode, random: &mut impl Read) -> io::Result<AwgParams> {
    let mut p = AwgParams {
        // Фильтр провайдера пропускает рукопожатие после семи и более пакетов (2.22.2).
        jc: pick(random, 8, 10)?,
        jmin: pick(random, 64, 128)?,
        jmax: pick(random, 256, 512)?,
        // `S1 + 56 ≠ S2` держат сами диапазоны.
        s1: pick(random, 15, 32)?,
        s2: pick(random, 15, 32)?,
        ..AwgParams::default()
    };
    match mode {
        Mode::V2 => {
            p.s3 = pick(random, 8, 24)?;
            p.s4 = pick(random, 6, 18)?;
            // Четыре отрезка в разных четвертях u32: не пересекаются по построению.
            let bases = [100_000_000, 1_200_000_000, 2_400_000_000, 3_600_000_000u32];
            for (header, base) in [&mut p.h1, &mut p.h2, &mut p.h3, &mut p.h4].into_iter().zip(bases) {
                let start = base + pick(random, 0, 4_000_000)?;
                *header = format!("{start}-{}", start + pick(random, 100_000, 500_000)?);
            }
        }
        Mode::V31 => {
            // Nonce защиты заголовков — из первых 12 байт паддинга: каждый S ≥ 12; сам заголовок
            // шифруется, поэтому H — 1…4 (стенд 5.02.B.1).
            p.s3 = pick(random, 12, 24)?;
            p.s4 = pick(random, 12, 18)?;
            [p.h1, p.h2, p.h3, p.h4] = ["1", "2", "3", "4"].map(str::to_owned);
            p.header_protection_key = keys::secret(random)?;
            p.random_trailers = true;
        }
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_proto::asc::{check_awg, has_awg3};

    /// xorshift64*: повторяемая случайность по зерну.
    struct Seed(u64);

    impl Read for Seed {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            for b in out.iter_mut() {
                self.0 ^= self.0 >> 12;
                self.0 ^= self.0 << 25;
                self.0 ^= self.0 >> 27;
                *b = (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
            }
            Ok(out.len())
        }
    }

    fn range(h: &str) -> (u32, u32) {
        let (a, b) = h.split_once('-').expect("диапазон");
        (a.parse().expect("число"), b.parse().expect("число"))
    }

    // Мутации: пределы Jc/J*/S* шире; соседние основания H сближены; `S` 3.1 с 6; ключ защиты не
    // задаётся; H в 2.0 одиночные: красный.
    #[test]
    fn ascgen_b11_stays_in_limits_on_1000_seeds() {
        for seed in 1..=1000u64 {
            for mode in [Mode::V2, Mode::V31] {
                let p = generate(mode, &mut Seed(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15))).expect("случайность есть");
                check_awg(&p).unwrap_or_else(|e| panic!("зерно {seed}: {e}"));
                assert!((8..=10).contains(&p.jc) && (64..=128).contains(&p.jmin) && (256..=512).contains(&p.jmax), "{seed}");
                assert!((15..=32).contains(&p.s1) && (15..=32).contains(&p.s2) && p.s1 + 56 != p.s2, "{seed}");
                match mode {
                    Mode::V2 => {
                        assert!((8..=24).contains(&p.s3) && (6..=18).contains(&p.s4) && !has_awg3(&p), "{seed}");
                        let h = [&p.h1, &p.h2, &p.h3, &p.h4].map(|h| range(h));
                        assert!(h.iter().all(|(a, b)| a < b) && h.windows(2).all(|w| w[0].1 < w[1].0), "{seed}: {h:?}");
                    }
                    Mode::V31 => {
                        assert!([p.s1, p.s2, p.s3, p.s4].iter().all(|s| *s >= 12) && p.s3 <= 24 && p.s4 <= 18, "{seed}");
                        assert_eq!((&*p.h1, &*p.h2, &*p.h3, &*p.h4), ("1", "2", "3", "4"));
                        assert!(awgm_proto::keys::is_key(&p.header_protection_key) && p.random_trailers, "{seed}");
                    }
                }
            }
        }
    }

    // Мутация: ошибка источника проглочена (нули вместо случайности) → красный.
    #[test]
    fn ascgen_b11_refuses_without_randomness() {
        assert!(generate(Mode::V2, &mut [0u8; 8].as_slice()).is_err());
    }
}
