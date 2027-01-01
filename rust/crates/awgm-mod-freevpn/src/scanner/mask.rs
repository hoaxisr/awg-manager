//! Подбор маскировки: наборы, кандидаты и мусорные пакеты.

use super::*;

/// Один прогон сканера с одной маскировкой.
#[derive(Debug, Default)]
pub struct MaskRun {
    pub awg: Option<AwgParams>,
    pub hits: Vec<Hit>,
    /// Лучший сервер из отброшенных только за площадку.
    pub fallback: Option<Hit>,
    /// Серверы, ответившие на рукопожатие: находки и всё отброшенное после него.
    answered: u32,
    scanned: u32,
}

impl MaskRun {
    fn on_event(&mut self, ev: &EngineEvent, params: &ScanParams, last: &BTreeSet<String>) {
        match ev.kind.as_str() {
            "progress" => self.scanned = ev.done,
            "done" => self.scanned = ev.scanned,
            "hit" if !ev.endpoint.trim().is_empty() => {
                self.answered += 1;
                upsert_hit(&mut self.hits, ev.to_hit(), params.max_hits as usize, last);
            }
            // `socket_error` — пакет не ушёл; остальные причины движок называет после рукопожатия.
            "reject" if ev.reason != "socket_error" => {
                self.answered += 1;
                self.keep_reject(ev, params);
            }
            _ => {}
        }
    }

    /// Запасной сервер — ответивший на ping и отброшенный только за площадку; остаётся самый
    /// быстрый. Площадку движок проверяет раньше страны и Telegram: страну сверяем здесь, а о
    /// Telegram у отброшенного ничего не известно — при `requireTelegram` запасного нет.
    fn keep_reject(&mut self, ev: &EngineEvent, params: &ScanParams) {
        let country_ok = params.allowed_countries.is_empty()
            || params
                .allowed_countries
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&ev.loc));
        if ev.reason == "colo_excluded"
            && ev.ping_ms > 0
            && country_ok
            && !params.require_tg
            && self.fallback.as_ref().is_none_or(|h| ev.ping_ms < h.ping_ms)
        {
            self.fallback = Some(ev.to_hit());
        }
    }

    /// Отвечал хоть один сервер.
    pub fn has_answers(&self) -> bool {
        self.answered > 0
    }

    /// Маскировка работает: ответила хотя бы пятая часть проверенных. Единичные ответы — рукопожатия,
    /// которые провайдер пропустил случайно.
    pub fn is_passing(&self) -> bool {
        self.has_answers() && self.answered.saturating_mul(5) >= self.scanned
    }

    /// Маскировка работает, и серверу есть что предложить.
    pub fn is_convincing(&self) -> bool {
        self.is_passing() && (!self.hits.is_empty() || self.fallback.is_some())
    }

    /// Прогон лучше `other`: убедительный, с находками, с запасным сервером, с большей долей
    /// ответивших — в этом порядке.
    fn beats(&self, other: &Self) -> bool {
        let rank = |r: &Self| (r.is_convincing(), !r.hits.is_empty(), r.fallback.is_some());
        let share = |a: &Self, b: &Self| {
            u64::from(a.answered) * u64::from(b.scanned.max(b.answered).max(1))
        };
        (rank(self), share(self, other)) > (rank(other), share(other, self))
    }
}

/// Прогоны одного поиска. Находки разных маскировок не смешиваются: сервер, найденный с одной,
/// с другой может не ответить.
#[derive(Debug, Default)]
pub struct MaskSearch {
    /// Маскировка первого прогона — с которой подбор начинали.
    base: Option<AwgParams>,
    best: MaskRun,
    current: MaskRun,
    /// Эти серверы — после всех остальных находок.
    last: BTreeSet<String>,
}

impl MaskSearch {
    pub fn put_last(&mut self, servers: BTreeSet<String>) {
        self.last = servers;
    }

