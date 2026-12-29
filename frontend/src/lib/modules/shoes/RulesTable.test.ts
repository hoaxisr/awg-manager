import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { CoreTunnel, Model, Nodes, ShoesState } from './api';
import { clicksBack, dragRow } from '$lib/test-utils/pointer';
import { members, model, rule, shoesState } from './fixtures.test-helper';
import { draftOf, moveRule } from './model';
import RulesTable from './RulesTable.svelte';
import { ruleRow, targetView } from './view';

const TUNNELS: CoreTunnel[] = [
	{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' },
	{ id: 't-2', name: 'Франкфурт', enabled: false, state: 'stopped' },
];
const NODES: Nodes = {
	tunnels: [{ id: 't-1', name: null, delayMs: 42 }],
	proxies: [],
	groups: [{ tag: 'g', kind: 'urlTest', now: 't-1', members: ['t-1', 't-2'] }],
};
const M = model({
	groups: [{ tag: 'g', title: 'Самый быстрый', icon: 'zap', kind: 'urlTest', members: members('t-1', 't-2') }],
	ruleSets: [{ tag: 'tg', title: 'Telegram', url: 'https://e.example/tg.srs', format: 'srs', updateInterval: null, via: null }],
	rules: [
		rule({ domainSuffixes: ['youtube.com', 'googlevideo.com', 'ytimg.com'], target: { group: 'g' } }),
		rule({ ruleSets: ['tg'], target: { tunnel: 't-2' } }),
		rule({ ipCidrs: ['192.0.2.0/24'], quic: true, target: { tunnel: 't-gone' } }),
	],
});

const propsOf = (m: Model, live: boolean) => {
	const s = shoesState();
	return {
		draft: draftOf(m),
		rows: m.rules.map((r) => ruleRow(r, m, s, NODES, TUNNELS)),
		fallback: targetView(m.fallback, m, s, NODES, TUNNELS),
		live,
	};
};
function show(m: Model = M, changes: Record<string, unknown> = {}) {
	const onmove = vi.fn();
	const onopen = vi.fn();
	const onfallback = vi.fn();
	const props = {
		...propsOf(m, true),
		state: shoesState(),
		tunnels: TUNNELS,
		unrouted: new Map<number, ShoesState['unrouted']>(),
		listTitle: (tag: string) => tag,
		onmove,
		onopen,
		onfallback,
		onnewgroup: vi.fn(),
		...changes,
	};
	return { onmove, onopen, onfallback, ...render(RulesTable, { props }) };
}
const bodyRows = () => screen.getAllByRole('row').slice(1);
/** Что слышно в «что» и «куда»: стрелка между ними — только на вид. */
const cells = (row: HTMLElement) =>
	within(row)
		.getAllByRole('cell')
		.slice(1, 3)
		.map((c) => {
			const heard = c.cloneNode(true) as HTMLElement;
			for (const x of heard.querySelectorAll('[aria-hidden="true"]')) x.remove();
			return heard.textContent!.replace(/\s+/g, ' ').trim();
		});
/** Точка у направления каждой строки. */
const dots = () => bodyRows().map((r) => /variant-(\w+)/.exec(r.querySelector('.where .dot .dot')?.className ?? '')?.[1] ?? '');
const icons = () => bodyRows().map((r) => [...r.querySelectorAll('.what [data-icon]')].map((x) => x.getAttribute('data-icon')));
const arrow = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });

afterEach(() => {
	cleanup();
	return clicksBack();
});

