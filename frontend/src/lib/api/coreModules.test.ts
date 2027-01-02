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
	probeThirdPartyFile,
	THIRD_ARCHIVE_MAX_BYTES,
	uninstallModule,
	updateAll,
} from './coreModules';

const fetchMock = vi.fn<typeof fetch>();

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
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
		expect(await sent(listModules, '[]', 200)).toEqual({ request: ['GET', '/api/modules', undefined], result: [] });
		expect((await sent(getCatalog, '{}', 200)).request).toEqual(['GET', '/api/modules/catalog', undefined]);
	});

	it('updateAll names nothing: the core knows what is behind', async () => {
		expect(await request(updateAll)).toEqual(['POST', '/api/modules/update', undefined]);
	});

	it('applySet posts both lists', async () => {
		const both = await sent(() => applySet(['tg'], [{ name: 'terminal', settings: 'keep' }]), '{"id":7}');
		expect(both).toEqual({
			request: ['POST', '/api/modules/apply', '{"install":["tg"],"uninstall":[{"name":"terminal","settings":"keep"}]}'],
			result: { id: 7 },
		});
		// Ядро требует оба списка, и пустой.
		const [, , body] = (await sent(() => applySet(['tg'], []), '{"id":8}')).request;
		expect(body).toBe('{"install":["tg"],"uninstall":[]}');
	});

	it('uninstallModule sends force only when asked', async () => {
		const path = '/api/modules/tg/uninstall';
		expect(await request(() => uninstallModule('tg', 'delete'))).toEqual(['POST', path, '{"settings":"delete"}']);
		expect(await request(() => uninstallModule('tg', 'keep', false))).toEqual(['POST', path, '{"settings":"keep"}']);
		expect(await request(() => uninstallModule('tg', 'keep', true))).toEqual(['POST', path, '{"settings":"keep","force":true}']);
	});

	it('abortOperation is DELETE /api/modules/operation/{id}', async () => {
		expect(await request(() => abortOperation(7))).toEqual(['DELETE', '/api/modules/operation/7', undefined]);
	});

	it('single operations go to their own paths', async () => {
		expect(await request(() => installModule('tg'))).toEqual(['POST', '/api/modules/tg/install', undefined]);
		expect(await request(() => moduleAction('tg', 'reset'))).toEqual(['POST', '/api/modules/tg/reset', undefined]);
		expect(await request(() => probeThirdParty('https://a/b?k=1'))).toEqual(['POST', '/api/modules/probe', '{"url":"https://a/b?k=1"}']);
		expect(await request(() => confirmThirdParty('ab'))).toEqual(['POST', '/api/modules/confirm', '{"sha256":"ab"}']);
		expect(await request(cancelPending)).toEqual(['DELETE', '/api/modules/pending', undefined]);
		expect(await request(hideThirdError)).toEqual(['DELETE', '/api/modules/probe-error', undefined]);
	});

	it('probeThirdPartyFile posts raw octet-stream without filename or url', async () => {
		expect(THIRD_ARCHIVE_MAX_BYTES).toBe(64 * 1024 * 1024);
		const file = new File([new Uint8Array([1, 2, 3, 4])], 'x-demo.tar.zst', { type: 'application/zstd' });
		const ac = new AbortController();
		fetchMock.mockResolvedValueOnce(new Response(null, { status: 202 }));
		expect(await probeThirdPartyFile(file, ac.signal)).toBeUndefined();
		const [url, init] = fetchMock.mock.lastCall!;
		expect(url).toBe('/api/modules/probe-file');
		expect(init?.method).toBe('POST');
		expect(init?.headers).toEqual({ 'Content-Type': 'application/octet-stream' });
		expect(init?.body).toBe(file);
		expect(JSON.stringify(init?.headers)).not.toContain('x-demo.tar.zst');
	});
});
