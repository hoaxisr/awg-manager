import { afterEach, expect, it, vi } from 'vitest';
import { api } from './client';
import { isOutboundReferencedError } from '$lib/utils/outboundReferenced';

afterEach(() => vi.unstubAllGlobals());

const details = { tunnelId: 't', deviceProxy: false, routerRules: null, routerOther: null, singboxTunnels: ['b'] };

it.each([
	['переименование туннеля', () => api.singboxRenameTunnel('a', 'c')],
	['правка туннеля', () => api.singboxUpdateTunnel('a', { type: 'direct' })],
	['удаление выхода AWG', () => api.deleteAWGOutbound('a')],
	['правка выхода AWG', () => api.updateAWGOutbound('a', { tag: 'c', bind_interface: 'x' })],
	['удаление составного выхода', () => api.singboxRouterDeleteOutbound('a')],
	['удаление составного выхода FakeIP', () => api.singboxFakeIPDeleteOutbound('a')],
])('%s: отказ «используется» открывает общее окно', async (_name, call) => {
	vi.stubGlobal(
		'fetch',
		vi.fn(async () =>
			new Response(JSON.stringify({ error: 'tunnel_referenced', details }), {
				status: 409,
				headers: { 'content-type': 'application/json' },
			}),
		),
	);
	const err = await (call() as Promise<unknown>).catch((e: unknown) => e);
	expect(isOutboundReferencedError(err)).toBe(true);
	expect((err as { details: typeof details }).details.singboxTunnels).toEqual(['b']);
});
