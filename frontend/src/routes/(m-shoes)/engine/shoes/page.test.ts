// Страница целиком: запросы — подменой, стор и компоненты — настоящие.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { ShoesPage, type Model } from '$lib/modules/shoes';
import { model, rule, shoesState } from '$lib/modules/shoes/fixtures.test-helper';

interface Nav {
	willUnload: boolean;
	type: string;
	delta?: number;
	from: { route: { id: string } };
	to: { route: { id: string }; url: URL } | null;
	cancel: () => void;
}
const h = vi.hoisted(() => ({
	getState: vi.fn(),
	getModel: vi.fn(),
	putModel: vi.fn(),
	getNodes: vi.fn(),
	listTunnels: vi.fn(),
	enable: vi.fn(),
	disable: vi.fn(),
	goto: vi.fn(),
	leave: undefined as undefined | ((nav: unknown) => void),
}));
vi.mock('$lib/modules/shoes/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/shoes/api')>()),
	getState: h.getState,
	getModel: h.getModel,
	putModel: h.putModel,
	getNodes: h.getNodes,
	listTunnels: h.listTunnels,
	enable: h.enable,
	disable: h.disable,
}));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: (fn: (nav: unknown) => void) => (h.leave = fn) }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/engine/shoes') }) };
});
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import Page from './+page.svelte';

const OFF = shoesState({ running: false, ready: false, clientDns: null, right: { held: false, holder: null, lock: null, error: null } });
const A = model({ rules: [rule({ domainSuffixes: ['a.example'] }), rule({ domainSuffixes: ['b.example'] })] });
const B = model({ rules: [rule({ domainSuffixes: ['foreign.example'] })] });

async function flush() {
	for (let i = 0; i < 30; i++) await tick();
}
async function open(state = OFF, saved: Model = A) {
	h.getState.mockResolvedValue(state);
	h.getModel.mockResolvedValue(saved);
	const r = render(Page);
	await flush();
	return r;
}
const button = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });
const press = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
const edit = () => press('Правило 1: ниже');
const note = () => screen.queryByText(m.m_shoes_save_note());

beforeEach(() => {
	for (const fn of Object.values(h)) if (vi.isMockFunction(fn)) fn.mockReset();
	h.getNodes.mockResolvedValue({ tunnels: [], groups: [] });
	h.listTunnels.mockResolvedValue([]);
	h.putModel.mockResolvedValue(undefined);
});
afterEach(() => {
	cleanup();
	// Правки переживают снятую страницу — и достались бы следующему тесту.
	const left = new ShoesPage();
	const stop = left.start();
	left.cancel();
	stop();
});

