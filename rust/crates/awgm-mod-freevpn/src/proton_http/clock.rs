//! Ожидание по настенным часам: `timerfd` с отменой при переводе времени.

// ── Фоновая задача продления и `timerfd` по `CLOCK_REALTIME` ───────────────

/// Безопасная верхняя граница `tv_sec` для `CLOCK_REALTIME` (ниже `KTIME_MAX ≈ 292 года`).
#[cfg(target_os = "linux")]
const KTIME_SAFE_MAX_SECS: i64 = 4_102_444_800; // 2100-01-01T00:00:00Z
/// Дальний рубеж для отслеживания перевода часов назад (`TFD_TIMER_CANCEL_ON_SET`),
/// когда `cert_refresh_unix <= now` и будущего дедлайна нет.
#[cfg(target_os = "linux")]
const CLOCK_WATCH_HORIZON_SECS: i64 = 365 * 86_400;

#[cfg(target_os = "linux")]
trait TimespecField: Copy {
    const MAX_SEC: i64;
    fn from_i64_clamped(val: i64, max_i64: i64) -> Self;
}

#[cfg(target_os = "linux")]
impl TimespecField for i64 {
    const MAX_SEC: i64 = KTIME_SAFE_MAX_SECS;
    fn from_i64_clamped(val: i64, max_i64: i64) -> Self {
        val.clamp(0, max_i64)
    }
}

#[cfg(target_os = "linux")]
impl TimespecField for i32 {
    const MAX_SEC: i64 = i32::MAX as i64;
    fn from_i64_clamped(val: i64, max_i64: i64) -> Self {
        val.clamp(0, max_i64.min(i64::from(i32::MAX))) as i32
    }
}

#[cfg(target_os = "linux")]
fn set_timespec_field<T: TimespecField>(dst: &mut T, val: i64, max_i64: i64) {
    *dst = T::from_i64_clamped(val, max_i64);
}

#[cfg(target_os = "linux")]
fn timespec_max_sec<T: TimespecField>(_: &T) -> i64 {
    T::MAX_SEC
}

/// Вычисляет целевой `tv_sec` для `TFD_TIMER_CANCEL_ON_SET` при `cert_refresh_unix <= now`.
/// Возвращает `None`, если стенные часы уже вплотную к верхнему пределу `timespec` (защита
/// от мгновенного срабатывания `timerfd` и цикла на 100% CPU при сбитом RTC).
#[cfg(target_os = "linux")]
pub fn watch_clock_set_target(now_unix: i64) -> Option<i64> {
    // SAFETY: `libc::timespec` — C POD-структура, используется только для вывода типа `tv_sec`.
    let spec: libc::timespec = unsafe { std::mem::zeroed() };
    let max_sec = timespec_max_sec(&spec.tv_sec);
    if now_unix >= max_sec - 60 {
        return None;
    }
    Some(now_unix.saturating_add(CLOCK_WATCH_HORIZON_SECS).min(max_sec))
}

/// Создаёт и взводит Linux `timerfd` по `CLOCK_REALTIME` с флагами
/// `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET` на абсолютное время `(tv_sec, tv_nsec)`.
#[cfg(target_os = "linux")]
pub fn arm_realtime_timerfd(tv_sec: i64, tv_nsec: i64) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    // SAFETY: стандартный системный вызов Linux с валидными константами `CLOCK_REALTIME` и флагами `TFD_*`.
    let fd = unsafe {
        libc::timerfd_create(libc::CLOCK_REALTIME, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC)
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: дескриптор только что создан `timerfd_create` и целиком принадлежит `OwnedFd`.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // В Linux нулевой `it_value` снимает таймер; минимальное ненулевое время — 1 нс.
    // На 32-битном musl 1.2+ (`mips`/`mipsel`) у `libc::timespec` есть приватное поле `__pad0`,
    // поэтому структуру обнуляем через `mem::zeroed`, а поля присваиваем без `libc::time_t`.
    let sec_clamped = tv_sec.clamp(0, KTIME_SAFE_MAX_SECS);
    let nsec_clamped = tv_nsec.clamp(0, 999_999_999);
    let (sec, nsec) = if sec_clamped == 0 && nsec_clamped == 0 {
        (0, 1)
    } else {
        (sec_clamped, nsec_clamped)
    };
    // SAFETY: `libc::itimerspec` — C POD-структура, нулевые байты допустимы.
    let mut spec: libc::itimerspec = unsafe { std::mem::zeroed() };
    set_timespec_field(&mut spec.it_value.tv_sec, sec, KTIME_SAFE_MAX_SECS);
    set_timespec_field(&mut spec.it_value.tv_nsec, nsec, 999_999_999);
    // SAFETY: `owned` — валидный открытый fd `timerfd`, `&spec` указывает на инициализированную
    // `itimerspec`, `old_value == NULL` допустим по контракту `timerfd_settime(2)`.
    let rc = unsafe {
        libc::timerfd_settime(
            owned.as_raw_fd(),
            libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET,
            &spec,
            std::ptr::null_mut(),
        )
    };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(owned)
}

/// Ждёт абсолютного стенного времени `(tv_sec, tv_nsec)` по `CLOCK_REALTIME` через Linux
/// `timerfd` с `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`: срабатывает вовремя при переводе
/// часов вперёд и просыпается по `ECANCELED` при переводе часов назад, чтобы пересчитать дедлайн.
#[cfg(target_os = "linux")]
pub async fn wait_realtime_timespec(tv_sec: i64, tv_nsec: i64) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use tokio::io::{Interest, unix::AsyncFd};

    let owned = match arm_realtime_timerfd(tv_sec, tv_nsec) {
        // Часы перевели между созданием таймера и взводом (`timerfd_create(2)`): срок пересчитает задача.
        Err(e) if e.raw_os_error() == Some(libc::ECANCELED) => return Ok(()),
        armed => armed?,
    };

    // SAFETY: `owned` — открытый `OwnedFd` от `timerfd_create`, переданный `AsyncFd` во владение:
    // он не закрывается и не подменяется, пока жив `AsyncFd`, а `as_raw_fd` всегда возвращает его же.
    let async_fd = unsafe { AsyncFd::register_with_interest(owned, Interest::READABLE) }?;
    loop {
        let mut guard = async_fd.readable().await?;
        let mut expirations = 0u64;
        // SAFETY: fd принадлежит живому `AsyncFd`, `expirations` — валидный 8-байтный буфер.
        let n = unsafe {
            libc::read(
                async_fd.get_ref().as_raw_fd(),
                (&mut expirations as *mut u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            )
        };
        if n == std::mem::size_of::<u64>() as isize {
            return Ok(());
        }
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECANCELED) {
                // Стенные часы перевели: возвращаем `Ok(())`, чтобы задача пересчитала срок.
                return Ok(());
            }
            if err.kind() == std::io::ErrorKind::WouldBlock
                || err.kind() == std::io::ErrorKind::Interrupted
            {
                guard.clear_ready();
                continue;
            }
            return Err(err);
        }
        guard.clear_ready();
    }
}
