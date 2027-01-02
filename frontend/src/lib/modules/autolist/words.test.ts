import { afterEach, describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { locale } from '$lib/i18n';
import type { Way } from './api';
import { site } from './pages.test-helper';
import { causeText, deviceText, exitOptions, exitText, noExits, refusal, secondsText, wayText } from './words';

const way = (over: Partial<Way> = {}): Way => ({ target: null, groups: [], tunnels: [], ...over });
const tunnel = (id: string, name: string) => ({ id, name, enabled: true, state: 'running' as const });

afterEach(() => locale.set('ru'));

describe('autolist words', () => {
	it('time, device, cause', () => {
		expect([310, 20, 1250].map(secondsText)).toEqual(['0,3 с', '0,1 с', '1,3 с']);
		expect([deviceText({ mac: 'm', name: 'ТВ' }), deviceText({ mac: 'm' })]).toEqual(['ТВ', 'm']);
		expect(causeText(site('a.example', { cause: 'freeze' }))).toBe('Загрузка замирает');
		expect(causeText(site('a.example', { cause: 'toString' as never }))).toBe('Не открывается');
	});

	it('the exit is named in the language of the page', () => {
		const exit = { ru: 'Подписка', en: 'Subscription' };
		expect([exitText('Дом'), exitText(exit)]).toEqual(['Дом', 'Подписка']);
		locale.set('en');
		expect(exitText(exit)).toBe('Subscription');
	});

	it('offers groups, tunnels and proxies; the chosen one stays though it is deleted', () => {
		const all = way({ target: { tunnel: 'gone' }, groups: [{ tag: 'g', title: 'Видео' }], tunnels: [tunnel('proxy:p', 'Подписка'), tunnel('t1', 'Дом')] });
		expect(exitOptions(all).map((o) => [o.value, o.group])).toEqual([
			['group:g', 'Группы'], ['tunnel:t1', 'Туннели'], ['tunnel:gone', 'Туннели'], ['tunnel:proxy:p', 'Прокси'],
		]);
		// «Напрямую» — не выход.
		expect(exitOptions(way({ target: 'direct' }))).toEqual([]);
	});

	it('a connection of the router alone is not enough', () => {
		expect(noExits(way({ tunnels: [tunnel('iface:ISP', 'Провайдер')] }))).toBe(true);
		for (const some of [way({ tunnels: [tunnel('t1', 'Дом')] }), way({ tunnels: [tunnel('proxy:p', 'П')] }), way({ groups: [{ tag: 'g' }] })]) expect(noExits(some)).toBe(false);
	});

	it('names where the rule sends', () => {
		const at = (target: Way['target']) => wayText(way({ target, groups: [{ tag: 'g', title: 'Видео' }], tunnels: [tunnel('t1', 'Дом')] }));
		expect([at({ group: 'g' }), at({ tunnel: 't1' }), at('block'), at(null)]).toEqual(['Видео', 'Дом', null, null]);
	});

	it('a refusal says which list is full and which domain is wrong; an unknown one keeps the words of the core', () => {
		const e = (code: string, details?: Record<string, unknown>) => new ApiError(code, 'занято другим', 409, details);
		expect(refusal('Не добавлено', e('autolist.full', { limit: 2000 }), 'added')).toMatch(/^Список полон: в нём не больше 2000/);
		expect(refusal('Не удалено', e('autolist.full', { limit: 1000 }), 'hidden')).toMatch(/^В «Не предлагать» не больше 1000/);
		expect(refusal('Не добавлено', e('autolist.bad_domain', { domain: 'xn--80a1acny.lan' }), 'added')).toBe('«почта.lan» — не домен сайта');
		expect(refusal('Не добавлено', e('autolist.new'), 'added')).toBe('Не добавлено: занято другим');
	});
});
