import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import type { SingboxRouterRule } from '$lib/types';
import { fakeipConfig } from './fakeipConfig';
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

beforeEach(() => {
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
