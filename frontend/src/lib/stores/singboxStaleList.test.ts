import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import type { SingboxRouterRule } from '$lib/types';
import { fakeipConfig } from './fakeipConfig';
import { notifications } from './notifications';
import { singboxRouter } from './singboxRouter';
import { reloadStaleSingboxLists } from './singboxStaleList';

// Клиент настоящий, подменён только fetch: код отказа живёт в теле ответа, и
// подделанная ошибка скрыла бы чтение не из того поля.

const SEEN: SingboxRouterRule = { domain_suffix: ['seen.example'], action: 'route', outbound: 'direct' };
const CURRENT: SingboxRouterRule = { domain_suffix: ['current.example'], action: 'route', outbound: 'direct' };

let requests: { url: string; body: unknown }[];

function serve(reply: (url: string) => Response) {
	requests = [];
	vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) => {
		const url = String(input);
		requests.push({ url, body: init?.body ? JSON.parse(String(init.body)) : undefined });
		return reply(url);
	});
}

const refuse = () => Response.json({ error: true, message: 'raw', code: 'ENTRY_CHANGED' }, { status: 409 });

function serveChangedList(url: string): Response {
	if (url.endsWith('/delete') || url.endsWith('/bulk-outbound')) return refuse();
	if (url.endsWith('/rules/list')) return Response.json({ success: true, data: url.includes('/dns/') ? [] : [CURRENT] });
	if (url.endsWith('/list')) return Response.json({ success: true, data: [] });
	return Response.json({ success: true, data: {} });
}

const errorTexts = () => get(notifications).filter((n) => n.type === 'error').map((n) => n.message);

beforeEach(() => {
	notifications.clearAll();
	vi.spyOn(console, 'warn').mockImplementation(() => {});
	singboxRouter.applyRules([SEEN]);
	fakeipConfig.applyRules([SEEN]);
	reloadStaleSingboxLists();
});

afterEach(() => vi.restoreAllMocks());

describe('правка по устаревшему номеру строки', () => {
	it.each([
		{ list: 'router', edit: () => api.singboxRouterDeleteRule(0, SEEN), store: singboxRouter, other: fakeipConfig },
		{ list: 'fakeip', edit: () => api.singboxFakeIPDeleteRule(0, SEEN), store: fakeipConfig, other: singboxRouter },
	])('$list: понятный текст и перечитан свой список', async ({ edit, store, other }) => {
		serve(serveChangedList);

		await expect(edit()).rejects.toThrow(m.api_entry_changed());

		expect(requests[0].body).toEqual({ index: 0, expected: SEEN });
		await vi.waitFor(() => expect(get(store.rules)).toEqual([CURRENT]));
		expect(get(other.rules)).toEqual([SEEN]);
	});

	it('прочий отказ показывается как есть, список не перечитывается', async () => {
		serve(() => Response.json({ error: true, message: 'engine busy', code: 'BUSY' }, { status: 409 }));

		await expect(api.singboxRouterDeleteRule(0, SEEN)).rejects.toThrow('engine busy');

		expect(requests).toHaveLength(1);
	});
});

describe('список не загрузился', () => {
	it.each([
		{ list: 'router', store: singboxRouter, title: () => m.singbox_router_load_failed() },
		{ list: 'fakeip', store: fakeipConfig, title: () => m.fakeip_config_load_failed() },
	])('$list: причина показана один раз на одновременные загрузки, прежний список остаётся', async ({ store, title }) => {
		serve(() => Response.json({ error: true, message: 'config unreadable' }, { status: 500 }));

		await Promise.all([store.loadAll(), store.loadAll()]);

		expect(errorTexts()).toEqual([`${title()}: config unreadable`]);
		expect(get(store.rules)).toEqual([SEEN]);

		// Следующая попытка — новое действие, о её отказе сообщаем снова.
		await store.loadAll();
		expect(errorTexts()).toHaveLength(2);
	});

	it('router: перечитывание после применения или отмены черновика тоже сообщает об отказе', async () => {
		serve(() => Response.json({ error: true, message: 'config unreadable' }, { status: 500 }));

		await singboxRouter.loadRulesSnapshot();

		expect(errorTexts()).toEqual([`${m.singbox_router_load_failed()}: config unreadable`]);
		expect(get(singboxRouter.rules)).toEqual([SEEN]);
	});
});
