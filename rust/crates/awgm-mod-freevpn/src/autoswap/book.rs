//! Очередь автозамены и эпизоды туннелей.

use super::*;
use super::rekey::KeyTrial;

/// Редкий поиск — раз в столько серий провалов (≈ 9 минут при проверке раз в 30 с).
pub const SPARSE_EVERY: u32 = 6;
/// Столько поставленных и не заработавших серверов подряд — дальше поиск редкий.
pub const BAD_SWAPS_MAX: u32 = 3;
/// Столько пустых поисков подряд — дальше поиск редкий.
const EMPTY_MAX: u32 = 2;
/// Столько последних поставленных серверов помнит обрыв: за дни редких поисков их набрались бы сотни.
const TRIED_MAX: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Search {
    /// Первый поиск обрыва: короткий, чтобы связь вернулась быстрее.
    Fast,
    /// Короткий ничего не нашёл.
    Full,
    /// Редкий и маленький: серверов, похоже, нет ни одного.
    Short,
}

impl Search {
    /// Сколько серверов проверить.
    pub fn candidates(self) -> u32 {
        match self {
            Search::Fast => 400,
            Search::Full => 1500,
            Search::Short => 150,
        }
    }

    /// Подбирать ли маскировку, если с нынешней серверы не отвечают.
    pub fn masking(self) -> bool {
        self != Search::Short
    }
}

/// Чем кончилась операция автоподмены.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Ended {
    /// Сервер поставлен. Работает ли он, скажет проверка туннеля.
    Swapped,
    /// Ни одного годного сервера.
    Empty,
    /// Cloudflare не принимает ключ туннеля, а новый получить не удалось. Счёт — как у пустого поиска:
    /// иначе регистрация повторялась бы с каждой серией провалов.
    #[serde(rename = "failed")]
    NoKey,
    /// Сервер работает, а заметно быстрее не нашлось (B88): оставлен он.
    NotFaster,
    Cancelled,
    /// Отказ процесса поиска или ядра — о серверах он ничего не говорит.
    Failed,
}

/// Обрыв одного туннеля: от первой серии провалов до успешной проверки.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Episode {
    /// Пустых поисков.
    pub(super) empty: u32,
    /// Поставленных серверов, которые не заработали.
    pub(super) bad_swaps: u32,
    /// Серий с последнего поиска — для редкого.
    skipped: u32,
    /// Последний из `servers` поставлен автоподменой, итога ещё нет.
    pub(super) awaiting: bool,
    /// Сервер, о котором обрыв, и те, что операция ставит вместо него. Другого адреса у туннеля быть не
    /// может: его вписал человек.
    pub(super) servers: Vec<String>,
    /// Серверы, которые за этот обрыв уже ставили.
    pub(super) tried: Vec<String>,
    /// Код последней неудачи, о которой сказано в журнале.
    logged: Option<&'static str>,
    /// Ключом самого туннеля уже искали, пока связь была: этот поиск её рвёт.
    own_key: bool,
    /// Свободного ключа нет, а ключом туннеля искать больше нельзя: поисков не будет.
    halted: bool,
    /// Был повод начать счёт заново ([`Book::renew`]): следующая серия провалов — первая.
    pub(super) renewed: bool,
    pub(super) trial: KeyTrial,
    /// Обрыва нет: сервер ищется или поставлен из-за задержки, мс (B87).
    pub(super) slow: Option<u32>,
}

impl Episode {
    pub(super) fn at(server: &str) -> Self {
        Self { servers: vec![server.to_owned()], ..Self::default() }
    }

    fn remember(&mut self, server: &str) {
        if !self.tried.iter().any(|t| t == server) {
            self.tried.push(server.to_owned());
            let extra = self.tried.len().saturating_sub(TRIED_MAX);
            self.tried.drain(..extra);
        }
    }

    /// `bad_swaps` — с учётом того сервера, чей итог сейчас решается.
    fn sparse(&self, bad_swaps: u32) -> bool {
        bad_swaps >= BAD_SWAPS_MAX || self.empty >= EMPTY_MAX
    }