    /// Начинает прогон с маскировкой `awg`.
    pub fn begin(&mut self, awg: Option<AwgParams>) {
        if self.base.is_none() {
            self.base.clone_from(&awg);
        }
        let run = MaskRun {
            awg,
            ..MaskRun::default()
        };
        let done = std::mem::replace(&mut self.current, run);
        if done.beats(&self.best) {
            self.best = done;
        }
    }

    pub fn on_event(&mut self, ev: &EngineEvent, params: &ScanParams) {
        self.current.on_event(ev, params, &self.last);
    }

    pub fn current(&self) -> &MaskRun {
        &self.current
    }

    /// Маскировка лучшего прогона, если её нашёл подбор, а не дал первый прогон.
    pub fn picked(&self) -> Option<&AwgParams> {
        let won = self.winner().awg.as_ref();
        won.filter(|_| won != self.base.as_ref())
    }

    /// Лучший прогон на этот момент.
    pub fn winner(&self) -> &MaskRun {
        if self.current.beats(&self.best) {
            &self.current
        } else {
            &self.best
        }
    }
}

/// Профили, которые перебирает подбор маскировки: все генераторы с мусором [`WARP_JUNK`], кроме
/// уже испробованного сочетания. Тот же профиль с другим мусором испробованным не считается.
pub fn adaptive_profiles_for(base_awg: &AwgParams) -> Vec<&'static str> {
    let junk = (base_awg.jc, base_awg.jmin, base_awg.jmax);
    GENERATED_PROFILES
        .into_iter()
        .filter(|p| *p != base_awg.signature_profile || junk != WARP_JUNK)
        .collect()
}

/// Кандидат подбора маскировки: профиль с готовой сигнатурой и мусором [`WARP_JUNK`].
pub fn adaptive_candidate(profile: &str, base_awg: &AwgParams) -> Result<AwgParams, FreeVpnError> {
    ensure_signature(merge_preserved_awg3(
        AwgParams {
            signature_profile: profile.to_owned(),
            ..AwgParams::default()
        },
        base_awg,
    ))
}

/// `(Jc, Jmin, Jmax)` из `salt`. Jc — не меньше 8: почему, см. [`WARP_JUNK`].
fn random_junk(salt: u64) -> (u16, u16, u16) {
    let mut state = salt ^ 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let jc = 8 + (next_u64() % 5) as u16;
    let jmin = 10 + (next_u64() % 41) as u16;
    let span = 20 + (next_u64() % 81) as u16;
    (jc, jmin, jmin + span)
}

/// Генерирует кандидата маскировки AWG для одной попытки `find-junk`: `none` и `custom` (B26) или
/// вид-генератор, который подбор `auto` назначил попытке (B89).
pub fn generate_find_junk_candidate(
    i1_profile: &str,
    base_awg: &AwgParams,
    salt: u64,
) -> Result<(AwgParams, String), FreeVpnError> {
    let (jc, jmin, jmax) = random_junk(salt);
    let cand = if i1_profile == "custom" {
        if base_awg.i1.trim().is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "для режима custom сначала задайте сигнатуру I1 в настройках маскировки".to_owned(),
            ));
        }
        AwgParams {
            signature_profile: "custom".to_owned(),
            jc,
            jmin,
            jmax,
            i1: base_awg.i1.clone(),
            i2: base_awg.i2.clone(),
            i3: base_awg.i3.clone(),
            i4: base_awg.i4.clone(),
            i5: base_awg.i5.clone(),
            timing_jitter: false,
            content_padding: String::new(),
            random_trailers: false,
            disable_cookies: false,
        }
    } else if GENERATED_PROFILES.contains(&i1_profile) {
        AwgParams {
            jc,
            jmin,
            jmax,
            ..adaptive_candidate(i1_profile, base_awg)?
        }
    } else {
        AwgParams {
            signature_profile: "none".to_owned(),
            jc,
            jmin,
            jmax,
            ..AwgParams::default()
        }
    };
    let valid = validate_awg_params(cand)?;
    let profile = valid.signature_profile.clone();
    Ok((valid, profile))
}
