import { afterEach, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { notifications } from '$lib/stores/notifications';
import type { Row } from './api';
import { router, type Reply } from './router.test-helper';
import { Connections } from './state.svelte';

const row: Row = {
	proto: 'tcp', src: '192.0.2.24', srcPort: 51234, dst: '198.18.0.5', dstPort: 443, bytesIn: 1, bytesOut: 1, packets: 1,
	route: 'opkgtun1', host: 'video.example.com', shoesSrc: '172.18.0.1:30553',
};
const CLOSE = 'POST /api/m/shoes/connections/close';
const KILL = 'POST /api/m/connections/kill';
const done: Reply = { status: 204 };

/** Итог разрыва, что ушло и что сказано. */
async function kill(r: Row, replies: Record<string, Reply>) {
	const { sent } = router(replies);
	const store = new Connections();
	const ok = await store.kill(r);
	expect(store.busy.size).toBe(0);
	return { ok, sent, said: get(notifications).map((n) => n.message) };
}

afterEach(() => {
	vi.unstubAllGlobals();
	for (const n of get(notifications)) notifications.remove(n.id);
});

// Мутация: сначала запись роутера, источник клиента вместо `shoesSrc`, прежний текст → красный.
it('через Shoes: сначала поток в движке, потом запись роутера', async () => {
	const { ok, sent, said } = await kill(row, { [CLOSE]: done, [KILL]: done });
	expect(ok).toBe(true);
	expect(sent).toEqual([
		{ call: CLOSE, body: { proto: 'tcp', src: '172.18.0.1:30553', dst: '198.18.0.5:443' } },
		{ call: KILL, body: { proto: 'tcp', src: '192.0.2.24', srcPort: 51234, dst: '198.18.0.5', dstPort: 443 } },
	]);
	expect(said).toEqual(['Соединение 192.0.2.24 → video.example.com:443 разорвано. Новое пойдёт по нынешним правилам.']);
});

it('IPv6 уходит в скобках', async () => {
	const { sent } = await kill({ ...row, dst: 'fc00::5', shoesSrc: '[fd00::1]:5' }, { [CLOSE]: done, [KILL]: done });
	expect(sent[0].body).toEqual({ proto: 'tcp', src: '[fd00::1]:5', dst: '[fc00::5]:443' });
});

// Мутация: запись роутера удаляется и после отказа Shoes, или отказ проглочен → красный.
it('Shoes не ответил — запись не трогается, сказано как есть', async () => {
	const silent = { status: 502, body: { code: 'shoes.engine_error', message: 'shoes did not answer in time' } };
	const { ok, sent, said } = await kill(row, { [CLOSE]: silent, [KILL]: done });
	expect(ok).toBe(false);
	expect(sent.map((s) => s.call)).toEqual([CLOSE]);
	expect(said).toEqual(['Не удалось разорвать соединение: Shoes не ответил. Оно осталось в списке, попробуйте ещё раз.']);
});

// Мутация: спрашивать Shoes о каждом → красный.
it('мимо Shoes: его не спрашивают', async () => {
	const { ok, sent } = await kill({ ...row, shoesSrc: undefined }, { [KILL]: done });
	expect(ok).toBe(true);
	expect(sent.map((s) => s.call)).toEqual([KILL]);
});
