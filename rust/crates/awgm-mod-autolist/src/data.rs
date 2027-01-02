//! Файл данных (B12–B15): настройки, добавленные домены и «Не предлагать». Найденного здесь нет: оно только в памяти.

use serde::{Deserialize, Serialize};

use crate::domain::Domain;

/// Версия схемы файла данных; совпадает с `schema` манифеста.
pub const SCHEMA: u32 = 1;
/// Добавленных доменов: столько читает сосед (MODULES.md §1).
pub const ADDED_MAX: usize = 2000;
pub const HIDDEN_MAX: usize = 1000;
/// Столько доменов за час модуль добавляет сам.
pub const HOURLY: usize = 50;
const HOUR: u64 = 3600;

/// Что делать с сайтом, который открывается только через выход.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Показать и ждать человека.
    #[default]
    Ask,
    /// Добавить сразу.
    Add,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Added {
    pub domain: Domain,
    /// Секунды Unix.
    pub at: u64,
    /// Добавил модуль, а не человек.
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Hidden {
    pub domain: Domain,
    pub at: u64,
    /// Вписан человеком, а не скрыт из найденных.
    pub by_hand: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Data {
    /// Сверяет `awgm_store::load`; правке недоступна.
    schema: u32,
    pub enabled: bool,
    pub mode: Mode,
    pub added: Vec<Added>,
    pub hidden: Vec<Hidden>,
}

impl Default for Data {
    fn default() -> Data {
        Data { schema: SCHEMA, enabled: false, mode: Mode::Ask, added: Vec::new(), hidden: Vec::new() }
    }
}

/// Список полон; значение — его предел.
#[derive(Debug, PartialEq, Eq)]
pub struct Full(pub usize);

impl Data {
    /// Запись, по которой домен уже идёт через выход.
    pub fn added_over(&self, domain: &Domain) -> Option<&Added> {
        self.added.iter().find(|a| a.domain.covers(domain))
    }

    pub fn hides(&self, domain: &Domain) -> bool {
        self.hidden.iter().any(|h| h.domain.covers(domain))
    }

    /// Сколько доменов модуль добавил сам за последний час. Часы роутера могли перевести — считается и в будущее.
    pub fn auto_last_hour(&self, now: u64) -> usize {
        self.added.iter().filter(|a| a.auto && a.at.abs_diff(now) < HOUR).count()
    }

    /// B12: домены, выбранные человеком. Его слово новее прежнего «Не предлагать» о том же домене.
    pub fn add(&mut self, domains: &[Domain], now: u64) -> Result<(), Full> {
        for domain in domains {
            self.hidden.retain(|h| h.domain != *domain);
            self.insert(domain, false, now)?;
        }
        Ok(())
    }

    /// B14: домен, который проверил модуль. Пока шла проверка, человек мог передумать: решает то, что записано сейчас.
    /// `false` — не добавлен.
    pub fn add_found(&mut self, domain: &Domain, now: u64) -> bool {
        self.enabled
            && self.mode == Mode::Add
            && !self.hides(domain)
            && self.auto_last_hour(now) < HOURLY
            && self.insert(domain, true, now).is_ok()
    }

    /// Поддомены нового домена уходят: он действует и на них.
    fn insert(&mut self, domain: &Domain, auto: bool, now: u64) -> Result<(), Full> {
        if self.added_over(domain).is_some() {
            return Ok(());
        }
        self.added.retain(|a| !domain.covers(&a.domain));
        if self.added.len() >= ADDED_MAX {
            return Err(Full(ADDED_MAX));
        }
        self.added.push(Added { domain: domain.clone(), at: now, auto });
        Ok(())
    }

    /// B13: снова напрямую. Когда модуль добавляет сам, убранное он вернул бы — поэтому оно уходит в «Не предлагать».
    pub fn remove(&mut self, domains: &[Domain], now: u64) -> Result<(), Full> {
        let was = self.added.len();
        self.added.retain(|a| !domains.contains(&a.domain));
        if self.mode == Mode::Add && self.added.len() != was { self.hide(domains, false, now) } else { Ok(()) }
    }

    /// B15.
    pub fn hide(&mut self, domains: &[Domain], by_hand: bool, now: u64) -> Result<(), Full> {
        for domain in domains.iter() {
            if self.hides(domain) {
                continue;
            }
            self.hidden.retain(|h| !domain.covers(&h.domain));
            if self.hidden.len() >= HIDDEN_MAX {
                return Err(Full(HIDDEN_MAX));
            }
            self.hidden.push(Hidden { domain: domain.clone(), at: now, by_hand });
        }
        Ok(())
    }

    pub fn unhide(&mut self, domains: &[Domain]) {
        self.hidden.retain(|h| !domains.contains(&h.domain));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn d(s: &str) -> Domain {
        Domain::parse(s).unwrap()
    }

    fn added(data: &Data) -> Vec<(&str, bool)> {
        data.added.iter().map(|a| (a.domain.as_str(), a.auto)).collect()
    }

    fn hidden(data: &Data) -> Vec<(&str, bool)> {
        data.hidden.iter().map(|h| (h.domain.as_str(), h.by_hand)).collect()
    }

    fn adding() -> Data {
        Data { enabled: true, mode: Mode::Add, ..Data::default() }
    }

    // B12. Мутации: покрытый домен — второй записью; поддомены остаются рядом; предела нет; «Не предлагать» о том же
    // домене остаётся или уходит и о родителе → красный.
    #[test]
    fn data_b12_a_domain_goes_with_what_is_below() {
        let mut data = Data::default();
        data.hide(&[d("a.example.com"), d("example.org")], true, NOW).unwrap();
        data.add(&[d("a.example.com"), d("b.example.com"), d("x.example.org")], NOW).unwrap();
        assert_eq!(hidden(&data), [("example.org", true)]);
        data.add(&[d("example.com"), d("c.example.com")], NOW + 1).unwrap();
        assert_eq!(added(&data), [("x.example.org", false), ("example.com", false)]);
        assert_eq!(data.added[1].at, NOW + 1);
        assert_eq!(data.added_over(&d("deep.a.example.com")).unwrap().at, NOW + 1);

        let mut data = Data::default();
        let many: Vec<Domain> = (0..ADDED_MAX).map(|n| d(&format!("s{n}.example.com"))).collect();
        data.add(&many, NOW).unwrap();
        assert_eq!(data.add(&[d("other.example.net")], NOW), Err(Full(ADDED_MAX)));
        // Место освобождают сами поддомены.
        data.add(&[d("example.com")], NOW).unwrap();
        assert_eq!(added(&data), [("example.com", false)]);
    }

    // B13. Мутации: при «Добавлять сразу» убранное не скрыто; при «Спрашивать» — скрыто; чужой домен скрыт → красный.
    #[test]
    fn data_b13_removed_does_not_come_back_by_itself() {
        for (mode, want) in [(Mode::Ask, &[][..]), (Mode::Add, &[("a.example.com", false)][..])] {
            let mut data = Data { mode, ..Data::default() };
            data.add(&[d("a.example.com"), d("b.example.com")], NOW).unwrap();
            data.remove(&[d("a.example.com")], NOW).unwrap();
            data.remove(&[d("none.example.com")], NOW).unwrap();
            assert_eq!((added(&data), hidden(&data)), (vec![("b.example.com", false)], want.to_vec()), "{mode:?}");
        }
    }

    // B14. Мутации: снято любое условие; 51-й за час добавлен; добавленное человеком считается; час не сдвигается;
    // переведённые назад часы снимают предел → красный.
    #[test]
    fn data_b14_adds_itself_at_most_fifty_an_hour() {
        let site = d("forum.example.com");
        for data in [Data { enabled: false, ..adding() }, Data { mode: Mode::Ask, ..adding() }] {
            assert!(!data.clone().add_found(&site, NOW), "{data:?}");
        }
        let mut data = adding();
        data.hide(&[d("example.com")], true, NOW).unwrap();
        assert!(!data.add_found(&site, NOW));
        data.unhide(&[d("example.com")]);
        data.add(&[d("hand.example.org")], NOW).unwrap();
        for n in 0..HOURLY {
            assert!(data.add_found(&d(&format!("s{n}.example.com")), NOW + n as u64), "{n}");
        }
        assert!(!data.add_found(&site, NOW + HOUR - 1));
        assert!(!data.add_found(&site, NOW - 100));
        assert_eq!(data.auto_last_hour(NOW + HOUR - 1), 50);
        assert!(data.add_found(&site, NOW + HOUR));
        assert_eq!((data.added.len(), added(&data)[51]), (52, ("forum.example.com", true)));
    }

    // B15. Мутации: поддомен скрытого — второй записью; предела нет; снимается не тот домен → красный.
    #[test]
    fn data_b15_hidden_covers_what_is_below() {
        let mut data = Data::default();
        data.hide(&[d("a.example.com")], false, NOW).unwrap();
        data.hide(&[d("example.com"), d("b.example.com"), d("example.net")], true, NOW).unwrap();
        assert_eq!(hidden(&data), [("example.com", true), ("example.net", true)]);
        assert!(data.hides(&d("c.example.com")) && !data.hides(&d("example.org")));
        data.unhide(&[d("example.com"), d("a.example.net")]);
        assert_eq!(hidden(&data), [("example.net", true)]);
        let many: Vec<Domain> = (0..HIDDEN_MAX).map(|n| d(&format!("s{n}.example.com"))).collect();
        assert_eq!(data.hide(&many, true, NOW), Err(Full(HIDDEN_MAX)));
    }

    // Файл: незнакомое поле и негодный домен — отказ без самого домена в тексте. Мутация: проверка снята → красный.
    #[test]
    fn data_file_refuses_a_bad_domain_without_naming_it() {
        let mut data = adding();
        data.add_found(&d("a.example.com"), NOW);
        data.hide(&[d("b.example.com")], true, NOW).unwrap();
        let text = serde_json::to_string(&data).unwrap();
        assert_eq!(serde_json::from_str::<Data>(&text).unwrap(), data);
        let bad = text.replace("a.example.com", "SECRET host");
        let e = serde_json::from_str::<Data>(&bad).unwrap_err().to_string();
        assert!(e.contains("негодный домен") && !e.contains("SECRET"), "{e}");
    }
}
