import { beforeEach, describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { notificationCenter } from '$lib/stores/notificationCenter';
import { notifyFailure } from './failure';

const fail = (e: unknown = new TypeError('Failed to fetch')) => notifyFailure((reason) => `WAN: ${reason}`, e);
const saved = () => get(notificationCenter).map((e) => [e.message.split(':')[0], e.count]);
const window_ = (type: string) => window.dispatchEvent(new Event(type));

beforeEach(() => {
	window_('pageshow');
	notificationCenter.clearAll();
});

describe('запрос, оборванный уходом со страницы', () => {
	it('после pagehide не сохраняется (Chromium)', () => {
		window_('beforeunload');
		window_('pagehide');
		fail();
		expect(saved()).toEqual([]);
	});

	it('между beforeunload и pagehide — убирается уходом (Firefox), прежнее остаётся', () => {
		fail();
		window_('beforeunload');
		fail();
		window_('pagehide');
		expect(saved()).toEqual([['WAN', 1]]);
	});

	it('уход отменён — отказы показываются и сохраняются', () => {
		window_('beforeunload');
		fail();
		expect(saved()).toEqual([['WAN', 1]]);
	});

	it('отменённый уход не стирает накопленное при следующем', () => {
		window_('beforeunload');
		fail();
		window_('beforeunload');
		window_('pagehide');
		expect(saved()).toEqual([['WAN', 1]]);
	});

	it('отказ самого ядра уходом не глотается', () => {
		window_('beforeunload');
		window_('pagehide');
		fail(new Error('Туннель занят'));
		expect(saved()).toEqual([['WAN', 1]]);
	});
});
