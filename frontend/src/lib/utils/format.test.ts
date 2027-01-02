import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { formatBytes, formatDate, formatRelativeTime, glueUnits, formatEvery, formatHoursMinutes, formatWhen } from './format';
import { locale } from '$lib/i18n';

afterEach(() => {
	locale.set('ru');
	localStorage.clear();
});

describe('formatDate', () => {
	it('нечитаемая дата — «—», а не «Invalid Date»', () => {
		expect(formatDate('garbage')).toBe('—');
		expect(formatDate('')).toBe('—');
	});

	it('читаемая дата форматируется', () => {
		expect(formatDate('2026-09-06T12:00:00Z')).not.toBe('—');
	});
});

describe('formatRelativeTime', () => {
	const NOW = new Date('2026-10-01T12:00:00Z').getTime();
	const ago = (sec: number) => new Date(NOW - sec * 1000);

	beforeEach(() => {
		vi.useFakeTimers();
		vi.setSystemTime(NOW);
	});
	afterEach(() => {
		vi.useRealTimers();
	});

	// Строки до перевода на i18n — русский вывод обязан остаться прежним.
	it.each([
		[-30, 'только что'],
		[5, 'только что'],
		[42, '42 сек. назад'],
		[60, '1 минуту назад'],
		[3 * 60, '3 минуты назад'],
		[11 * 60, '11 минут назад'],
		[21 * 60, '21 минуту назад'],
		[3600, '1 час назад'],
		[2 * 3600, '2 часа назад'],
		[5 * 3600, '5 часов назад'],
		[86400, '1 день назад'],
		[3 * 86400, '3 дня назад'],
		[12 * 86400, '12 дней назад'],
	])('ru: %i с → «%s»', (sec, expected) => {
		expect(formatRelativeTime(ago(sec))).toBe(expected);
	});

	it.each([
		[5, 'just now'],
		[42, '42 s ago'],
		[60, '1 minute ago'],
		[21 * 60, '21 minutes ago'],
		[3600, '1 hour ago'],
		[2 * 3600, '2 hours ago'],
		[86400, '1 day ago'],
		[3 * 86400, '3 days ago'],
	])('en: %i с → «%s»', (sec, expected) => {
		locale.set('en');
		expect(formatRelativeTime(ago(sec))).toBe(expected);
	});

	it('нечитаемая дата — «—» на любом языке', () => {
		locale.set('en');
		expect(formatRelativeTime('garbage')).toBe('—');
	});
});

describe('форматы даты и времени следуют языку интерфейса', () => {
	it('ru-RU по умолчанию, en-GB в английском', () => {
		const ts = '2026-09-06T08:05:09Z';
		const ru = formatDate(ts);
		expect(ru).toContain('.');
		locale.set('en');
		expect(formatDate(ts)).toContain('/');
		expect(formatDate(ts)).not.toBe(ru);
	});
});

describe('formatBytes', () => {
	it('ru: запятая и русские единицы', () => {
		expect(formatBytes(1.69 * 1024 ** 3)).toBe('1,69 ГБ');
		expect(formatBytes(0)).toBe('0 Б');
	});

	it('en: точка и английские единицы', () => {
		locale.set('en');
		expect(formatBytes(1.69 * 1024 ** 3)).toBe('1.69 GB');
		expect(formatBytes(2048, 0)).toBe('2 KB');
	});
});

describe('glueUnits', () => {
	it('склеивает число с единицей и стрелку со значением, между значениями пробел обычный', () => {
		expect(glueUnits('↓ 535 бит/с ↑ 2.1 Кбит/с')).toBe('↓\u00a0535\u00a0бит/с ↑\u00a02.1\u00a0Кбит/с');
		expect(glueUnits('Активен 21 ч 56 мин')).toBe('Активен 21\u00a0ч 56\u00a0мин');
	});
});

describe('formatEvery', () => {
	it('целые минуты — минутами', () => {
		expect([30, 60, 90, 120, 300].map(formatEvery)).toEqual(['каждые 30 секунд', 'каждую минуту', 'каждые 90 секунд', 'каждые 2 минуты', 'каждые 5 минут']);
	});
});

// Мутация: отбросить остаток минут → красный.
describe('formatHoursMinutes', () => {
	it('часы с минутами; ровные часы и меньше часа — одним словом', () => {
		expect(formatHoursMinutes(7183 * 60 + 20)).toBe('119 часов 43 минуты');
		expect(formatHoursMinutes(7200)).toBe('2 часа');
		expect(formatHoursMinutes(431)).toBe('7 минут');
	});
});

describe('formatWhen', () => {
	const sec = (...at: [number, number, number, number, number]) => new Date(...at).getTime() / 1000;
	const now = new Date(2027, 0, 1, 15, 0).getTime();

	it('today and yesterday with the time, earlier the day, another year with it', () => {
		expect(formatWhen(sec(2027, 0, 1, 14, 12), now)).toBe('сегодня, 14:12');
		expect(formatWhen(sec(2026, 11, 31, 21, 15), now)).toBe('вчера, 21:15');
		expect(formatWhen(sec(2026, 11, 30, 23, 59), now)).toBe('30 декабря 2026');
		expect(formatWhen(sec(2026, 4, 3, 1, 0), new Date(2026, 5, 1).getTime())).toBe('3 мая');
	});
});
