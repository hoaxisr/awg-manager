import { describe, expect, it } from 'vitest';
import type { LogEntry } from '$lib/api/logs';
import { pick, sources, toFile, toRow } from './journal';

const names = { tunnels: new Map([['t-aaaaaa', 'Германия']]), modules: new Map([['shoes', 'Маршрутизация']]) };
const entry = (over: Partial<LogEntry>): LogEntry => ({ id: 1, rev: 1, at: 1_800_000_000, lastAt: 1_800_000_000, count: 1, level: 'I', source: 'core', text: '', ...over });
const row = (over: Partial<LogEntry>) => toRow(entry(over), names);

const all = [
	row({ area: 'tunnel', level: 'W', text: 'туннель t-aaaaaa: связи нет' }),
	row({ source: 'shoes', level: 'E', text: 'порт занят' }),
	row({ area: 'module', text: 'модуль shoes: установлен' }),
	row({ area: 'auth', text: 'вход' }),
	row({ source: 'x-foo', text: 'туннель t-bbbbbb: чужой' }),
];

describe('строка журнала', () => {
	it('имена вместо id, источник — словами', () => {
		expect(all.map((r) => [r.sourceLabel, r.text])).toEqual([
			['Туннели', 'Германия: связи нет'],
			['Маршрутизация', 'порт занят'],
			['Компоненты', 'Маршрутизация: установлен'],
			['Панель', 'вход'],
			['x-foo', 'туннель t-bbbbbb: чужой'],
		]);
	});

	it('источники — только встреченные, ядро первым', () => {
		expect(sources(all).map((s) => s.label)).toEqual(['Панель', 'Туннели', 'Компоненты', 'x-foo', 'Маршрутизация']);
	});
});

describe('отбор', () => {
	const found = (f: Partial<Parameters<typeof pick>[1]>) => pick(all, { query: '', source: '', level: 'I', ...f }).map((r) => all.indexOf(r));

	// Мутации: важность — ровно выбранная; поиск без источника, без исходного текста, с учётом регистра.
	it('важность — не ниже, поиск — по тексту, id и источнику', () => {
		expect(found({})).toEqual([0, 1, 2, 3, 4]);
		expect(found({ level: 'W' })).toEqual([0, 1]);
		expect(found({ level: 'E' })).toEqual([1]);
		expect(found({ source: 'tunnels' })).toEqual([0]);
		expect(found({ source: 'm:shoes' })).toEqual([1]);
		expect(found({ query: ' ГЕРМАНИЯ ' })).toEqual([0]);
		expect(found({ query: 't-aaaaaa' })).toEqual([0]);
		expect(found({ query: 'маршрутизация' })).toEqual([1, 2]);
	});
});

// Мутации: новые первыми; текст с именами вместо id.
it('файл — старые первыми, текст ядра без замен', () => {
	const text = toFile([
		entry({ id: 2, source: 'shoes', level: 'E', text: 'b', count: 3 }),
		entry({ area: 'tunnel', level: 'W', text: 'туннель t-aaaaaa: a' }),
	]);
	const time = '\\d{4}-\\d\\d-\\d\\d \\d\\d:\\d\\d:\\d\\d';
	expect(text).toMatch(new RegExp(`^${time} W core/tunnel: туннель t-aaaaaa: a\\n${time} E shoes: b \\(×3, ${time}\\)\\n$`));
});