describe('shoes rules table', () => {
	it('a rule says what goes where and through which tunnel', () => {
		show();
		expect(bodyRows().map(cells)).toEqual([
			['youtube.com, googlevideo.com, ytimg.com 3 сайта', 'Куда: Самый быстрый Хельсинки · 42 мс'],
			['Telegram Список', 'Куда: Франкфурт туннель остановлен, сайты не откроются'],
			['192.0.2.0/24 Адрес · только QUIC', 'Куда: t-gone туннель удалён'],
			['Всё остальное', 'Напрямую'],
		]);
		// У работающей группы на месте точки — значок.
		expect(dots()).toEqual(['', 'error', 'error', '']);
		expect(icons()).toEqual([['globe'], ['file'], ['globe'], ['globe']]);
		expect(bodyRows().map((r) => r.querySelector('.where [data-icon]')?.getAttribute('data-icon'))).toEqual(['zap', undefined, undefined, undefined]);
	});

	it('what is not shown of a rule is counted, in words of its kind', () => {
		const list = (tag: string) => ({ ...M.ruleSets[0], tag, title: tag });
		const m = model({
			ruleSets: ['a', 'b', 'c', 'd'].map(list),
			rules: [
				rule({ ruleSets: ['a', 'b', 'c', 'd'], ipCidrs: ['192.0.2.1', '192.0.2.2'] }),
				rule({ ipCidrs: ['192.0.2.1', '192.0.2.2'] }),
				rule({ domains: ['x.example'], sources: ['192.168.1.5'] }),
				rule({ quic: true }),
			],
		});
		show(m, propsOf(m, true));
		expect(bodyRows().slice(0, 4).map((r) => cells(r)[0])).toEqual([
			'a, b, c 4 списка · ещё 2 условия',
			'192.0.2.1, 192.0.2.2 2 адреса',
			'x.example Сайт · условие по устройству задано не здесь',
			'Весь QUIC',
		]);
	});

	it('a tunnel that is not stopped is not called so', async () => {
		const tunnels: CoreTunnel[] = [
			{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'starting' },
			{ id: 't-2', name: 'Франкфурт', enabled: true, state: 'error' },
		];
		const m = { ...M, fallback: { tunnel: 't-1' } };
		const s = shoesState({ unavailableTunnels: ['t-1', 't-2'] });
		const props = {
			rows: m.rules.map((r) => ruleRow(r, m, s, NODES, tunnels)),
			fallback: targetView(m.fallback, m, s, NODES, tunnels),
			state: s,
			tunnels,
		};
		const { rerender } = show(m, props);
		expect(bodyRows().map((r) => cells(r)[1])).toEqual([
			'Куда: Самый быстрый Хельсинки · туннель подключается',
			'Куда: Франкфурт туннель не работает, сайты не откроются',
			'Куда: t-gone туннель удалён',
			'Хельсинки (подключается) туннель подключается, сайты пока не откроются',
		]);
		expect(dots()).toEqual(['warning', 'error', 'error', 'warning']);
		await fireEvent.click(screen.getByRole('button', { name: 'Всё остальное: Хельсинки (подключается)' }));
		expect(screen.getByRole('option', { name: 'Франкфурт (не работает)' })).toBeInTheDocument();
		await rerender({ live: false });
		expect(cells(bodyRows()[1])[1]).toBe('Куда: Франкфурт туннель не работает');
		expect(cells(bodyRows()[3])[1]).toBe('Хельсинки (подключается) туннель подключается');
	});

	it('with routing off nothing is said of the present', () => {
		show(M, propsOf(M, false));
		expect(cells(bodyRows()[1])[1]).toBe('Куда: Франкфурт туннель остановлен');
		expect(document.querySelectorAll('.variant-success, .variant-error')).toHaveLength(0);
	});

	it('arrows reorder the draft, first up and last down are disabled, focus stays on the moved row', async () => {
		let d = draftOf(M);
		const { rerender } = show(M, {
			onmove: (i: number, to: number) => {
				d = moveRule(d, i, to);
				void rerender({ draft: d, rows: d.model.rules.map((r) => ruleRow(r, d.model, null, null, TUNNELS)) });
			},
		});
		expect([arrow('Правило 1: выше').disabled, arrow('Правило 1: ниже').disabled]).toEqual([true, false]);
		expect([arrow('Правило 3: выше').disabled, arrow('Правило 3: ниже').disabled]).toEqual([false, true]);

		await fireEvent.click(arrow('Правило 1: ниже'));
		await tick();
		await tick();
		expect(d.model.rules).toEqual([M.rules[1], M.rules[0], M.rules[2]]);
		expect(cells(bodyRows()[1])[0]).toContain('youtube.com');
		expect(document.activeElement).toBe(arrow('Правило 2: ниже'));
		expect(screen.getByText('Теперь это правило 2 из 3')).toBeInTheDocument();

		// У края та же стрелка недоступна: фокус — на соседней.
		await fireEvent.click(arrow('Правило 2: ниже'));
		await tick();
		await tick();
		expect(document.activeElement).toBe(arrow('Правило 3: выше'));
	});

	it('a rule is dragged over several others by its handle; «Всё остальное» has none', () => {
		const { onmove } = show();
		expect(bodyRows().map((r) => r.querySelector('.awgm-dnd-handle') !== null)).toEqual([true, true, true, false]);
		dragRow(bodyRows(), 0, 2, 'after');
		expect(onmove.mock.calls).toEqual([[0, 2]]);
	});

	it('a move that brings a shorter foreign model says nothing and breaks nothing', async () => {
		const errors: unknown[] = [];
		const note = (e: unknown) => errors.push(e);
		process.on('unhandledRejection', note);
		const foreign = model({ rules: [rule({ domainSuffixes: ['foreign.example'] })] });
		const { rerender } = show(M, { onmove: () => void rerender(propsOf(foreign, true)) });
		await fireEvent.click(arrow('Правило 1: ниже'));
		await new Promise((r) => setTimeout(r));
		process.off('unhandledRejection', note);
		expect(cells(bodyRows()[0])[0]).toBe('foreign.example Сайт');
		expect(errors).toEqual([]);

		// Чужих строк хватает: ошибки не было бы, но сказали бы о чужом правиле.
		cleanup();
		const other = model({ rules: ['x', 'y', 'z'].map((d) => rule({ domainSuffixes: [d] })) });
		const long = show(M, { onmove: () => void long.rerender(propsOf(other, true)) });
		await fireEvent.click(arrow('Правило 1: ниже'));
		await new Promise((r) => setTimeout(r));
		expect(screen.queryByText(/Теперь это правило/)).toBeNull();
	});

	it('addresses that miss the tunnel are named with the reason', () => {
		const u = { rule: 0, ruleSet: null, ranges: ['10.0.0.0/8'], count: 4, code: 'private' as const, reason: 'private range' };
		show(M, { unrouted: new Map([[2, [u]]]) });
		expect(bodyRows().map((r) => r.querySelector('details') !== null)).toEqual([false, false, true, false]);
		expect(cells(bodyRows()[2])[0]).toContain('10.0.0.0/8 и ещё 3 — адреса домашней сети всегда идут напрямую');
	});

	it('a refused rule is marked at its row', () => {
		show(M, { error: { row: 1, text: 'Здесь есть неверный адрес' } });
		expect(bodyRows().map((r) => r.textContent!.includes('Здесь есть неверный адрес'))).toEqual([false, true, false, false]);
	});

	it('everything else takes any direction; stopped and deleted tunnels are told', async () => {
		const m = { ...M, fallback: { tunnel: 't-gone' } };
		const { onfallback } = show(m, propsOf(m, true));
		await fireEvent.click(screen.getByRole('button', { name: 'Всё остальное: t-gone (удалён)' }));
		expect(screen.getAllByRole('option').map((o) => o.textContent!.trim())).toEqual([
			'Напрямую',
			'Заблокировать',
			'Самый быстрый',
			'Новая группа… Несколько туннелей: самый быстрый или запасной',
			'Хельсинки',
			'Франкфурт (остановлен)',
			't-gone (удалён)',
		]);
		await fireEvent.click(screen.getByRole('option', { name: 'Франкфурт (остановлен)' }));
		expect(onfallback.mock.calls).toEqual([[{ tunnel: 't-2' }]]);
	});

	it('without the list of tunnels the ones already in the settings can be chosen', async () => {
		show(M, { tunnels: null });
		await fireEvent.click(screen.getByRole('button', { name: 'Всё остальное: Напрямую' }));
		const names = screen.getAllByRole('option').map((o) => o.textContent!.trim());
		expect(names).toEqual(['Напрямую', 'Заблокировать', 'Самый быстрый', 'Новая группа… Несколько туннелей: самый быстрый или запасной', 't-2', 't-gone', 't-1']);
	});

	it('without rules it says where the traffic goes, lets it be changed and offers to add one', async () => {
		const { onopen, onfallback } = show(model(), propsOf(model(), true));
		expect(screen.getByText('Правил пока нет: весь трафик идёт напрямую.')).toBeInTheDocument();
		expect(bodyRows().map(cells)).toEqual([['Всё остальное', 'Напрямую']]);
		await fireEvent.click(screen.getByRole('button', { name: 'Всё остальное: Напрямую' }));
		await fireEvent.click(screen.getByRole('option', { name: 'Заблокировать' }));
		expect(onfallback.mock.calls).toEqual([['block']]);
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить правило' }));
		expect(onopen.mock.calls).toEqual([['new']]);
		cleanup();
		const m = model({ groups: M.groups, fallback: { group: 'g' } });
		show(m, propsOf(m, true));
		expect(screen.getByText('Правил пока нет: весь трафик идёт через «Самый быстрый».')).toBeInTheDocument();
	});
});
