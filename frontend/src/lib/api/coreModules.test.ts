import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
	abortOperation,
	applySet,
	cancelPending,
	confirmThirdParty,
	getCatalog,
	hideThirdError,
	installModule,
	listModules,
	moduleAction,
	probeThirdParty,
	uninstallModule,
} from './coreModules';

const fetchMock = vi.fn<typeof fetch>();

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
	vi.stubEnv('VITE_CORE_TARGET', 'http://127.0.0.1:8090');
});
afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
	vi.unstubAllEnvs();
});

/** Что ушло ядру: метод, путь, тело. */
async function sent(call: () => Promise<unknown>, answer: string | null = null, status = 202) {
	fetchMock.mockResolvedValueOnce(new Response(answer, { status }));
	const result = await call();
	const [url, init] = fetchMock.mock.lastCall!;
	return { request: [init?.method, url, init?.body], result };
}
const request = async (call: () => Promise<unknown>) => (await sent(call)).request;

describe('coreModules', () => {
	it('reads the list and the catalog from the core', async () => {
		expect(await sent(listModules, '[]', 200)).toEqual({ request: ['GET', '/_core/api/modules', undefined], result: [] });
		expect((await sent(getCatalog, '{}', 200)).request).toEqual(['GET', '/_core/api/modules/catalog', undefined]);
	});

	it('applySet posts both lists', async () => {
		const both = await sent(() => applySet(['tg'], [{ name: 'terminal', settings: 'keep' }]), '{"id":7}');
		expect(both).toEqual({
			request: ['POST', '/_core/api/modules/apply', '{"install":["tg"],"uninstall":[{"name":"terminal","settings":"keep"}]}'],
			result: { id: 7 },
		});
		// Ядро требует оба списка, и пустой.
		const [, , body] = (await sent(() => applySet(['tg'], []), '{"id":8}')).request;
		expect(body).toBe('{"install":["tg"],"uninstall":[]}');
	});

	it('uninstallModule sends force only when asked', async () => {
		const path = '/_core/api/modules/tg/uninstall';
		expect(await request(() => uninstallModule('tg', 'delete'))).toEqual(['POST', path, '{"settings":"delete"}']);
		expect(await request(() => uninstallModule('tg', 'keep', false))).toEqual(['POST', path, '{"settings":"keep"}']);
		expect(await request(() => uninstallModule('tg', 'keep', true))).toEqual(['POST', path, '{"settings":"keep","force":true}']);
	});

	it('abortOperation is DELETE /api/modules/operation/{id}', async () => {
		expect(await request(() => abortOperation(7))).toEqual(['DELETE', '/_core/api/modules/operation/7', undefined]);
	});

	it('single operations go to their own paths', async () => {
		expect(await request(() => installModule('tg'))).toEqual(['POST', '/_core/api/modules/tg/install', undefined]);
		expect(await request(() => moduleAction('tg', 'reset'))).toEqual(['POST', '/_core/api/modules/tg/reset', undefined]);
		expect(await request(() => probeThirdParty('https://a/b?k=1'))).toEqual(['POST', '/_core/api/modules/probe', '{"url":"https://a/b?k=1"}']);
		expect(await request(() => confirmThirdParty('ab'))).toEqual(['POST', '/_core/api/modules/confirm', '{"sha256":"ab"}']);
		expect(await request(cancelPending)).toEqual(['DELETE', '/_core/api/modules/pending', undefined]);
		expect(await request(hideThirdError)).toEqual(['DELETE', '/_core/api/modules/probe-error', undefined]);
	});
});
