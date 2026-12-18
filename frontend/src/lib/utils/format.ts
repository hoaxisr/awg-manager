import { m, formatLocale, locale } from '$lib/i18n';

/**
 * Format bytes to human readable string
 */
export function formatBytes(bytes: number, decimals = 2): string {
    if (bytes === 0) return '0 B';

    const k = 1024;
    const dm = decimals < 0 ? 0 : decimals;
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];

    // Дробные значения < 1 (например, скорость 0.5 Б/с) дают log < 0 и
    // sizes[-1] === undefined; сверху ограничиваем последним юнитом.
    const i = Math.min(Math.max(Math.floor(Math.log(bytes) / Math.log(k)), 0), sizes.length - 1);

    return `${parseFloat((bytes / Math.pow(k, i)).toFixed(dm))} ${sizes[i]}`;
}

/** Объём с единицами и разделителем по языку интерфейса (ru «1,69 ГБ», en «1.69 GB»). */
export function formatBytesLocale(bytes: number, digits = 2): string {
    const units = [m.format_bytes_b(), m.format_bytes_kb(), m.format_bytes_mb(), m.format_bytes_gb(), m.format_bytes_tb()];
    const i = bytes > 0 ? Math.min(Math.max(Math.floor(Math.log(bytes) / Math.log(1024)), 0), units.length - 1) : 0;
    const n = (bytes / Math.pow(1024, i)).toLocaleString(locale.current, { maximumFractionDigits: Math.max(digits, 0) });
    return `${n} ${units[i]}`;
}

/**
 * Скорость в байтах/с с ФИКСИРОВАННЫМ одним знаком после запятой — ширина
 * строки не прыгает между тиками живых обновлений (та же причина, что у
 * formatTrafficStable в liveConnectionsStore).
 */
export function formatByteRate(bytesPerSec: number): string {
    const k = 1024;
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
    if (bytesPerSec <= 0) return m.format_per_second({ value: `0.0 ${sizes[0]}` });
    const i = Math.min(Math.max(Math.floor(Math.log(bytesPerSec) / Math.log(k)), 0), sizes.length - 1);
    return m.format_per_second({ value: `${(bytesPerSec / Math.pow(k, i)).toFixed(1)} ${sizes[i]}` });
}

/**
 * Format bytes/sec to human readable bits/sec string (Кбит/с, Мбит/с, Гбит/с)
 */
export function formatBitRate(bytesPerSec: number): string {
    const bits = bytesPerSec * 8;
    if (bits === 0) return `0 ${m.format_bitrate_bit()}`;

    const k = 1000;
    const sizes = [
        m.format_bitrate_bit(),
        m.format_bitrate_kbit(),
        m.format_bitrate_mbit(),
        m.format_bitrate_gbit(),
    ];

    const i = Math.floor(Math.log(bits) / Math.log(k));
    const idx = Math.min(i, sizes.length - 1);

    return `${parseFloat((bits / Math.pow(k, idx)).toFixed(1))} ${sizes[idx]}`;
}

/** Скорость для легенды и колонок под графиком: без дробной части, чтобы живое значение не дёргалось. */
export function formatChartRate(bytesPerSec: number): string {
	return formatBitRate(bytesPerSec).replace(/(\d+)\.\d+/, '$1');
}

/**
 * Format duration in seconds to human readable string
 */
export function formatDuration(seconds: number): string {
    if (seconds < 60) return m.format_duration_seconds({ seconds });
    if (seconds < 3600) {
        return m.format_duration_minutes({ minutes: Math.floor(seconds / 60) });
    }
    const hours = Math.floor(seconds / 3600);
    if (hours < 24) {
        return m.format_duration_hours({ hours, minutes: Math.floor((seconds % 3600) / 60) });
    }
    return m.format_duration_days({ days: Math.floor(hours / 24), hours: hours % 24 });
}

/**
 * Uptime as a clock: "19:46:08"; from one day on — "3 d 04:12:00"
 */
export function formatUptimeClock(sec: number): string {
    const t = Math.max(0, Math.floor(sec));
    const pad = (n: number) => String(n).padStart(2, '0');
    const hms = `${pad(Math.floor((t % 86400) / 3600))}:${pad(Math.floor((t % 3600) / 60))}:${pad(t % 60)}`;
    const d = Math.floor(t / 86400);
    return d > 0 ? m.format_uptime_days({ d, hms }) : hms;
}

