// Стор: что читает, что пишет и что возвращает на отказе.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { group } from './fixtures.test-helper';
import type { Group } from './groupTypes';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));

import { CHANGED, GroupsStore } from './groups.svelte';

const full = (id: string, over: Partial<Group> = {}) =>
	group(id, { name: `имя ${id}`, rules: [{ id: 'r', type: 'domain', rule: 'x.example', enable: true }], lists: [{ id: 'l', url: 'u' }], devices: { allow: ['10.0.0.2'] }, ...over });
let server: Group[];
const patch = (id: string, enable = true) => ({ id, name: `имя ${id}`, interface: 'nwg0', enable });
const order = (s: GroupsStore) => s.groups!.map((g) => g.id);

async function open() {
	const store = new GroupsStore();
	await store.load();
	return store;
}

beforeEach(() => {
	server = ['a', 'b', 'c'].map((id) => full(id));
	h.get.mockImplementation(async (path: string) =>
		path.startsWith('/groups') ? { groups: server } : { interfaces: [{ id: 'nwg0' }], tunnels: [] },
	);
});
afterEach(() => vi.resetAllMocks());

describe('стор групп', () => {
	// Мутации: слать прочитанную группу целиком; не писать `save`; не переставлять до ответа.
	it('writes the new order with only what fircd would otherwise erase', async () => {
		const store = await open();
		const done = store.move('c', 0);
		expect(order(store)).toEqual(['c', 'a', 'b']);
		await done;
		// Ни `rules`, ни `lists`, ни `devices`: отсутствующее остаётся как было, пустое стёрло бы.
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/groups?save=true', { groups: [patch('c'), patch('a'), patch('b')] });
	});

	// Мутация: не возвращать прежний порядок.
	it('gives the old order back when refused', async () => {
		const store = await open();
		h.put.mockRejectedValue(new Error('no'));
		h.get.mockImplementation(async (path: string) => {
			if (path === '/groups') return { groups: server };
			throw new Error('down');
		});
		await store.move('c', 0);
		expect(order(store)).toEqual(['a', 'b', 'c']);
		expect(store.actionError).toBeInstanceOf(Error);
	});

	// Мутация: писать набор, не сверив его с тем, что есть.
	it('writes nothing when a group appeared meanwhile', async () => {
		const store = await open();
		server = [...server, full('d')];
		await store.move('c', 0);
		expect(h.put).not.toHaveBeenCalled();
		expect(store.actionError).toBe(CHANGED);
		expect(order(store)).toEqual(['a', 'b', 'c', 'd']);
	});

	// Мутация: брать имя из прежнего чтения.
	it('switches a group with its current name and target', async () => {
		const store = await open();
		server = [full('a', { name: 'новое', interface: ['nwg1', 'nwg0'] })];
		await store.toggle('a', false);
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/groups/a?save=true', { id: 'a', name: 'новое', interface: ['nwg1', 'nwg0'], enable: false });
		expect(store.pending.size).toBe(0);
	});

	// Мутация: переставлять, пока пишется выключатель.
	it('does not move while a switch is being written', async () => {
		const store = await open();
		const done = store.toggle('a', false);
		await store.move('c', 0);
		await done;
		expect(h.put).toHaveBeenCalledOnce();
		expect(order(store)).toEqual(['a', 'b', 'c']);
	});

	// Мутации: убрать подписку; не убрать её при уходе.
	it('rereads on firc.data until left', async () => {
		const store = new GroupsStore();
		const stop = store.start();
		await vi.waitFor(() => expect(store.groups).toHaveLength(3));
		server = [full('z')];
		invalidateResource('firc.data');
		await vi.waitFor(() => expect(order(store)).toEqual(['z']));
		stop();
		h.get.mockClear();
		invalidateResource('firc.data');
		invalidateResource('firc.status');
		await new Promise((done) => setTimeout(done, LISTENER_COALESCE_MS * 2));
		expect(h.get).not.toHaveBeenCalled();
	});

	it('keeps the groups when names cannot be read, and tells when groups cannot', async () => {
		h.get.mockImplementation(async (path: string) => {
			if (path.startsWith('/groups')) return { groups: server };
			throw new Error('503');
		});
		const store = await open();
		expect(order(store)).toEqual(['a', 'b', 'c']);
		expect(store.error).toBeNull();
		h.get.mockRejectedValue(new Error('down'));
		await store.load();
		expect(store.error).toBeInstanceOf(Error);
		expect(order(store)).toEqual(['a', 'b', 'c']);
	});
});
