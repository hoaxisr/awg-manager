import { describe, it, expect } from 'vitest';
import type { AWGTagInfo, SingboxTunnel } from '$lib/types';
import type { TunnelsSnapshot } from '$lib/stores/tunnels';
import { detourChoices, detourState, interfaceUp, withEgress } from './cascade';

const awg: AWGTagInfo[] = [{ tag: 'awg-nl', label: 'Нидерланды', kind: 'managed', iface: 'opkgtun0' }];
const tun = (tag: string, detour?: string) => ({ tag, detour }) as SingboxTunnel;
const values = (g: ReturnType<typeof detourChoices>) => g.flatMap((x) => x.items.map((i) => i.value));

describe('withEgress', () => {
	it('пишет только непустое и убирает остальное', () => {
		const base = { type: 'vless', bind_interface: 'eth3', detour: 'a' };
		expect(withEgress(base, '', 'awg-nl')).toEqual({ type: 'vless', detour: 'awg-nl' });
		expect(withEgress(base, 'eth3', '')).toEqual({ type: 'vless', bind_interface: 'eth3' });
		expect(withEgress(base, '', '')).toEqual({ type: 'vless' });
	});
});

describe('detourChoices', () => {
	const tunnels = [tun('self'), tun('b', 'self'), tun('c', 'b'), tun('d', 'awg-nl'), tun('x', 'y'), tun('y', 'x')];

	it('не предлагает себя и всех, кто идёт через тебя по цепочке', () => {
		expect(values(detourChoices(awg, tunnels, 'self'))).toEqual(['awg-nl', 'd', 'x', 'y']);
	});

	it('туннели, через которые подключаться нельзя, не показывает', () => {
		const kinds = ['direct', 'desync', 'desync2', 'selector', 'urltest', 'fallback', 'vless'];
		const list = kinds.map((protocol) => ({ tag: protocol, protocol }) as unknown as SingboxTunnel);
		expect(values(detourChoices([], list, ''))).toEqual(['vless']);
	});

	it('подписке (без своего тега) доступны все', () => {
		expect(values(detourChoices(awg, tunnels, ''))).toEqual(['awg-nl', 'self', 'b', 'c', 'd', 'x', 'y']);
	});
});

describe('detourState', () => {
	const snap = (status: string, system: 'up' | 'down' = 'up') =>
		({
			tunnels: [{ interfaceName: 'opkgtun0', status }],
			system: [{ interfaceName: 'nwg5', status: system }],
			external: [],
		}) as unknown as TunnelsSnapshot;
	const tunnels = [tun('via', 'awg-nl'), tun('via2', 'via'), tun('x', 'y'), tun('y', 'x')];

	it('имя выхода — подпись AWG или тег', () => {
		expect(detourState('awg-nl', awg, tunnels, new Map()).name).toBe('Нидерланды');
		expect(detourState('via', awg, tunnels, new Map()).name).toBe('via');
		expect(detourState('руками', awg, tunnels, new Map()).name).toBe('руками');
	});

	it.each(['stopped', 'disabled', 'needs_start', 'not_created'])('туннель %s — выход не работает', (s) => {
		expect(detourState('awg-nl', awg, tunnels, interfaceUp(snap(s))).broken).toBe(true);
	});

	it.each(['running', 'broken', 'starting'])('туннель %s — интерфейс есть', (s) => {
		expect(detourState('awg-nl', awg, tunnels, interfaceUp(snap(s))).broken).toBe(false);
	});

	it('системный интерфейс down — не работает', () => {
		const sys: AWGTagInfo[] = [{ tag: 's', label: 'S', kind: 'system', iface: 'nwg5' }];
		expect(detourState('s', sys, [], interfaceUp(snap('running', 'down'))).broken).toBe(true);
	});

	it('туннель через неработающий выход тоже не работает, по всей цепочке', () => {
		const up = interfaceUp(snap('stopped'));
		expect(detourState('via2', awg, tunnels, up).broken).toBe(true);
		expect(detourState('via2', awg, tunnels, interfaceUp(snap('running'))).broken).toBe(false);
	});

	it('нет данных об интерфейсе или кольцо — не пугаем', () => {
		expect(detourState('awg-nl', awg, tunnels, interfaceUp(null)).broken).toBe(false);
		expect(detourState('x', awg, tunnels, new Map()).broken).toBe(false);
	});
});
