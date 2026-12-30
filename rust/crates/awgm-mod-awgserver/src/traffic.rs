//! Накопленный трафик клиента (B30): итог = база + живой счётчик. Только в памяти.

/// Счётчик одного направления. База не хранится отдельно: `total` — это база + `seen`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counter {
    pub total: u64,
    /// Последнее увиденное живое значение.
    seen: u64,
}

impl Counter {
    /// Живой меньше увиденного — счётчик обнулился (кем — не важно), и весь он новый.
    pub fn observe(self, live: u64) -> Counter {
        let grown = live.checked_sub(self.seen).unwrap_or(live);
        Counter { total: self.total.saturating_add(grown), seen: live }
    }

    /// «Сбросить счётчик»: итог с нуля, увиденное остаётся.
    pub fn reset(self) -> Counter {
        Counter { total: 0, ..self }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Traffic {
    pub rx: Counter,
    pub tx: Counter,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(live: &[u64]) -> Counter {
        live.iter().fold(Counter::default(), |c, l| c.observe(*l))
    }

    // Таблица спеки 20.12. Мутации: итог = живой; обнуление не замечено (`saturating_sub`); прибавляется
    // живой целиком, а не прирост; сброс забывает увиденное: красный.
    #[test]
    fn traffic_b30_total_survives_zeroing() {
        // Рост.
        assert_eq!(seen(&[10, 25]).total, 25);
        // Обнуление: увиденное уходит в базу, новый счётчик — сверху.
        assert_eq!(seen(&[10, 25, 4]).total, 29);
        assert_eq!(seen(&[10, 25, 0, 4]).total, 29);
        // Операция, которая счётчик не обнулила: чтение перед ней и после — без удвоения.
        assert_eq!(seen(&[25, 25, 25]).total, 25);
        // Сброс: итог 0, дальше только прирост.
        let reset = seen(&[25]).reset();
        assert_eq!((reset.total, reset.observe(30).total), (0, 5));
        // Сброс → обнуление.
        assert_eq!(reset.observe(0).observe(7).total, 7);
    }
}
