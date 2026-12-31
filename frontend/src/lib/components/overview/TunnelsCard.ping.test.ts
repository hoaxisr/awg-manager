import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { CheckEntry, CheckProbe, CheckState } from '$lib/api/tunnels';
import { fakeStream } from '$lib/stores/fakeStream';
import { entry } from '$lib/utils/checks.test-helper';

const { log } = vi.hoisted(() => ({ log: vi.fn<() => Promise<{ entries: CheckEntry[]; next: number }>>() }));

// Подписка стора туннелей компонентов — на всю жизнь приложения, а не компонента.
vi.mock('$lib/stores/checkStream', () => ({ followChecks: () => {} }));
vi.mock('$lib/api/moduleTunnels', () => ({ listModuleTunnels: async () => [] }));
vi.mock('$lib/api/tunnels', () => ({ getCheckLog: log }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/stores/traffic.svelte', async (original) => ({ ...(await original<object>()), traffic: { data: null } }));
vi.mock('$lib/stores/tunnels', async () => {
	const { writable } = await import('svelte/store');
	const tunnel = (id: string, state: CheckState, last?: Partial<CheckProbe>, holds?: string[]) => ({
		id,
		name: id,
		state: 'running',
		rx: 0,
		tx: 0,
		backend: 'kernel',
		interface: { awg: {} },
		check: { state, last, holds },
	});
	return {
		tunnels: writable({
			data: [
				tunnel('отвечает', 'ok', { ok: true, latencyMs: 48 }),
				tunnel('молчит', 'down', { ok: false }, ['Гости']),
				tunnel('пауза', 'paused', { ok: true, latencyMs: 30 }),
				tunnel('без проверки', 'off'),
			],
		}),
	};
});

import TunnelsCard from './TunnelsCard.svelte';

const silent = { ok: false, latencyMs: undefined, cause: 'no_link' as const };

beforeEach(() => {
	log.mockReset().mockResolvedValue({
		entries: [entry(1, { id: 'отвечает' }), entry(2, { id: 'молчит', ...silent }), entry(3, { id: 'пауза' })],
		next: 3,
	});
});
afterEach(cleanup);

async function show() {
	const view = render(TunnelsCard);
	// Чтение журнала — цепочка промисов: дождаться её целиком.
	await new Promise((done) => setTimeout(done));
	await tick();
	return view;
}

function ping(name: string) {
	const li = screen.getByRole('link', { name }).closest('li')!;
	const latency = li.querySelector('.latency');
	return {
		latency: latency?.textContent?.replace(/\s+/g, ' '),
		silent: latency?.classList.contains('silent'),
		bars: li.querySelectorAll('[role="img"] > i.ok, [role="img"] > i.fail').length,
		strip: li.querySelector('[role="img"]')?.getAttribute('aria-label')?.replace(/\s+/g, ' '),
	};
}

it('лента и задержка: ответ, молчание, пауза, выключенная проверка', async () => {
	await show();
	expect(ping('отвечает')).toMatchObject({ latency: '48 мс', silent: false, bars: 1 });
	expect(ping('отвечает').strip).toContain('Удачных проверок: 100 %.');
	expect(ping('молчит')).toMatchObject({ latency: 'нет ответа', silent: true, bars: 1 });
	expect(ping('пауза')).toEqual({ latency: '—', silent: false, bars: 0, strip: 'Проверок нет' });
	expect(ping('без проверки')).toEqual({ latency: undefined, silent: undefined, bars: 0, strip: undefined });
});

it('один запрос на все туннели, дальше поток; с уходом карточки подписка снята', async () => {
	const { unmount } = await show();
	fakeStream.emit('pingcheck', { entry: entry(4, { id: 'отвечает', ...silent }) });
	await tick();
	expect(ping('отвечает').bars).toBe(2);
	expect(ping('молчит').bars).toBe(1);
	expect(log.mock.calls).toEqual([[undefined, 0, 40]]);
	unmount();
	expect(fakeStream.size()).toBe(0);
});

it('журнал не прочитался — без ленты, задержка из туннеля', async () => {
	log.mockRejectedValue(new Error('нет'));
	await show();
	expect(ping('отвечает')).toMatchObject({ latency: '48 мс', strip: undefined });
	expect(ping('молчит')).toMatchObject({ latency: 'нет ответа', strip: undefined });
});

it('удержание видно в строке туннеля', async () => {
	await show();
	const row = (name: string) => screen.getByRole('link', { name }).closest('li')!.textContent;
	expect(row('молчит')).toContain('Исключён из политики «Гости» до восстановления связи');
	expect(row('отвечает')).not.toContain('Исключён');
});
