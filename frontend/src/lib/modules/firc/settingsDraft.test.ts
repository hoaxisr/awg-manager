import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { settingsRes } from './fixtures.test-helper';
import { SettingsDraft } from './settingsDraft.svelte';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock('./api', () => ({ v1: { get: h.get, put: h.put } }));

let server = settingsRes();
beforeEach(() => {
	vi.resetAllMocks();
	server = settingsRes();
	h.get.mockImplementation(async (path: string) => (path === '/system/settings' ? server : { interfaces: [] }));
	h.put.mockResolvedValue({ pendingRestart: ['app.link'] });
});
async function loaded() {
	const draft = new SettingsDraft();
	await draft.load();
	return draft;
}

describe('черновик настроек', () => {
	// Мутации: слать всё; слать и возвращённое назад.
	it('saves only what differs', async () => {
		const draft = await loaded();
		expect(draft.dirty).toBe(false);
		draft.set('app.check.interval', '45');
		draft.set('app.check.timeout', '7');
		draft.set('app.check.timeout', '5');
		draft.set('app.dnsProxy.disableStats', false);
		expect(draft.dirty).toBe(true);
		server = settingsRes({ 'app.check.interval': 45, 'app.dnsProxy.disableStats': true }, ['app.link']);
		await draft.save();
		expect(h.put).toHaveBeenCalledWith('/system/settings', {
			settings: { 'app.check.interval': 45, 'app.dnsProxy.disableStats': true },
		});
		expect(draft.dirty).toBe(false);
		expect(draft.pendingRestart).toEqual(['app.link']);
	});

	it('names the refused field and keeps the typed value', async () => {
		const draft = await loaded();
		h.put.mockRejectedValue(new ApiError('firc.daemon', '10 to 3600 seconds', 400, { field: 'app.check.interval' }));
		draft.set('app.check.interval', '1');
		await draft.save();
		expect(draft.refused).toBe('app.check.interval');
		expect(draft.shown('app.check.interval')).toBe('1');
		draft.set('app.check.interval', '10');
		expect(draft.refused).toBeNull();
	});

	// Мутации: затирать черновик перечитыванием; не замечать чужую правку того же поля.
	it('a rereading keeps the draft and tells about a foreign change of the same field', async () => {
		const draft = new SettingsDraft();
		const stop = draft.start();
		await vi.waitFor(() => expect(draft.res).not.toBeNull());
		draft.set('app.check.interval', '45');
		server = settingsRes({ 'app.check.timeout': 9 });
		invalidateResource('firc.data');
		await vi.waitFor(() => expect(draft.shown('app.check.timeout')).toBe('9'));
		expect(draft.shown('app.check.interval')).toBe('45');
		expect(draft.conflict).toBe(false);
		server = settingsRes({ 'app.check.interval': 60 });
		invalidateResource('firc.status');
		await vi.waitFor(() => expect(draft.conflict).toBe(true));
		await draft.save();
		expect(h.put).not.toHaveBeenCalled();
		draft.keep();
		expect(draft.conflict).toBe(false);
		expect(draft.changed).toEqual({ 'app.check.interval': 45 });
		draft.cancel();
		expect(draft.shown('app.check.interval')).toBe('60');
		stop();
	});

	// Мутация: считать набранное и возвращённое правкой и после перечитывания.
	it('a field typed back follows the server', async () => {
		const draft = await loaded();
		draft.set('app.check.interval', '30');
		server = settingsRes({ 'app.check.interval': 60 });
		await draft.load();
		expect(draft.shown('app.check.interval')).toBe('60');
		expect(draft.dirty).toBe(false);
	});
});
