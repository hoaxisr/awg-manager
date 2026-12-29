// Черновик: что уходит на запись, что переживает перечитывание и отказ.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { group, list, rule } from './fixtures.test-helper';
import type { Group } from './groupTypes';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));

import { GroupDraft } from './groupDraft.svelte';
import { GroupsStore } from './groups.svelte';

let server: Group;
const saved = (over: Partial<Group> = {}) =>
	group('a', { name: 'Видео', rules: [rule('x.example'), rule('y.example')], lists: [list('l1'), list('l2')], check: 'https://x.example/', ...over });
const change = (over: Partial<Group>) => (server = { ...server, ...over });

async function open() {
	const store = new GroupsStore();
	await store.load();
	return { store, draft: new GroupDraft(store, 'a') };
}
const sent = () => h.put.mock.calls.at(-1)![1];

beforeEach(() => {
	server = saved();
	h.get.mockImplementation(async (path: string) => {
		if (path === '/groups/a/rules/x.example') return server.rules![0];
		return path.startsWith('/groups') ? { groups: [server] } : { interfaces: [], tunnels: [] };
	});
	h.put.mockImplementation(async (path: string, body: Partial<Group>) => {
		if (path.startsWith('/groups/a?')) change(body);
		else change({ rules: server.rules!.map((r) => (path.includes(r.id) ? { ...r, ...(body as object) } : r)) });
	});
});
afterEach(() => {
	vi.useRealTimers();
	vi.resetAllMocks();
});

describe('черновик группы', () => {
	// Мутации: слать все поля; не писать `save`; терять имя и цель.
	it('sends only what changed, plus what fircd would erase', async () => {
		const { draft } = await open();
		expect(draft.dirty).toBe(false);
		draft.edit({ cloudflare: true });
		expect(draft.dirty).toBe(true);
		expect(draft.draft!.cloudflare).toBe(true);
		// Имя тем временем сменили: уходит новое.
		change({ name: 'Кино' });
		await draft.save();
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/groups/a?save=true', { id: 'a', name: 'Кино', interface: 'nwg0', enable: true, cloudflare: true });
		expect([draft.dirty, draft.draft!.cloudflare]).toEqual([false, true]);
	});

	// Мутация: писать список вместе с тем, что о нём сообщил `fircd`.
	it('keeps the state fields out of lists and rules', async () => {
		server = saved({ rules: [rule('x.example', { autolist: 'x.example', strategyError: 'no', comment: '' })] });
		const { draft } = await open();
		draft.edit({ lists: [{ ...server.lists![0], interval: 0 }], rules: [...server.rules!, rule('z.example')] });
		await draft.save();
		expect(sent().lists).toEqual([{ id: 'l1', url: 'https://lists.example/l1.srs', interval: 0, fetchVia: 'wan' }]);
		expect(sent().rules).toEqual([rule('x.example'), rule('z.example')]);
	});

	// Мутация: считать правкой возврат к прежнему.
	it('is clean again once the value is back', async () => {
		const { draft } = await open();
		draft.edit({ resolve: { tunnel: false, server: '', fallback: true } });
		expect(draft.dirty).toBe(true);
		// У сохранённой `resolve` нет: это и есть умолчание.
		draft.edit({ resolve: { tunnel: true, server: '', fallback: true } });
		expect(draft.dirty).toBe(false);
	});

	// Мутации: терять `field`; терять черновик при отказе.
	it('keeps the edits and the field when fircd refuses', async () => {
		const { draft } = await open();
		const error = new ApiError('firc.daemon', 'bad check', 400, { field: 'check' });
		h.put.mockRejectedValueOnce(error);
		draft.edit({ check: 'https://bad.example/' });
		await draft.save();
		expect(draft.refused).toEqual({ field: 'check', error });
		expect([draft.dirty, draft.draft!.check]).toEqual([true, 'https://bad.example/']);
		draft.edit({ check: 'https://good.example/' });
		expect(draft.refused).toBeNull();
	});

	it('writes nothing when the group could not be read first', async () => {
		const { draft } = await open();
		draft.edit({ cloudflare: true });
		h.get.mockRejectedValue(new Error('down'));
		await draft.save();
		expect(h.put).not.toHaveBeenCalled();
		expect([draft.dirty, draft.refused!.field]).toEqual([true, '']);
	});

	it('firc.data: a clean draft follows, a dirty one stays', async () => {
		vi.useFakeTimers();
		const { store, draft } = await open();
		const stop = store.start();
		const event = async () => {
			invalidateResource('firc.data');
			await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS + 1);
		};
		change({ check: 'https://one.example/' });
		await event();
		expect([draft.draft!.check, draft.conflict]).toEqual(['https://one.example/', false]);

		draft.edit({ check: 'https://mine.example/' });
		// Чужая правка другого поля — не спор: видно сразу и её, и своё.
		change({ cloudflare: true });
		await event();
		expect([draft.draft!.check, draft.draft!.cloudflare, draft.conflict]).toEqual(['https://mine.example/', true, false]);
		change({ check: 'https://theirs.example/' });
		await event();
		expect([draft.draft!.check, draft.conflict]).toEqual(['https://mine.example/', true]);
		// Там поставили то же самое — спорить не о чем.
		change({ check: 'https://mine.example/' });
		await event();
		expect(draft.conflict).toBe(false);
		change({ check: 'https://theirs.example/' });
		await event();
		draft.cancel();
		expect([draft.draft!.check, draft.conflict]).toEqual(['https://theirs.example/', false]);
		stop();
	});

	// Мутации: писать поверх без спроса; не писать и с согласием.
	it('a foreign edit found on saving asks first', async () => {
		const { draft } = await open();
		draft.edit({ check: 'https://mine.example/' });
		change({ check: 'https://theirs.example/' });
		await draft.save();
		expect(h.put).not.toHaveBeenCalled();
		expect(draft.conflict).toBe(true);
		await draft.save(true);
		expect(sent().check).toBe('https://mine.example/');
		expect([draft.dirty, draft.conflict]).toEqual([false, false]);
	});

	// Мутации: ждать «Сохранить»; считать свой выключатель чужой правкой.
	it('a rule switch is written at once and is not an edit', async () => {
		const { draft } = await open();
		await draft.toggleRule('x.example', false);
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/groups/a/rules/x.example?save=true', { ...rule('x.example'), enable: false });
		expect([draft.dirty, draft.draft!.rules![0].enable]).toEqual([false, false]);

		draft.edit({ rules: draft.draft!.rules!.toReversed() });
		await draft.toggleRule('x.example', true);
		expect([draft.dirty, draft.conflict, draft.draft!.rules!.map((r) => [r.id, r.enable])]).toEqual([
			true,
			false,
			[
				['y.example', true],
				['x.example', true],
			],
		]);
	});

	it('a rule not saved yet is switched in the draft', async () => {
		const { draft } = await open();
		draft.edit({ rules: [...server.rules!, rule('new.example')] });
		await draft.toggleRule('new.example', false);
		expect(h.put).not.toHaveBeenCalled();
		expect(draft.draft!.rules!.at(-1)!.enable).toBe(false);
	});

	// Мутация: показывать в черновике ход скачивания на момент правки.
	it('shows the download under edited lists', async () => {
		const { store, draft } = await open();
		draft.edit({ lists: [{ ...server.lists![0], interval: 0 }] });
		store.update('a', (g) => ({ ...g, lists: [list('l1', { rulesTotal: 7, sync: { state: 'fetching' } })] }));
		expect(draft.draft!.lists).toMatchObject([{ id: 'l1', interval: 0, rulesTotal: 7, sync: { state: 'fetching' } }]);
	});
});
