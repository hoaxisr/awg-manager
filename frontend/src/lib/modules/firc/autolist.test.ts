// Стор: что пишет по каждому действию и что перечитывает.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { autolistState, candidate } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), post: vi.fn(), del: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));

import { AutolistStore } from './autolist.svelte';

let exclude: string[];
let state = autolistState();
const changed = vi.fn();

async function open() {
	const store = new AutolistStore(changed);
	await store.load();
	return store;
}
const put = (key: string, value: unknown) => ['/system/settings', { settings: { [`app.autolist.${key}`]: value } }];

beforeEach(() => {
	exclude = ['old.org'];
	state = autolistState({ candidates: [candidate('a.org')] });
	h.get.mockImplementation(async (path: string) => {
		if (path === '/system/autolist') return state;
		if (path === '/system/hosts') return { hosts: [{ name: 'Телевизор', ip: '10.0.0.2' }] };
		return { settings: { 'app.autolist.enabled': true, 'app.autolist.group': 'g', 'app.autolist.exclude': exclude } };
	});
});
afterEach(() => vi.resetAllMocks());

describe('стор «Не открываются»', () => {
	it('reads the state and the settings', async () => {
		const store = await open();
		expect(store.settings).toEqual({ enabled: true, mode: 'candidates', group: 'g', exclude: ['old.org'] });
		expect(store.state?.candidates).toHaveLength(1);
		expect(store.hosts.hosts).toMatchObject([{ name: 'Телевизор' }]);
	});

	it('writes one setting at a time', async () => {
		const store = await open();
		await store.setEnabled(false);
		await store.setMode('add');
		await store.setGroup('x');
		expect(h.put.mock.calls).toEqual([put('enabled', false), put('mode', 'add'), put('group', 'x')]);
	});

	it('keeps the refusal of the daemon', async () => {
		const store = await open();
		h.put.mockRejectedValue(new Error('needs a group'));
		await store.setEnabled(true);
		expect(store.actionError).toEqual(new Error('needs a group'));
		expect(store.pending.size).toBe(0);
	});

	// Мутации: писать прочитанный раньше список; потерять прежние; не скрыть найденное.
	it('adds an exclusion to the fresh list and drops the find', async () => {
		const store = await open();
		exclude = ['old.org', 'other.org'];
		await store.never('a.org');
		expect(h.put.mock.calls).toEqual([put('exclude', ['old.org', 'other.org', 'a.org'])]);
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/system/autolist/candidates/a.org/dismiss');
	});

	// Мутации: не перечитывать группы; не скрывать найденное; скрывать то, чего нет.
	it('removes a rule, hides the find and rereads the groups', async () => {
		const store = await open();
		await store.remove('g', 'r', 'a.org');
		expect(h.del).toHaveBeenCalledExactlyOnceWith('/groups/g/rules/r?save=true');
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/system/autolist/candidates/a.org/dismiss');
		expect(changed).toHaveBeenCalledOnce();
		h.post.mockClear();
		await store.remove('g', 'r2', 'gone.org');
		expect(h.post).not.toHaveBeenCalled();
	});

	it('rereads the groups after adding, even refused', async () => {
		const store = await open();
		h.post.mockRejectedValue(new Error('409'));
		await store.add('a.org');
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/system/autolist/candidates/a.org/add');
		expect(changed).toHaveBeenCalledOnce();
		expect(store.actionError).toBeInstanceOf(Error);
	});

	it('writes an address as a rule for that port only', async () => {
		const store = await open();
		const address = { address: 'fd00::1', outcome: 'failed' as const, proto: 'udp' as const, port: 53, ptr: 'x.example', name: '', fails: 1, clients: [], lastAt: 1, groups: ['g'] };
		await store.addAddress('k', 'g', address);
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/groups/g/rules?save=true', {
			type: 'subnet6',
			rule: 'fd00::1/128',
			enable: true,
			proto: 'udp',
			ports: '53',
			comment: 'x.example',
		});
	});

	// Мутация: убрать подписку.
	it('rereads on firc.data', async () => {
		const store = new AutolistStore();
		const stop = store.start();
		await vi.waitFor(() => expect(store.state).not.toBeNull());
		state = autolistState();
		invalidateResource('firc.data');
		await vi.waitFor(() => expect(store.state?.candidates).toHaveLength(0));
		stop();
	});
});
