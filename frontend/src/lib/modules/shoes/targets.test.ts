import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel, Group, Nodes } from './api';
import { members, model, proxy, proxyMember, shoesState } from './fixtures.test-helper';
import GroupCard from './GroupCard.svelte';
import GroupDrawer from './GroupDrawer.svelte';
import TargetSelect from './TargetSelect.svelte';
import { withProxies } from './targets';
import { targetNote } from './ruleWords';
import { groupNow, targetView, tunnelUse, tunnelView } from './view';
import { viaOptions } from './words';

const T: CoreTunnel = { id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' };
const OFF = proxy({ id: 'p2', title: 'Старый', enabled: false });
const ALL = withProxies([T], [proxy(), OFF])!;
const G: Group = { tag: 'g', title: 'Быстрые', kind: 'selector', members: [...members('t-1'), proxyMember('p1')] };
const NODES: Nodes = {
	tunnels: [],
	proxies: [{ id: 'p1', name: 'Франкфурт VPN', now: 'k', udpNow: null, nodes: [{ key: 'k', name: 'DE', delayMs: 33, udp: true }] }],
	groups: [{ tag: 'g', kind: 'selector', now: 'p1', members: ['t-1', 'p1'] }],
};

afterEach(cleanup);

describe('proxies among targets', () => {
	it('the list is known only with both halves', () => {
		expect([withProxies(null, []), withProxies([T], null)]).toEqual([null, null]);
		expect(ALL.map((x) => x.id)).toEqual(['t-1', 'proxy:p1', 'proxy:p2']);
	});

	// Мутация: проверять прокси как туннель → красный.
	it('a proxy is off, deleted or unknown', () => {
		const use = (id: string) => tunnelUse(id, shoesState(), ALL);
		expect([use('proxy:p1'), use('proxy:p2'), use('proxy:p9'), tunnelUse('proxy:p9', null, null)]).toEqual([
			'unknown',
			'off',
			'deleted',
			'unknown',
		]);
	});

	// Мутация: не переводить id движка в ключ участника → красный.
	it('the node of a group that is a proxy is its proxy', () => {
		expect(groupNow(G, shoesState(), NODES).tunnel).toBe('proxy:p1');
		expect(tunnelView('proxy:p1', shoesState(), NODES, ALL)).toMatchObject({ name: 'Франкфурт VPN', delayMs: 33 });
		expect(tunnelView('proxy:p9', shoesState(), NODES, ALL).name).toBe('Прокси');
	});

	// Мутация: брать слова туннеля → красный.
	it('a rule row says that its proxy is off or deleted', () => {
		const note = (proxy: string) => targetNote(targetView({ proxy }, model(), shoesState(), null, ALL), true);
		expect([note('p2'), note('p9'), note('p1')]).toEqual(['прокси выключен', 'прокси удалён', '']);
	});

	it('a list is not downloaded through a proxy', () => {
		expect(viaOptions(model(), null, ALL, null).map((o) => o.value)).toEqual(['', 't-1']);
	});

	// Мутация: прокси в разделе «Туннели» или target без proxy → красный.
	it('a proxy is chosen as a target from its own section, an off one is marked', async () => {
		const onchange = vi.fn();
		render(TargetSelect, { props: { target: 'direct', model: model(), state: null, tunnels: ALL, label: 'Куда', onchange, onnewgroup: vi.fn() } });
		await fireEvent.click(screen.getByRole('button', { name: 'Куда' }));
		expect(screen.getByText('Прокси')).toBeInTheDocument();
		expect(screen.getByRole('option', { name: 'Старый (выключен)' })).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('option', { name: 'Франкфурт VPN' }));
		expect(onchange).toHaveBeenCalledWith({ proxy: 'p1' });
	});

	// Мутация: не показывать подсказку → красный.
	it('a deleted proxy says so instead of an empty place', () => {
		render(TargetSelect, { props: { target: { proxy: 'p9' }, model: model(), state: null, tunnels: ALL, label: 'Куда', onchange: vi.fn(), onnewgroup: vi.fn() } });
		expect(screen.getByText('Прокси (удалён)')).toBeInTheDocument();
		expect(screen.getByText('Этот прокси удалён — выберите другое направление')).toBeInTheDocument();
	});

	// Мутация: собирать участников только из туннелей → красный.
	it('a group takes proxies and keeps their order', async () => {
		const ondone = vi.fn();
		render(GroupDrawer, { props: { group: G, model: model({ groups: [G] }), state: null, tunnels: ALL, ondone, onclose: vi.fn(), ondelete: vi.fn() } });
		expect(screen.getByRole('heading', { name: 'Туннели и прокси' })).toBeInTheDocument();
		await fireEvent.click(screen.getByLabelText('Старый (выключен)'));
		await fireEvent.click(screen.getByRole('button', { name: 'Франкфурт VPN: выше' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Готово' }));
		expect(ondone.mock.lastCall![0].members).toEqual([proxyMember('p1'), ...members('t-1'), proxyMember('p2')]);
		expect(screen.queryByText('Прокси из группы удалён')).toBeNull();
	});

	it('a deleted proxy of a group is named in the window', () => {
		const gone = { ...G, members: [proxyMember('p9')] };
		render(GroupDrawer, { props: { group: gone, model: model({ groups: [gone] }), state: null, tunnels: ALL, ondone: vi.fn(), onclose: vi.fn(), ondelete: vi.fn() } });
		expect(screen.getByLabelText('Прокси (удалён)')).toBeChecked();
		expect(screen.getByText('Прокси из группы удалён')).toBeInTheDocument();
	});

	// Мутация: сравнивать выбор движка с ключом без proxy: → красный.
	it('a proxy of a selector is chosen on the card', async () => {
		const onchoose = vi.fn();
		const nodes = { ...NODES, groups: [{ ...NODES.groups[0], now: 't-1' }] };
		render(GroupCard, {
			props: { group: G, state: shoesState(), nodes, tunnels: ALL, waiting: false, error: '', refusal: '', onopen: vi.fn(), onchoose },
		});
		expect(screen.queryByText('p1')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Франкфурт VPN/, pressed: false }));
		expect(onchoose).toHaveBeenCalledWith('proxy:p1');
	});
});
