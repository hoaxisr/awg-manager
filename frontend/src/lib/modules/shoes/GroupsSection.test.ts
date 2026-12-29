import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import type { CoreTunnel, Group, Nodes } from './api';
import { members, model, shoesState } from './fixtures.test-helper';
import GroupsSection from './GroupsSection.svelte';

const TUNNELS: CoreTunnel[] = [
	{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' },
	{ id: 't-2', name: 'Франкфурт', enabled: false, state: 'stopped' },
];
const G = (kind: Group['kind'], changes: Partial<Group> = {}): Group => ({ tag: 'g', title: 'Быстрые', kind, members: members('t-1', 't-2'), ...changes });
const nodes = (kind: Group['kind'], now: string | null): Nodes => ({
	tunnels: [{ id: 't-1', name: null, delayMs: 48 }],
	proxies: [],
	groups: [{ tag: 'g', kind, now, members: ['t-1', 't-2'] }],
});

function show(changes: Record<string, unknown> = {}) {
	const onchoose = vi.fn();
	const onopen = vi.fn();
	const props = {
		model: model({ groups: [G('selector')] }),
		state: shoesState(),
		nodes: nodes('selector', 't-1'),
		tunnels: TUNNELS,
		choosing: null,
		chooseError: null,
		onopen,
		onchoose,
		...changes,
	};
	return { onchoose, onopen, ...render(GroupsSection, { props }) };
}
const card = (name = 'Быстрые') => screen.getByRole('article', { name });
const rows = () => within(card()).getAllByRole('listitem');
const words = () => rows().map((r) => r.textContent!.replace(/\s+/g, ' ').trim());
const dots = () => rows().map((r) => /variant-(\w+)/.exec(r.querySelector('.dot .dot')?.className ?? '')?.[1] ?? '');
const now = () => rows().findIndex((r) => r.getAttribute('aria-current') === 'true');
const choice = (name: RegExp) => screen.queryByRole<HTMLButtonElement>('button', { name });

afterEach(cleanup);

describe('shoes groups', () => {
	it('a group is named with its tunnels, the way it chooses and the tunnel it uses now', async () => {
		const { onopen } = show({ model: model({ groups: [G('selector', { icon: 'zap' })] }) });
		expect(card()).toHaveTextContent('Вручную');
		expect(card().querySelector('[data-icon]')).toHaveAttribute('data-icon', 'zap');
		expect([words(), dots(), now()]).toEqual([['Хельсинки 48 мс', 'Франкфурт туннель остановлен'], ['success', 'error'], 0]);
		await fireEvent.click(screen.getByRole('button', { name: 'Изменить группу «Быстрые»' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить группу' }));
		expect(onopen.mock.calls).toEqual([['g'], [null]]);
	});

	it('a manual group shows its saved choice while the engine is off, and nothing can be chosen', () => {
		for (const was of [null, nodes('selector', 't-1')]) {
			// Ответ движка, который уже не отвечает, — прежний: «сейчас» берётся из сохранённого.
			show({ state: shoesState({ running: false, ready: false, choices: { g: { tunnel: 't-2' } } }), nodes: was });
			expect([words(), dots(), now()]).toEqual([['Хельсинки', 'Франкфурт туннель остановлен'], ['', ''], 1]);
			expect(choice(/Франкфурт/)).toBeNull();
			cleanup();
		}
	});

	it('the tunnels known to the running engine can be chosen', async () => {
		// `t-3` добавлен в черновик, `t-2` из него убран, но группа идёт через него.
		const tunnels = [...TUNNELS, { id: 't-3', name: 'Рига', enabled: true, state: 'running' as const }];
		const { onchoose } = show({ model: model({ groups: [G('selector', { members: members('t-1', 't-3') })] }), nodes: nodes('selector', 't-2'), tunnels });
		expect([words(), now()]).toEqual([['Хельсинки 48 мс', 'Рига', 'Франкфурт туннель остановлен'], 2]);
		expect([choice(/Хельсинки/), choice(/Франкфурт/)].map((b) => b?.getAttribute('aria-pressed'))).toEqual(['false', 'true']);
		expect(choice(/Рига/)).toBeNull();
		await fireEvent.click(choice(/Франкфурт/)!);
		await fireEvent.click(choice(/Хельсинки/)!);
		expect(onchoose.mock.calls).toEqual([['g', 't-1']]);
	});

	it('a tunnel on its way up and one that does not work are told apart from a stopped one', () => {
		const tunnels: CoreTunnel[] = [
			{ ...TUNNELS[0], state: 'starting' },
			{ ...TUNNELS[1], state: 'error' },
		];
		show({ tunnels, state: shoesState({ unavailableTunnels: ['t-1', 't-2'] }) });
		expect([words(), dots()]).toEqual([['Хельсинки туннель подключается', 'Франкфурт туннель не работает'], ['warning', 'error']]);
	});

	it('a group that chooses itself only shows its choice', () => {
		for (const kind of ['urlTest', 'fallback'] as const) {
			show({ model: model({ groups: [G(kind)] }), nodes: nodes(kind, 't-1') });
			expect([now(), within(card()).getAllByRole('button').length]).toEqual([0, 1]);
			cleanup();
		}
	});

	it('a refused choice is told in its card; other groups wait for the answer', () => {
		show({ choosing: 'g', chooseError: { group: 'g', error: new ApiError('shoes.not_running', 'm', 409) } });
		expect(card()).toContainElement(screen.getByRole('alert'));
		expect(screen.getByRole('alert')).toHaveTextContent('Маршрутизация не работает, выбрать нельзя');
		expect(choice(/Франкфурт/)).toBeEnabled();
		cleanup();
		show({ choosing: 'h' });
		expect(choice(/Франкфурт/)).toBeDisabled();
	});

	it('a refusal of the save is told in the card of its group', () => {
		show({ model: model({ groups: [G('selector'), G('urlTest', { tag: 'h', title: 'Вторые' })] }), error: { index: 1, text: 'Нет туннеля' } });
		expect([card(), card('Вторые')].map((c) => c.textContent!.includes('Нет туннеля'))).toEqual([false, true]);
	});

	it('without groups there is only the button', () => {
		show({ model: model() });
		expect(screen.queryByRole('article')).toBeNull();
		expect(screen.getByRole('button', { name: 'Добавить группу' })).toBeEnabled();
	});

	// Мутации: открыть вкладку, не дойдя до группы; выделить не ту.
	it('the group a link asked for takes the focus', () => {
		show({ model: model({ groups: [G('selector'), G('selector', { tag: 'h', title: 'Вторые' })] }), focus: 'h' });
		expect(document.activeElement).toBe(card('Вторые'));
		expect(card()).not.toHaveAttribute('tabindex');
	});
});
