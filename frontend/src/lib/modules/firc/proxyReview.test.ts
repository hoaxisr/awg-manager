import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { live, node, tunnel } from './fixtures.test-helper';
import { portLines } from './portLines';
import ProxyTile from './ProxyTile.svelte';
import { nodesView } from './tunnelCards';
import { otherTunnel, tunnelRefusal } from './tunnelRefusal';
import { byLatency, byOrder, setSlow } from './tunnelSelect';
import { same } from './tunnelSame';
import { nodeName, sourceRows } from './tunnelSources';
import type { TunnelConfig } from './tunnelTypes';

afterEach(cleanup);

describe('карточка списка', () => {
	// Мутации: ключом строки взять имя узла или текст отказа — страница падает на повторе.
	it('survives two nodes of one name and two equal subscription failures', () => {
		const state = live('t', {
			status: 'no_node',
			nodes: [node('NL', 'down', { key: 'a:NL' }), node('NL', 'down', { key: 'b:NL' })],
			subscriptions: [
				{ name: 'A', error: 'HTTP 403' },
				{ name: 'B', error: 'HTTP 403' },
			],
		});
		render(ProxyTile, {
			tunnel: tunnel('t'),
			live: state,
			desync: [],
			preview: [],
			ctx: { interfaces: [], tunnels: [], states: [], coreTunnels: [] },
			usedBy: [],
			busy: false,
			locked: false,
			actions: [],
			ontoggle: () => {},
			onrestart: () => {},
			onremove: () => {},
		});
		expect(screen.getAllByText(m.m_proxy_sub_error({ why: 'HTTP 403' }))).toHaveLength(2);
	});

	// Мутации: `??` вместо запасного имени; имя не по хосту своего источника.
	it('names a link node without a name by its host', () => {
		const sources = [{ id: 'l', kind: 'link' as const, link: 'vless://secret@host.example:443' }];
		expect(nodeName({ key: 'l:', name: '' }, sources)).toBe('host.example:443');
		expect(nodeName({ key: 'x:', name: '' }, sources)).toBe(m.m_proxy_node());
		const state = live('t', { nodes: [{ key: 'l:', name: '', state: 'down' }] });
		expect(nodesView(state, [], sources).down[0].name).toBe('host.example:443');
		expect(sourceRows(sources, state, 0, 'ru')[0].title).toBe('host.example:443');
	});

	// Мутация: у сохранённой подписки без состояния писать «сохраните».
	it('tells an unread subscription state from an unsaved one', () => {
		const sub = { kind: 'subscription' as const, name: 'S', url: 'https://h/k' };
		expect(sourceRows([{ ...sub, id: 's' }], undefined, 0, 'ru')[0].note).toBe(m.m_firc_sub_unknown());
		expect(sourceRows([sub], undefined, 0, 'ru')[0].note).toBe(m.m_proxy_sub_unsaved());
	});
});

describe('порты', () => {
	const port = { listen: 'br0', port: 1080, node: '*' };
	const saved = tunnel('t', { inbounds: [port] });
	const state = (s: string, why?: string) => live('t', { inbounds: [{ port: 1080, state: s, why }] });

	// Мутации: писать «открыт» без слова туннеля; не отличить выключенный и несохранённый.
	it('calls a port open only when the tunnel says so', () => {
		const text = (...args: Parameters<typeof portLines>) => portLines(...args)[0].text;
		expect(text([port], saved, state('up'))).toBe(m.m_firc_port_up());
		expect(portLines([port], saved, state('busy', 'bind http://h/k'))[0]).toMatchObject({ text: m.m_firc_port_busy(), why: 'bind …' });
		expect(text([port], saved, live('t'))).toBe(m.m_firc_port_unknown());
		expect(text([port], { ...saved, enable: false }, state('up'))).toBe(m.m_firc_port_off());
		expect(text([{ ...port, listen: 'br1' }], saved, state('up'))).toBe(m.m_firc_port_unsaved());
	});
});

describe('отказ из-за другого прокси', () => {
	const tunnels = [tunnel('a', { description: 'Первый' }), tunnel('b', { description: 'Второй' })];
	const refused = new ApiError('firc.daemon', 'bad', 400, { tunnel: 'b', field: 'uplink' });

	// Мутации: показать чужой отказ как свой; назвать «другим» свой.
	it('names the guilty proxy, unless it is this one', () => {
		expect(otherTunnel(refused, 'a')).toBe('b');
		expect(otherTunnel(refused, 'b')).toBeUndefined();
		expect(tunnelRefusal(refused, tunnels, 'a')!.text).toBe(m.m_firc_refused_other({ name: 'Второй' }));
		expect(tunnelRefusal(refused, tunnels, 'b')!.text).toBe(m.m_firc_error_daemon());
	});
});

describe('переключение туда и обратно', () => {
	const merged = (t: TunnelConfig, change: Partial<TunnelConfig>) => ({ ...t, ...change });

	// Мутации: возвращать заводские значения вместо сохранённых; не вернуть проверку скорости.
	it('brings the saved values back after order → latency → order', () => {
		const base = tunnel('t', { failback: false, advanced: { timeout: 5 } });
		const there = merged(base, byLatency(base, base));
		expect(same(merged(there, byOrder(there, base)), base)).toBe(true);
	});

	it('brings the saved values back after latency → order → latency', () => {
		const base = tunnel('t', {
			select: 'latency',
			failback: false,
			tolerance: 200,
			selectedCheckInterval: 30,
			idleTimeout: 900,
			bandwidth: { url: 'u', strategy: 'throughput', interval: 600 },
		});
		const there = merged(base, byOrder(base, base));
		expect(same(merged(there, byLatency(there, base)), base)).toBe(true);
		expect(setSlow(there, true, base).bandwidth).toEqual(base.bandwidth);
	});

	// Мутация: выключение «медленных» оставляет порядок, который перевело оно само.
	it('gives the order back when only the slow switch moved it', () => {
		const base = tunnel('t');
		const on = merged(base, setSlow(base, true, base));
		expect(same(merged(on, setSlow(on, false, base, true)), base)).toBe(true);
		expect(merged(on, setSlow(on, false, base, false)).select).toBe('latency');
	});
});
