import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import type { CoreTunnel, Group, Nodes } from './api';
import { model, shoesState } from './fixtures.test-helper';
import GroupsSection from './GroupsSection.svelte';

vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		disconnect() {}
	},
);

const TUNNELS: CoreTunnel[] = [
	{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' },
	{ id: 't-2', name: 'Франкфурт', enabled: false, state: 'stopped' },
];
const G = (kind: Group['kind'], changes: Partial<Group> = {}): Group => ({ tag: 'g', title: 'Быстрые', kind, members: ['t-1', 't-2'], ...changes });
const nodes = (kind: Group['kind'], now: string | null): Nodes => ({
	tunnels: [{ id: 't-1', name: null, delayMs: 48 }],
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
const change = () => screen.queryByRole<HTMLButtonElement>('button', { name: /^Сменить туннель группы «Быстрые»/ });
const row = () => screen.getAllByRole('row')[1];

afterEach(cleanup);

describe('shoes groups', () => {
	it('a group is named with its tunnels, the way it chooses and the tunnel it uses now', async () => {
		const { onopen } = show();
		expect([...row().children].map((c) => c.textContent!.replace(/\s+/g, ' ').trim())).toEqual([
			'Быстрые Хельсинки, Франкфурт',
			'Как выбирается: Вручную',
			'Сейчас: Хельсинки Сменить 48 мс',
		]);
		await fireEvent.click(screen.getByRole('button', { name: 'Быстрые' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить группу' }));
		expect(onopen.mock.calls).toEqual([['g'], [null]]);
	});

	it('a manual group shows its saved choice while the engine is off, without «Сменить»', () => {
		show({ state: shoesState({ running: false, ready: false, choices: { g: 't-2' } }), nodes: null });
		expect(row()).toHaveTextContent('Сейчас: Франкфурт');
		expect(row()).toHaveTextContent('туннель остановлен');
		expect(change()).toBeNull();
		cleanup();
		// Ответ движка, который уже не отвечает, — прежний: «сейчас» берётся из сохранённого.
		show({ state: shoesState({ running: false, ready: false, choices: { g: 't-2' } }) });
		expect(row()).toHaveTextContent('Сейчас: Франкфурт');
		expect(change()).toBeNull();
	});

	it('change offers the tunnels of the running engine and says what each is like', async () => {
		const { onchoose } = show({ model: model({ groups: [G('selector', { members: ['t-1'] })] }) });
		await fireEvent.click(change()!);
		expect(screen.getAllByRole('option').map((o) => o.textContent!.replace(/\s+/g, ' ').trim())).toEqual([
			expect.stringMatching(/^Хельсинки 48 мс/),
			expect.stringMatching(/^Франкфурт туннель остановлен/),
		]);
		await fireEvent.click(screen.getByRole('option', { name: /Франкфурт/ }));
		expect(onchoose.mock.calls).toEqual([['g', 't-2']]);
	});

	it('a tunnel on its way up and one that does not work are told apart from a stopped one', async () => {
		const tunnels: CoreTunnel[] = [
			{ ...TUNNELS[0], state: 'starting' },
			{ ...TUNNELS[1], state: 'error' },
		];
		show({ tunnels, state: shoesState({ unavailableTunnels: ['t-1', 't-2'] }) });
		expect(row()).toHaveTextContent('туннель подключается');
		expect(row().querySelector('.variant-warning')).not.toBeNull();
		await fireEvent.click(change()!);
		expect(screen.getByRole('option', { name: /Франкфурт/ })).toHaveTextContent('туннель не работает');
		expect(document.body).not.toHaveTextContent('остановлен');
	});

	it('no «Сменить» for a group that chooses itself', () => {
		for (const kind of ['urlTest', 'fallback'] as const) {
			show({ model: model({ groups: [G(kind)] }), nodes: nodes(kind, 't-1') });
			expect(row()).toHaveTextContent('Хельсинки');
			expect(change()).toBeNull();
			cleanup();
		}
	});

	it('a refused choice is told in its row; other groups wait for the answer', async () => {
		show({ choosing: 'g', chooseError: { group: 'g', error: new ApiError('shoes.not_running', 'm', 409) } });
		expect(row()).toContainElement(screen.getByRole('alert'));
		expect(screen.getByRole('alert')).toHaveTextContent('Маршрутизация не работает, выбрать нельзя');
		expect(change()).toBeEnabled();
		cleanup();
		show({ choosing: 'h' });
		expect(change()).toBeDisabled();
	});

	it('a refusal of the save is told in the row of its group', () => {
		show({ model: model({ groups: [G('selector'), G('urlTest', { tag: 'h' })] }), error: { index: 1, text: 'Нет туннеля' } });
		expect(screen.getAllByRole('row').map((r) => r.textContent!.includes('Нет туннеля'))).toEqual([false, false, true]);
	});

	it('without groups there is only the button', () => {
		show({ model: model() });
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.getByRole('button', { name: 'Добавить группу' })).toBeEnabled();
	});
});
