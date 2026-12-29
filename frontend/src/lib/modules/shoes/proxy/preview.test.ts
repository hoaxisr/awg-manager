import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { SourcePreview } from './preview.svelte';

const h = vi.hoisted(() => ({ postPreview: vi.fn() }));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));

const answer = (preview: string) => ({ preview, usage: null, skipped: 0, nodes: [] });
const gone = () => new ApiError('shoes.preview_gone', 'm', 409);
const URL_ = 'https://panel.example/sub';

beforeEach(() => {
	h.postPreview.mockReset();
});

async function downloaded() {
	h.postPreview.mockResolvedValueOnce(answer('v1'));
	const p = new SourcePreview({ url: URL_ });
	await p.download();
	return p;
}

describe('subscription preview', () => {
	it('other conditions go by the id, without another download', async () => {
		const p = await downloaded();
		h.postPreview.mockResolvedValueOnce(answer('v1'));
		await p.filter([{ word: 'nl' }], []);
		expect(h.postPreview.mock.lastCall).toEqual([{ preview: 'v1', keep: [{ word: 'nl' }], drop: [] }]);
	});

	// Мутация: не ловить preview_gone → красный.
	it('a forgotten preview is downloaded again with the new conditions', async () => {
		const p = await downloaded();
		h.postPreview.mockRejectedValueOnce(gone()).mockResolvedValueOnce(answer('v2'));
		await p.filter([], [{ country: 'RU' }]);
		expect(h.postPreview.mock.lastCall).toEqual([{ url: URL_, keep: [], drop: [{ country: 'RU' }] }]);
		expect([p.result?.preview, p.error]).toEqual(['v2', null]);
	});

	// Мутация: после нового скачивания сразу сохранить → красный.
	it('a save of a forgotten preview shows the new one and does not save it', async () => {
		const p = await downloaded();
		const send = vi.fn().mockRejectedValueOnce(gone());
		h.postPreview.mockResolvedValueOnce(answer('v2'));
		expect(await p.save(send)).toBe(false);
		expect([send.mock.calls, p.result?.preview]).toEqual([[['v1']], 'v2']);
		send.mockResolvedValueOnce(undefined);
		expect(await p.save(send)).toBe(true);
		expect(send.mock.lastCall).toEqual(['v2']);
	});

	it('other refusals of a save go to the caller and nothing is downloaded', async () => {
		const p = await downloaded();
		const e = new ApiError('shoes.too_many_nodes', 'm', 409);
		await expect(p.save(() => Promise.reject(e))).rejects.toBe(e);
		expect(h.postPreview).toHaveBeenCalledTimes(1);
	});
});
