import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { moreNodes, nodeRow } from '$lib/components/routing/proxy';
import { cardOf, hostOf, rowsOfTunnel, usedBy } from './tunnelCards';
import { group, live, node, tunnel } from './fixtures.test-helper';

const ctx = { interfaces: [{ id: 'nwg0', name: 'WAN' }], tunnels: [tunnel('nl', { description: 'Нидерланды' })], states: [], coreTunnels: [] };
const sub = tunnel('s', { description: 'Подписка', sources: [{ kind: 'subscription', url: 'https://u:key@host.example:8443/path?token=1' }] });
const bypass = tunnel('b', { description: 'Обход без сервера', desync: true, desyncFallback: 'nl' });

describe('карточка прокси FIRC', () => {
	// Мутации: вернуть адрес целиком; показать учётные данные.
	it('turns a subscription address into its host only', () => {
		expect(hostOf('https://u:key@host.example:8443/path?token=1#x')).toBe('host.example:8443');
		expect(hostOf('not a url')).toBe('');
		expect(cardOf({ ...sub, description: '' }).title).toBe('host.example:8443');
		expect(cardOf({ ...sub, description: '', sources: [{ kind: 'link', link: 'vless://secret@a' }] }).title).toBe(sub.device);
	});

	// Мутации: перепутать значок или пояснение.
	it('names what the proxy is, as the mockup does', () => {
		expect(cardOf(sub)).toEqual({ icon: 'layers', title: 'Подписка', note: m.m_firc_proxy_by_sub() });
		expect(cardOf(bypass)).toEqual({ icon: 'shield', title: 'Обход без сервера', note: m.m_firc_desync_note() });
		const link = { kind: 'link' as const };
		expect(cardOf({ ...sub, sources: [link] }).note).toBe(m.m_firc_proxy_by_link());
		expect(cardOf({ ...sub, sources: [link, { kind: 'subscription' }] }).note).toBe(m.m_firc_proxy_by_both());
	});

	// Мутации: запасные не считать; брать `down` за рабочий; не показывать отказ подписки;
	// задержка из одного рукопожатия.
	it('lists working nodes and the reserve', () => {
		const state = live('s', {
			nodes: [
				node('NL-3', 'active', { check: { handshakeMs: 41, firstByteMs: 52 }, speed: { mbps: 186 } }),
				node('DE-1', 'active', { check: { handshakeMs: null, firstByteMs: 52 } }),
				node('FR-1', 'active', { check: { handshakeMs: 41, firstByteMs: null } }),
				node('x', 'reserve'),
				node('y', 'reserve'),
				node('z', 'down'),
			],
		});
		expect(rowsOfTunnel(sub, state, 0, ctx)).toEqual([nodeRow('NL-3', 93, 186), nodeRow('DE-1', 52), nodeRow('FR-1'), moreNodes(2)]);
		expect(rowsOfTunnel(sub, live('s', { subscriptions: [{ name: 's', error: 'x http://h/p?k=1 y' }] }), 0, ctx)).toEqual([
			{ dot: 'success', title: m.m_firc_state_working() },
			{ dot: 'error', title: m.m_firc_proxy_sub_failed(), note: 'x … y' },
		]);
	});

	// Мутации: показать узлы выключенного или неработающего; перепутать причину.
	it('says what is wrong instead of nodes', () => {
		const nodes = [node('NL', 'active'), node('r', 'reserve')];
		const row = (status: Parameters<typeof live>[1]) => rowsOfTunnel(sub, live('s', { nodes, ...status }), 0, ctx);
		expect(rowsOfTunnel({ ...sub, enable: false }, live('s', { nodes }), 0, ctx)).toEqual([{ dot: 'muted', title: m.tunnel_state_off() }]);
		expect(rowsOfTunnel(sub, undefined, 0, ctx)).toEqual([]);
		expect(row({ status: 'no_node' })).toEqual([{ dot: 'error', title: m.m_firc_proxy_no_node() }]);
		expect(row({ status: 'waiting' })).toEqual([{ dot: 'warning', title: m.m_firc_proxy_waiting() }]);
		expect(row({ status: 'router', router: { state: 'foreign' } })).toEqual([{ dot: 'error', title: m.m_firc_proxy_router_failed() }]);
		expect(row({ status: 'router', router: { state: 'pending' } })).toEqual([{ dot: 'muted', title: m.m_firc_proxy_router() }]);
	});

	// Мутации: пропустить счёт, запасной путь или его имя.
	it('says how the bypass is doing', () => {
		const state = live('b', { desyncKeys: 214 });
		expect(rowsOfTunnel(bypass, state, 3, ctx)).toEqual([
			{ dot: 'success', title: m.m_firc_state_working() },
			{ title: m.m_firc_desync_found({ count: 214 }) },
			{ title: m.m_firc_desync_missed({ count: 3 }), note: m.m_firc_desync_via({ name: 'Нидерланды' }) },
		]);
		expect(rowsOfTunnel({ ...bypass, desyncFallback: 'iface:nwg0' }, state, 3, ctx)[2].note).toBe(m.m_firc_desync_via({ name: 'WAN' }));
		expect(rowsOfTunnel({ ...bypass, desyncFallback: undefined }, live('b', { desyncKeys: 0 }), 0, ctx)).toHaveLength(1);
	});

	// Мутации: сверять по id вместо устройства; терять группу с запасным.
	it('finds the groups that go through its device', () => {
		const groups = [group('a', { interface: ['nwg0', sub.device] }), group('b', { interface: sub.id })];
		expect(usedBy(sub, groups)).toEqual([{ title: 'a', href: '/engine/firc/groups/a' }]);
	});
});
