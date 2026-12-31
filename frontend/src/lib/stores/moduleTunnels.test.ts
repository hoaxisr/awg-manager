import { afterEach, expect, it, vi } from 'vitest';
import { moduleTunnel } from '$lib/test-utils/moduleTunnel.test-helper';
import { fakeStream } from './fakeStream';

vi.mock('$lib/api/events', async () => (await import('./fakeStream')).eventsMock);
afterEach(() => vi.unstubAllGlobals());

// Мутации: сравнение id снято; пауза (threshold 0) правит check → красный.
it('проверка из потока меняет check только у своего гостя и не трогает туннели ядра', async () => {
	const rows = (url: string) => (url.includes('module-tunnels') ? [moduleTunnel({ id: 'x-a:1' }), moduleTunnel({ id: 'x-a:2' })] : [{ id: 't1', check: { state: 'ok' } }]);
	vi.stubGlobal('fetch', vi.fn(async (url: string) => new Response(JSON.stringify(rows(url)), { status: 200 })));
	const { moduleTunnels } = await import('./moduleTunnels');
	const { tunnels } = await import('./tunnels');
	await Promise.all([moduleTunnels.refetch(), tunnels.refetch()]);
	const states = () => moduleTunnels.peek().data!.map((t) => t.check.state);
	fakeStream.emit('pingcheck', { entry: { id: 'x-a:2', threshold: 3 }, check: { state: 'down' } });
	expect(states()).toEqual(['paused', 'down']);
	expect(tunnels.peek().data![0].check.state).toBe('ok');
	fakeStream.emit('pingcheck', { entry: { id: 'x-a:2', threshold: 0 }, check: { state: 'ok' } });
	expect(states()).toEqual(['paused', 'down']);
});
