// Какие запросы шлют функции api: метод, путь и тело.
import { expect, vi } from 'vitest';

export type CoreCall = [call: () => Promise<unknown>, method: string, url: string, body?: unknown];

/** Подменяет `fetch`: после теста — `vi.unstubAllGlobals()`. */
export async function expectCorePaths(calls: CoreCall[]): Promise<void> {
	const fetchMock = vi.fn(async (_url: string, _init?: RequestInit) => new Response('{}', { status: 200 }));
	vi.stubGlobal('fetch', fetchMock);
	for (const [call, method, url, body] of calls) {
		fetchMock.mockClear();
		await call();
		const [u, init] = fetchMock.mock.calls[0];
		expect([init?.method, u, init?.body && JSON.parse(init.body as string)]).toEqual([method, url, body]);
	}
}
