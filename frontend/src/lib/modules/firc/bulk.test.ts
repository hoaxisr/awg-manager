import { beforeEach, describe, expect, it, vi } from 'vitest';
import { group } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), del: vi.fn(), post: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));

import { applyBulk } from './bulk';

const groups = [group('a', { name: 'А', interface: ['nwg0', 'nwg1'] }), group('b', { name: 'Б' }), group('c', { name: 'В' })];

beforeEach(() => {
	vi.resetAllMocks();
	h.get.mockResolvedValue({ groups });
});

describe('действие над выбранными', () => {
	// Мутации: писать файл каждой; остановиться на первом отказе; не назвать его.
	it('writes one by one, saves once and names who refused', async () => {
		h.put.mockRejectedValueOnce(new Error('нет'));
		const result = await applyBulk(['a', 'b', 'c'], () => ({ enable: false }));
		expect(h.put.mock.calls).toEqual([
			['/groups/a', { id: 'a', name: 'А', interface: ['nwg0', 'nwg1'], enable: false }],
			['/groups/b', { id: 'b', name: 'Б', interface: 'nwg0', enable: false }],
			['/groups/c?save=true', { id: 'c', name: 'В', interface: 'nwg0', enable: false }],
		]);
		expect(result.failed.map((f) => f.name)).toEqual(['А']);
		expect(h.post).not.toHaveBeenCalled();
	});

	// Мутация: не сохранять, когда отказала последняя.
	it('when the last one refused, what is done is still saved', async () => {
		h.del.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error('нет'));
		const result = await applyBulk(['a', 'b'], () => 'delete');
		expect(h.del.mock.calls).toEqual([['/groups/a'], ['/groups/b?save=true']]);
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/system/config/save');
		expect(result.failed.map((f) => f.name)).toEqual(['Б']);
	});

	it('leaves alone the ones it is not for', async () => {
		const result = await applyBulk(['a', 'b'], (g) => (g.id === 'a' ? null : { devices: { deny: ['10.0.0.2'] } }));
		expect(result.skipped).toEqual(['А']);
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/groups/b?save=true', expect.objectContaining({ devices: { allow: [], deny: ['10.0.0.2'] } }));
	});
});
