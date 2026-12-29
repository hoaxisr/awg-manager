// Подключения роутера среди направлений (BEHAVIOR.md модуля, B89–B91).
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel, Group, Nodes } from './api';
import { lastErrorView } from './errors';
import { members, model, proxy, rule, shoesState } from './fixtures.test-helper';
import GroupCard from './GroupCard.svelte';
import GroupDrawer from './GroupDrawer.svelte';
import { listNotes } from './listNotes';
import { draftOf, memberKey, memberOf } from './model';
import { targetNote } from './ruleWords';
import TargetSelect from './TargetSelect.svelte';
import { targetChoices, withProxies } from './targets';
import { delayTargets, targetView } from './view';
import { viaOptions } from './words';

const T: CoreTunnel = { id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' };
const conn = (id: string, name: string, state: CoreTunnel['state'] = 'running'): CoreTunnel => ({ id: `iface:${id}`, name, enabled: true, state });
const OFFICE = conn('Wireguard0', 'Офис');
const ALL = withProxies([T, OFFICE, conn('PPPoE0', 'PPPoE0'), conn('SSTP0', 'Дача', 'stopped')], [proxy()])!;
const iface = (id: string) => ({ iface: id });

afterEach(cleanup);

describe('router connections among targets', () => {
	it('a member is one string and back', () => {
		for (const x of [{ tunnel: 't-1' }, iface('WifiMaster0/WifiStation0'), { proxy: 'p1' }]) expect(memberOf(memberKey(x))).toEqual(x);
		expect(memberKey(iface('Wireguard0'))).toBe('iface:Wireguard0');
	});

	// Мутации: подключение в «Туннелях»; пустой раздел показан; без второй строки → красный.
	it('they have a section of their own, with the id under the description', async () => {
		const onchange = vi.fn();
		const { rerender } = render(TargetSelect, { props: { target: 'direct', model: model(), state: null, tunnels: ALL, label: 'Куда', onchange, onnewgroup: vi.fn() } });
		const sections = () => [...new Set(targetChoices(model(), ALL, 'direct').flatMap((c) => c.section ?? []))];
		expect(sections()).toEqual(['Туннели', 'Подключения роутера', 'Прокси']);
		await fireEvent.click(screen.getByRole('button', { name: 'Куда' }));
		expect(screen.getByText('Подключения роутера')).toBeInTheDocument();
		expect(screen.getByRole('option', { name: /PPPoE0/ }).textContent!.match(/PPPoE0/g)).toHaveLength(1);
		expect(screen.getByRole('option', { name: /Дача \(выключено в роутере\)/ })).toHaveTextContent('SSTP0');
		await fireEvent.click(screen.getByRole('option', { name: /Офис/ }));
		expect(onchange).toHaveBeenCalledWith(iface('Wireguard0'));
		await rerender({ tunnels: [T] });
		await fireEvent.click(screen.getByRole('button', { name: 'Куда' }));
		expect(screen.queryByText('Подключения роутера')).toBeNull();
	});

	// Мутация: слова туннеля о подключении → красный.
	it('an unavailable one stays chosen and says why', () => {
		const s = shoesState({ unavailableTunnels: ['iface:Wireguard0', 'iface:L2TP0'] });
		const note = (id: string, live = true) => targetNote(targetView(iface(id), model(), s, null, ALL), live);
		expect([note('Wireguard0'), note('SSTP0'), note('L2TP0'), note('PPPoE0'), note('L2TP0', false)]).toEqual([
			'не подключено, сайты не откроются',
			'выключено в роутере, сайты не откроются',
			'нет в роутере, сайты не откроются',
			'',
			'нет в роутере',
		]);
		render(TargetSelect, { props: { target: iface('L2TP0'), model: model(), state: s, tunnels: ALL, label: 'Куда', onchange: vi.fn(), onnewgroup: vi.fn() } });
		expect(screen.getByRole('button', { name: 'Куда' })).toHaveTextContent('L2TP0 (нет в роутере)');
	});

	it('a list is downloaded through one, and its notes name it', () => {
		const set = { tag: 'ads', url: 'https://e.example/a.srs', format: 'srs' as const, updateInterval: null, via: 'iface:SSTP0' };
		const own = model({ ruleSets: [set] });
		expect(viaOptions(own, null, ALL, 'iface:L2TP0').map((o) => [o.value, o.group])).toEqual([
			['', undefined],
			['t-1', 'Туннели'],
			['iface:Wireguard0', 'Подключения роутера'],
			['iface:PPPoE0', 'Подключения роутера'],
			['iface:SSTP0', 'Подключения роутера'],
			['iface:L2TP0', 'Подключения роутера'],
		]);
		expect(listNotes(set, own, draftOf(own), null, ALL)[0].text).toContain('через «Дача», выключено в роутере');
		const failed = shoesState({ lastError: { code: 'shoes.rule_list', message: 'x', ruleList: set } });
		expect(lastErrorView(failed, String, () => 'Дача')?.advice).toBe('Проверьте подключение «Дача» в роутере.');
	});

	// Мутация: задержку проверять только у туннелей → красный.
	it('their delays are tested as those of tunnels', () => {
		const own = model({
			rules: [rule({ target: iface('Wireguard0') }), rule({ target: { proxy: 'p1' } })],
			groups: [
				{ tag: 'fast', kind: 'urlTest', members: [iface('PPPoE0')] },
				{ tag: 'own', kind: 'selector', members: [iface('SSTP0')] },
			],
			fallback: iface('PPPoE0'),
		});
		expect(delayTargets(own)).toEqual(['iface:Wireguard0', 'iface:SSTP0']);
	});
});

describe('router connections in a group', () => {
	const G: Group = { tag: 'g', title: 'Быстрые', kind: 'selector', members: [iface('Wireguard0'), ...members('t-1')] };

	it('the drawer marks them, lists the unticked by kind and returns what was ticked', async () => {
		const ondone = vi.fn();
		const props = { group: G, model: model({ groups: [G] }), state: null, tunnels: ALL, ondone, onclose: vi.fn(), ondelete: vi.fn() };
		render(GroupDrawer, { props });
		expect(screen.getByRole('heading', { name: 'Участники группы' })).toBeInTheDocument();
		const boxes = screen.getAllByRole('checkbox');
		expect(boxes.map((x) => document.getElementById(x.getAttribute('aria-labelledby')!)!.textContent)).toEqual([
			'Офис', 'Хельсинки', 'PPPoE0', 'Дача (выключено в роутере)', 'Франкфурт VPN',
		]);
		expect(boxes[0]).toHaveAccessibleDescription('Wireguard0');
		expect(boxes[2]).not.toHaveAccessibleDescription();
		expect(screen.getAllByText('роутер')).toHaveLength(3);
		await fireEvent.click(boxes[2]);
		await fireEvent.click(screen.getByRole('button', { name: 'Готово' }));
		expect(ondone.mock.calls[0][0].members).toEqual([iface('Wireguard0'), { tunnel: 't-1' }, iface('PPPoE0')]);
	});

	it('the card shows the one in use with its delay and offers it', async () => {
		const nodes: Nodes = {
			tunnels: [{ id: 'iface:Wireguard0', name: 'Офис', delayMs: 37 }],
			proxies: [],
			groups: [{ tag: 'g', kind: 'selector', now: 'iface:Wireguard0', members: ['iface:Wireguard0', 't-1'] }],
		};
		const onchoose = vi.fn();
		const props = { group: G, state: shoesState(), nodes, tunnels: ALL, waiting: false, error: '', refusal: '', onopen: vi.fn(), onchoose };
		render(GroupCard, { props });
		expect(screen.getByRole('button', { name: /Офис/, pressed: true })).toHaveTextContent('37 мс');
		await fireEvent.click(screen.getByRole('button', { name: /Хельсинки/ }));
		expect(onchoose).toHaveBeenCalledWith('t-1');
	});
});