/**
 * Calculate seconds elapsed since an ISO timestamp
 */
export function secondsSince(isoTimestamp: string): number {
    const d = new Date(isoTimestamp);
    if (isNaN(d.getTime())) return 0;
    return Math.max(0, Math.floor((Date.now() - d.getTime()) / 1000));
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

/**
 * Format timestamp using explicit UTC offset minutes (router timezone),
 * independent from browser locale timezone.
 * Output: YYYY-MM-DD HH:mm:ss
 */
export function formatDateTimeWithOffset(timestamp: string, offsetMinutes?: number): string {
    const d = new Date(timestamp);
    if (isNaN(d.getTime())) return timestamp;

    const pad = (n: number) => String(n).padStart(2, '0');
    const formatOffset = (mins: number): string => {
        const sign = mins >= 0 ? '+' : '-';
        const abs = Math.abs(mins);
        const hours = Math.floor(abs / 60);
        const minutes = abs % 60;
        return `${sign}${pad(hours)}:${pad(minutes)}`;
    };

    // Fallback for missing offset: use UTC-formatted value (not browser local timezone).
    if (offsetMinutes === undefined || offsetMinutes === null || !Number.isFinite(offsetMinutes)) {
        return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}:${pad(d.getUTCSeconds())}+00:00`;
    }

    const shiftedMs = d.getTime() + offsetMinutes * 60_000;
    const shifted = new Date(shiftedMs);

    // Use UTC getters after applying offset shift to avoid browser timezone effects.
    return `${shifted.getUTCFullYear()}-${pad(shifted.getUTCMonth() + 1)}-${pad(shifted.getUTCDate())} ${pad(shifted.getUTCHours())}:${pad(shifted.getUTCMinutes())}:${pad(shifted.getUTCSeconds())}${formatOffset(offsetMinutes)}`;
}

/**
 * Относительное время на языке интерфейса («2 минуты назад» / "2 minutes ago").
 */
export function formatRelativeTime(timestamp: string | Date): string {
    const date = typeof timestamp === 'string' ? new Date(timestamp) : timestamp;

    // Handle invalid dates
    if (isNaN(date.getTime())) return '—';

    const now = new Date();
    const diffMs = now.getTime() - date.getTime();
    const diffSec = Math.floor(diffMs / 1000);

    if (diffSec < 10) return m.format_just_now(); // и «будущее» при расхождении часов
    if (diffSec < 60) return m.format_seconds_ago({ count: diffSec });

    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return m.format_minutes_ago({ count: diffMin });

    const diffHours = Math.floor(diffSec / 3600);
    if (diffHours < 24) return m.format_hours_ago({ count: diffHours });

    return m.format_days_ago({ count: Math.floor(diffSec / 86400) });
}

/**
 * Относительное время по частям: число с единицей и суффикс «назад» отдельно —
 * для вёрстки, где суффикс мельче или не нужен. Части берутся из отдельных
 * сообщений, а не вырезаются из готовой фразы: разбор переведённого текста
 * сломался бы на другом языке или при правке перевода. «Только что» — без
 * суффикса.
 */
export function formatRelativeTimeParts(timestamp: string | Date): { main: string; suffix?: string } {
    const date = typeof timestamp === 'string' ? new Date(timestamp) : timestamp;
    if (isNaN(date.getTime())) return { main: '—' };

    const diffSec = Math.floor((Date.now() - date.getTime()) / 1000);
    if (diffSec < 10) return { main: m.format_just_now() };

    const suffix = m.format_ago_suffix();
    if (diffSec < 60) return { main: m.format_seconds_count({ count: diffSec }), suffix };

    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return { main: m.format_minutes_count({ count: diffMin }), suffix };

    const diffHours = Math.floor(diffSec / 3600);
    if (diffHours < 24) return { main: m.format_hours_count({ count: diffHours }), suffix };

    return { main: m.format_days_count({ count: Math.floor(diffSec / 86400) }), suffix };
}

/**
 * Склеивает число с единицей и стрелку со значением неразрывным пробелом:
 * «2.1 Кбит/с», «21 ч», «↓ 535 бит/с» не рвутся при переносе, а между
 * значениями перенос остаётся.
 */
export function glueUnits(s: string): string {
    return s.replace(/(\d) (?=\S)/g, '$1\u00a0').replace(/([↓↑]) /g, '$1\u00a0');
}
