import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError, onAuthLoss } from '$lib/api/core';
import { getNote, putNote } from './api';

const fetchMock = vi.fn();

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
});

describe('hello api', () => {
	it('getNote returns bare body', async () => {
		fetchMock.mockResolvedValue(new Response(JSON.stringify({ note: 'hi', tunnelsRunning: 2 }), { status: 200 }));
		expect(await getNote()).toEqual({ note: 'hi', tunnelsRunning: 2 });
		expect(fetchMock).toHaveBeenCalledTimes(1);
		expect(fetchMock.mock.calls[0][0]).toBe('/api/m/hello/note');
	});

	it('putNote sends PUT with JSON body to /api/m/hello/note', async () => {
		fetchMock.mockResolvedValue(new Response(null, { status: 204 }));
		await putNote('текст');
		const [url, init] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/m/hello/note');
		expect(init.method).toBe('PUT');
		expect(init.headers).toMatchObject({ 'Content-Type': 'application/json' });
		expect(JSON.parse(init.body)).toEqual({ note: 'текст' });
	});

	it('error maps code and status', async () => {
		fetchMock.mockResolvedValue(
			new Response(JSON.stringify({ code: 'hello.note_too_long', message: 'm' }), { status: 400 }),
		);
		const err = await putNote('x').catch((e: unknown) => e);
		expect(err).toBeInstanceOf(ApiError);
		expect(err).toMatchObject({ code: 'hello.note_too_long', message: 'm', status: 400 });
	});

	it('goes through apiFor: 401 reaches the shell', async () => {
		const lost = vi.fn();
		const off = onAuthLoss(lost);
		try {
			for (const call of [() => getNote(), () => putNote('x')]) {
				fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ code: 'auth_required', message: 'm' }), { status: 401 }));
				await expect(call()).rejects.toMatchObject({ code: 'auth_required', status: 401 });
			}
		} finally {
			off();
		}
		expect(lost.mock.calls).toEqual([['auth_required'], ['auth_required']]);
	});
});