    fn search(&self) -> Search {
        if self.sparse(self.bad_swaps) {
            Search::Short
        } else if self.empty > 0 {
            Search::Full
        } else {
            Search::Fast
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Active {
    id: String,
    /// Операция дошла до записи: состояние проверки — уже не о прежнем сервере.
    placed: bool,
    /// Ключ для поиска выбран.
    keyed: bool,
}

/// Обрывы и очередь туннелей: ищет один исполнитель, туннели — по одному. Счёт — по сериям провалов
/// из ядра, своих часов здесь нет.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    pub(super) episodes: BTreeMap<String, Episode>,
    pub(super) queue: VecDeque<String>,
    active: Option<Active>,
    /// Туннели с пределом попыток и их ключи ([`Book::limit`]).
    pub(super) limited: BTreeMap<String, String>,
}

impl Book {
    pub(super) fn is_busy(&self, id: &str) -> bool {
        self.is_active(id) || self.is_queued(id)
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.id == id)
    }

    pub fn is_queued(&self, id: &str) -> bool {
        self.queue.iter().any(|q| q == id)
    }

    /// Обрывов нет.
    pub fn is_empty(&self) -> bool {
        self.episodes.is_empty()
    }

    pub fn has_episode(&self, id: &str) -> bool {
        self.episodes.contains_key(id)
    }

    /// Дошла ли операция туннеля до записи.
    pub(super) fn is_placed(&self, id: &str) -> bool {
        self.active.as_ref().is_some_and(|a| a.id == id && a.placed)
    }

    /// Сверяет обрыв с нынешним сервером туннеля; `false` — такого модуль не ставил. `idle` — модуль ничего
    /// не пишет: адрес окончательный.
    pub fn follow(&mut self, id: &str, server: &str, idle: bool) -> bool {
        let Some(ep) = self.episodes.get_mut(id) else {
            return true;
        };
        if !ep.servers.iter().any(|s| s == server) {
            return false;
        }
        if idle {
            // Ждали итога другого сервера, а он не встал: смена негодная, но итога у неё не будет.
            if ep.awaiting && ep.servers.last().is_some_and(|s| s != server) {
                ep.awaiting = false;
                ep.bad_swaps += 1;
            }
            ep.servers = vec![server.to_owned()];
        }
        true
    }

    /// Операция сейчас сменит `old` на `new`. `false` — нельзя: обрыва больше нет либо сервер не тот, что
    /// она оставила, — его сменил человек.
    pub fn placing(&mut self, id: &str, old: &str, new: &str) -> bool {
        let Some(active) = self.active.as_mut().filter(|a| a.id == id) else {
            return false;
        };
        let Some(ep) = self.episodes.get_mut(id) else {
            return false;
        };
        if ep.servers.last().is_none_or(|s| s != old) {
            return false;
        }
        active.placed = true;
        ep.servers.push(new.to_owned());
        ep.trial.placing(new);
        true
    }

    /// Ядро сервер не приняло: туннель на прежнем, а о новом это ничего не говорит.
    pub fn not_placed(&mut self, id: &str) {
        if self.is_active(id)
            && let Some(ep) = self.episodes.get_mut(id)
        {
            ep.servers.pop();
        }
    }

    /// Серия провалов туннеля с сервером `server`; ответ — итог прежней подмены, если он ждал. Уже ищется
    /// или ждёт очереди — не считается. Поиск сервера быстрее ему уступает.
    pub fn failed(&mut self, id: &str, server: &str) -> Option<Verdict> {
        if self.is_seeking_faster(id) {
            self.forget(id);
        }
        if self.is_busy(id) {
            return None;
        }
        let limited = self.limited.contains_key(id);
        let ep = self.episodes.entry(id.to_owned()).or_insert_with(|| Episode::at(server));
        let verdict = std::mem::take(&mut ep.awaiting).then_some(Verdict::NotWorking);
        if ep.slow.is_some() {
            // Сервер поставлен из-за задержки: обрыв с него только начинается.
            *ep = Episode::at(server);
        } else if verdict.is_some() {
            ep.bad_swaps += 1;
        }
        ep.start_over();
        ep.skipped = (ep.skipped + 1).min(SPARSE_EVERY);
        let due = if limited { !ep.is_spent() } else { !ep.sparse(ep.bad_swaps) || ep.skipped == SPARSE_EVERY };
        if due {
            self.queue.push_back(id.to_owned());
        }
        verdict
    }

    /// Поиск выбрал ключ: `own` — самого туннеля, `link` — связь у обрыва есть (`skipped_place`,
    /// `not_warp`). Ключом туннеля связь рвётся, и за обрыв с рабочей связью так ищут один раз: `false` —
    /// уже искали, поиска нет. `next_in` пуст с этого единственного поиска, пока не найдётся свободный ключ.
    pub fn key_turn(&mut self, id: &str, own: bool, link: bool) -> bool {
        let Some(ep) = self.episodes.get_mut(id) else {
            return true;
        };
        ep.halted = own && link;
        let refused = ep.halted && ep.own_key;
        ep.own_key |= ep.halted;
        if let Some(active) = self.active.as_mut().filter(|a| a.id == id) {
            active.keyed = !refused;
        }
        !refused
    }

    /// Поиска, скорее всего, не будет: свободного ключа в прошлый раз не было, а нынешняя операция его ещё
    /// не нашла. Человеку о ней не говорят, иначе «ищем» мигало бы на каждой серии провалов.
    pub fn is_quiet(&self, id: &str) -> bool {
        self.episodes.get(id).is_some_and(|ep| ep.halted)
            && !self.active.as_ref().is_some_and(|a| a.id == id && a.keyed)
    }

    /// Проверка прошла: обрыв кончился.
    pub fn recovered(&mut self, id: &str) -> Option<Verdict> {
        self.queue.retain(|q| q != id);
        let ep = self.episodes.remove(id)?;
        ep.awaiting.then_some(Verdict::Works)
    }

    /// Следующий туннель на поиск: id, размер поиска, серверы, которых не брать.
    pub fn start_next(&mut self) -> Option<(String, Search, Vec<String>)> {
        if self.active.is_some() {
            return None;
        }
        let id = self.queue.pop_front()?;
        // Кого в очереди нет, у того нет и обрыва.
        let ep = self.episodes.get(&id)?;
        let next = (id.clone(), ep.search(), ep.tried.clone());
        self.active = Some(Active { id, placed: false, keyed: false });
        Some(next)
    }

    /// Поиск кончился. Отмена и отказ до записи счёта не меняют: следующая серия повторит тот же поиск.
    /// Отказ после записи — негодная смена, пока проверка не скажет обратного: ядро, которое не применяет
    /// ни одной правки, иначе получало бы новую с каждой серией.
    pub fn ended(&mut self, id: &str, e: Ended) {
        if !self.is_active(id) {
            return;
        }
        self.active = None;
        let Some(ep) = self.episodes.get_mut(id) else {
            return;
        };
        // Обрыва не было. Ждёт ли итога поставленный сервер, скажет история (`awaits`).
        if ep.slow.is_some() {
            self.episodes.remove(id);
            return;
        }
        for server in ep.servers.clone().iter().skip(1) {
            ep.remember(server);
        }
        match e {
            Ended::Swapped | Ended::Failed if ep.servers.len() > 1 => {
                ep.awaiting = true;
                ep.skipped = 0;
            }
            Ended::Empty | Ended::NoKey => {
                ep.empty += 1;
                ep.skipped = 0;
            }
            Ended::Swapped | Ended::NotFaster | Ended::Cancelled | Ended::Failed => {}
        }
    }

    /// Сервер `endpoint` поставлен автоподменой и ждёт итога. Говорит об этом история смен: операция
    /// могла не успеть — запись дошла уже после отмены, либо модуль перезапущен. `slow` — поставлен из-за
    /// задержки.
    pub fn awaits(&mut self, id: &str, endpoint: &str, slow: Option<u32>) {
        let ep = self.episodes.entry(id.to_owned()).or_insert_with(|| Episode { slow, ..Episode::at(endpoint) });
        ep.awaiting = true;
        ep.remember(endpoint);
    }

    /// Нужна ли строка журнала о неудаче: одна и та же повторяется с каждой серией провалов, пока
    /// туннель лежит.
    pub fn is_news(&mut self, id: &str, code: &'static str) -> bool {
        self.episodes.get_mut(id).is_none_or(|ep| ep.logged.replace(code) != Some(code))
    }

    /// Туннеля нет, он выключен, либо сервер сменил пользователь.
    pub fn forget(&mut self, id: &str) {
        self.queue.retain(|q| q != id);
        self.episodes.remove(id);
        if self.is_active(id) {
            self.active = None;
        }
    }

    /// Оставляет только туннели, для которых `keep` — `true`.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.queue.retain(|id| keep(id));
        self.episodes.retain(|id, _| keep(id));
        self.active = self.active.take().filter(|a| keep(&a.id));
    }

    /// Через сколько серий провалов начнётся следующий поиск; `None` — обрыва нет, поиск уже идёт или
    /// ждёт очереди либо искать нечем (`key_turn`, `is_spent`).
    pub fn next_in(&self, id: &str) -> Option<u32> {
        if self.is_busy(id) || self.is_spent(id) {
            return None;
        }
        let ep = self.episodes.get(id).filter(|ep| !ep.halted)?;
        if !ep.renewed && ep.sparse(ep.bad_swaps + u32::from(ep.awaiting)) {
            Some((SPARSE_EVERY - ep.skipped).max(1))
        } else {
            Some(1)
        }
    }
}