describe('shoes page', () => {
	it('module absent shows the plate and no sections', async () => {
		h.getState.mockRejectedValue(new ApiError('not_found', 'm', 404));
		h.getModel.mockRejectedValue(new ApiError('not_found', 'm', 404));
		render(Page);
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('Компонент «Маршрутизация» не установлен');
		expect(screen.queryByRole('checkbox')).toBeNull();
		expect(screen.queryByRole('heading', { level: 2 })).toBeNull();

		h.getState.mockResolvedValue(OFF);
		h.getModel.mockResolvedValue(A);
		await press(m.module_down_retry());
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.getByText('a.example')).toBeInTheDocument();
	});

	it('a component that is starting says so', async () => {
		h.getState.mockRejectedValue(new ApiError('module_unavailable', 'm', 503, { state: 'starting' }));
		h.getModel.mockRejectedValue(new ApiError('module_unavailable', 'm', 503, { state: 'starting' }));
		render(Page);
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent(m.module_down_starting({ title: 'Маршрутизация' }));
	});

	it('the switch works without the settings', async () => {
		h.getState.mockResolvedValue(OFF);
		h.getModel.mockRejectedValue(new ApiError('version_mismatch', 'm', 409));
		h.enable.mockResolvedValue(undefined);
		render(Page);
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('не получены: обновите страницу: панель и компонент разных версий');
		await fireEvent.click(screen.getByRole('checkbox'));
		expect(h.enable).toHaveBeenCalledTimes(1);
	});

	it('the save bar appears only with changes and carries the note only while enabled', async () => {
		const { unmount } = await open(OFF);
		expect(button('Сохранить')).toBeNull();
		await edit();
		expect([button('Сохранить')?.disabled, note()]).toEqual([false, null]);
		await press('Отмена');
		expect(button('Сохранить')).toBeNull();
		unmount();

		await open(shoesState());
		expect(note()).toBeNull();
		await edit();
		expect(note()).toBeInTheDocument();
	});

	it('a foreign change blocks saving until the user chooses', async () => {
		await open();
		await edit();
		h.getModel.mockResolvedValue(B);
		await press('Сохранить');
		expect(h.putModel).not.toHaveBeenCalled();
		// Вместе с кнопками: под прилипшей полосой плашку было бы не видно.
		expect(screen.getByText(m.m_shoes_conflict()).closest('.save-bar')).toContainElement(button('Сохранить'));
		expect(button('Сохранить')).toBeDisabled();

		// Поверх чужого — только после второго вопроса.
		await press(m.m_shoes_conflict_force());
		expect(h.putModel).not.toHaveBeenCalled();
		const dialog = screen.getByRole('dialog');
		await fireEvent.click([...dialog.querySelectorAll('button')].find((b) => b.textContent?.includes(m.m_shoes_conflict_force()))!);
		await flush();
		expect(h.putModel.mock.calls.map(([sent]) => sent.rules)).toEqual([[A.rules[1], A.rules[0]]]);
	});

	it('taking the new settings drops the edits', async () => {
		await open();
		await edit();
		h.getModel.mockResolvedValue(B);
		await press('Сохранить');
		await press(m.m_shoes_conflict_take());
		expect([screen.queryByText(m.m_shoes_conflict()), button('Сохранить')]).toEqual([null, null]);
		expect(screen.getByText('foreign.example')).toBeInTheDocument();
	});

	it('a refusal names the rule by its row and marks it; the next edit clears it', async () => {
		await open();
		await edit();
		h.putModel.mockRejectedValue(new ApiError('shoes.invalid_model', 'bad address', 400, { field: 'rules[1].ipCidrs' }));
		await press('Сохранить');
		expect(screen.getByRole('alert')).toHaveTextContent('Правило 2: Здесь есть неверный адрес');
		expect(screen.getByRole('alert').closest('.save-bar')).toContainElement(button('Сохранить'));
		expect(screen.getAllByRole('row')[2]).toHaveTextContent('Здесь есть неверный адрес');
		await edit();
		expect(screen.queryByText(/неверный адрес/)).toBeNull();
	});

	it('leaving with unsaved changes asks first; opening a rule does not', async () => {
		const nav = (id: string): Nav => ({
			willUnload: false,
			type: 'link',
			from: { route: { id: '/engine' } },
			to: { route: { id }, url: new URL(`http://localhost${id}`) },
			cancel: vi.fn(),
		});
		await open();
		const clean = nav('/tunnels');
		h.leave!(clean);
		expect(clean.cancel).not.toHaveBeenCalled();

		await edit();
		const same = nav('/engine');
		h.leave!(same);
		expect(same.cancel).not.toHaveBeenCalled();

		const closing = { ...nav('/tunnels'), type: 'leave', willUnload: true, to: null };
		h.leave!(closing);
		expect(closing.cancel).toHaveBeenCalledTimes(1);

		const away = nav('/tunnels');
		h.leave!(away);
		await flush();
		expect(away.cancel).toHaveBeenCalledTimes(1);
		expect(h.goto).not.toHaveBeenCalled();
		await press(m.tunnel_unsaved_confirm());
		expect(h.goto.mock.calls.map(([url]) => String(url))).toEqual(['http://localhost/tunnels']);
		// Согласие отбросило правки: второй раз не спрашивают и вернувшемуся их не показывают.
		const again = nav('/tunnels');
		h.leave!(again);
		expect(again.cancel).not.toHaveBeenCalled();
		cleanup();
		await open();
		expect(button('Сохранить')).toBeNull();
	});

	it('a link that leaves the panel is asked about in the same window', async () => {
		await open();
		await edit();
		const away: Nav = {
			willUnload: true,
			type: 'link',
			from: { route: { id: '/engine' } },
			// Хэш того же адреса: на другой jsdom не переходит.
			to: { route: { id: 'outside' }, url: new URL('#outside', location.href) },
			cancel: vi.fn(),
		};
		h.leave!(away);
		await flush();
		expect(away.cancel).toHaveBeenCalledTimes(1);
		await press(m.tunnel_unsaved_confirm());
		expect([location.hash, h.goto.mock.calls.length]).toEqual(['#outside', 0]);
		location.hash = '';
	});

	it('edits are still there after signing in again', async () => {
		const { unmount } = await open();
		await edit();
		unmount();
		await open();
		expect(button('Сохранить')).toBeEnabled();
		expect(screen.getAllByRole('row')[1]).toHaveTextContent('b.example');
	});

	it('with a foreign change the marks of the running rules are not shown at the rows of the draft', async () => {
		const u = { rule: 0, ruleSet: null, ranges: ['0.0.0.0/0'], count: 1, code: 'defaultRoute' as const, reason: 'r' };
		await open(shoesState({ unrouted: [u] }));
		await edit();
		expect(screen.getAllByText(/Часть адресов идёт мимо туннеля/)).toHaveLength(2);
		h.getModel.mockResolvedValue(B);
		await press('Сохранить');
		expect(screen.getByText(m.m_shoes_conflict())).toBeInTheDocument();
		expect(screen.queryByText(/Часть адресов идёт мимо туннеля/)).toBeNull();
	});

	it('a failed list of tunnels leaves the rest in place', async () => {
		h.listTunnels.mockRejectedValue(new TypeError('Failed to fetch'));
		await open();
		expect(screen.getByRole('alert')).toHaveTextContent('Список туннелей не получен');
		expect(screen.getByText('a.example')).toBeInTheDocument();
	});
});
