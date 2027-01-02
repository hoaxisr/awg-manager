import { m, formatLocale, locale } from '$lib/i18n';

/** Объём с единицами и разделителем по языку интерфейса (ru «1,69 ГБ», en «1.69 GB»); `like` — единица та же, что у него. */
export function formatBytes(bytes: number, digits = 2, like = bytes): string {
    return bytesText(bytes, { maximumFractionDigits: Math.max(digits, 0) }, like);
}

function bytesText(bytes: number, digits: Intl.NumberFormatOptions, like: number): string {
    const units = [m.format_bytes_b(), m.format_bytes_kb(), m.format_bytes_mb(), m.format_bytes_gb(), m.format_bytes_tb()];
    // Дробные значения < 1 дают log < 0; сверху ограничиваем последним юнитом.
    const i = like > 0 ? Math.min(Math.max(Math.floor(Math.log(like) / Math.log(1024)), 0), units.length - 1) : 0;
    return `${(bytes / Math.pow(1024, i)).toLocaleString(locale.current, digits)} ${units[i]}`;
}

/** Скорость в байтах/с как биты/с («1,1 Мбит/с»); `like` — единица та же, что у него. */
export function formatBitRate(bytesPerSec: number, digits = 1, like = bytesPerSec): string {
    const bits = bytesPerSec * 8;
    const units = [m.format_bitrate_bit(), m.format_bitrate_kbit(), m.format_bitrate_mbit(), m.format_bitrate_gbit()];
    const i = like > 0 ? Math.min(Math.max(Math.floor(Math.log10(like * 8) / 3), 0), units.length - 1) : 0;
    return `${(bits / 1000 ** i).toLocaleString(locale.current, { maximumFractionDigits: digits })} ${units[i]}`;
}

/** Задержка: «42 мс». */
export const formatMs = (ms: number): string => m.format_ms({ ms });

/** Время работы как часы: «19:46:08», от суток — «3 дн. 04:12:00». */
export function formatUptimeClock(sec: number): string {
    const t = Math.max(0, Math.floor(sec));
    const pad = (n: number) => String(n).padStart(2, '0');
    const hms = `${pad(Math.floor((t % 86400) / 3600))}:${pad(Math.floor((t % 3600) / 60))}:${pad(t % 60)}`;
    const d = Math.floor(t / 86400);
    return d > 0 ? m.format_uptime_days({ d, hms }) : hms;
}

/** Срок словами: «14 минут», «2 часа» — после «не отвечает», «работает», «через». */
export function formatDuration(sec: number): string {
    if (sec < 60) return m.format_less_minute();
    if (sec < 3600) return m.format_minutes({ count: Math.floor(sec / 60) });
    if (sec < 86400) return m.format_hours({ count: Math.floor(sec / 3600) });
    return m.format_days({ count: Math.floor(sec / 86400) });
}

/** То же без потери минут: «2 часа 5 минут». */
export function formatHoursMinutes(sec: number): string {
    const min = Math.floor((sec % 3600) / 60);
    if (sec < 3600) return formatDuration(sec);
    const hours = m.format_hours({ count: Math.floor(sec / 3600) });
    if (min === 0) return hours;
    return `${hours} ${m.format_minutes({ count: min })}`;
}

/** «каждые 30 секунд». */
export function formatEvery(sec: number): string {
    if (sec === 60) return m.format_every_minute();
    return sec % 60 === 0 ? m.format_every_minutes({ count: sec / 60 }) : m.format_every_seconds({ count: sec });
}

/** Время без секунд: «14:58». */
export function formatHourMinute(date: Date): string {
    return date.toLocaleTimeString(formatLocale(), { hour: '2-digit', minute: '2-digit' });
}

/**
 * Format timestamp to time only (HH:MM:SS)
 */
export function formatTime(timestamp: string): string {
    const date = new Date(timestamp);
    return date.toLocaleTimeString(formatLocale(), {
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit'
    });
}

/**
 * Format timestamp to date + time (DD.MM HH:MM:SS)
 */
export function formatDate(timestamp: string): string {
    const date = new Date(timestamp);
    if (isNaN(date.getTime())) return '—';
    return date.toLocaleDateString(formatLocale(), {
        day: '2-digit',
        month: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit'
    });
}

/** «28 декабря, 16:10», с `year` — «28 декабря 2026, 16:10». Секунды Unix. */
export function formatDayTime(sec: number, year = false): string {
    return `${formatDay(sec, year)}, ${formatHourMinute(new Date(sec * 1000))}`;
}

/** «28 декабря». */
export function formatDay(sec: number, year = false): string {
    const format = new Intl.DateTimeFormat(formatLocale(), { day: 'numeric', month: 'long', year: year ? 'numeric' : undefined });
    const parts = format.formatToParts(new Date(sec * 1000));
    // Всё после года в русском — «г.», на макете его нет.
    const last = parts.findIndex((p) => p.type === 'year');
    return parts.slice(0, last < 0 ? undefined : last + 1).map((p) => p.value).join('');
}

/** Когда это было: «сегодня, 14:12», «вчера, 21:15», раньше — «30 декабря». Секунды Unix; `now` — для штампов роутера `serverNow()`. */
export function formatWhen(sec: number, now = Date.now()): string {
    const [at, day] = [new Date(sec * 1000), new Date(now)];
    const time = formatHourMinute(at);
    if (at.toDateString() === day.toDateString()) return m.format_today({ time });
    const thisYear = at.getFullYear() === day.getFullYear();
    day.setDate(day.getDate() - 1);
    return at.toDateString() === day.toDateString() ? m.format_yesterday({ time }) : formatDay(sec, !thisYear);
}

/** Время записи журнала, секунды Unix: не сегодняшняя — с датой. */
export function formatLogTime(sec: number): string {
    const at = new Date(sec * 1000);
    return (at.toDateString() === new Date().toDateString() ? formatTime : formatDate)(at.toISOString());
}

/**
 * Относительное время на языке интерфейса («2 минуты назад» / "2 minutes ago").
 * now — «сейчас» в мс; для штампов роутера — serverNow().
 */
export function formatRelativeTime(timestamp: string | Date, now = Date.now()): string {
    const date = typeof timestamp === 'string' ? new Date(timestamp) : timestamp;

    // Handle invalid dates
    if (isNaN(date.getTime())) return '—';

    const diffSec = Math.floor((now - date.getTime()) / 1000);

    if (diffSec < 10) return m.format_just_now(); // и «будущее» при расхождении часов
    if (diffSec < 60) return m.format_seconds_ago({ count: diffSec });

    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return m.format_minutes_ago({ count: diffMin });

    const diffHours = Math.floor(diffSec / 3600);
    if (diffHours < 24) return m.format_hours_ago({ count: diffHours });

    return m.format_days_ago({ count: Math.floor(diffSec / 86400) });
}

/**
 * Склеивает число с единицей и стрелку со значением неразрывным пробелом:
 * «2.1 Кбит/с», «21 ч», «↓ 535 бит/с» не рвутся при переносе, а между
 * значениями перенос остаётся.
 */
export function glueUnits(s: string): string {
    return s.replace(/(\d) (?=\S)/g, '$1\u00a0').replace(/([↓↑]) /g, '$1\u00a0');
}

/** Причина из ядра начинается со строчной: самостоятельной фразе нужна заглавная. */
export const capitalize = (s: string): string => s.charAt(0).toUpperCase() + s.slice(1);
