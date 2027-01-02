// Заглушка `ctx` панели; подписки отдают последнего подписчика через `mock.lastCall`.
import { vi } from 'vitest';
import type { ThirdPartyCtx } from '$lib/shell/thirdParty';

export function fakeCtx(path = '/foo') {
	const method = () => vi.fn<(path: string, body?: unknown, init?: unknown) => Promise<unknown>>(async () => ({}));
	return {
		core: { get: method(), text: method(), post: method(), put: method(), patch: method(), del: method() },
		api: { sse: vi.fn(), ws: vi.fn() },
		now: vi.fn(() => Date.now()),
		locale: 'ru' as const,
		title: 'Foo',
		url: new URL(path, location.origin),
		go: vi.fn(async () => {}),
		notify: vi.fn(),
		onLocale: vi.fn<ThirdPartyCtx['onLocale']>(() => () => {}),
		onUrl: vi.fn<ThirdPartyCtx['onUrl']>(() => () => {}),
		beforeGo: vi.fn<ThirdPartyCtx['beforeGo']>(() => () => {}),
		onInvalidated: vi.fn<ThirdPartyCtx['onInvalidated']>(() => () => {}),
		onStream: vi.fn<ThirdPartyCtx['onStream']>(() => () => {}),
	} as unknown as FakeCtx;
}

type Mocked<T> = { [K in keyof T]: T[K] extends (...args: never[]) => unknown ? ReturnType<typeof vi.fn<T[K]>> : T[K] };
export type FakeCtx = ThirdPartyCtx & Mocked<Omit<ThirdPartyCtx, 'core'>> & { core: Mocked<ThirdPartyCtx['core']> };
