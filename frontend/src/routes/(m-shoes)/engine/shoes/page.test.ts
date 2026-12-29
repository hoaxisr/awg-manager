// Страница целиком: запросы — подменой, стор и компоненты — настоящие.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { ShoesPage, type Model } from '$lib/modules/shoes';
import { members, model, rule, shoesState } from '$lib/modules/shoes/fixtures.test-helper';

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
	select: vi.fn(),
	enable: vi.fn(),
	disable: vi.fn(),
	goto: vi.fn(),
	leave: undefined as undefined | ((nav: unknown) => void),
}));
const listProxies = vi.hoisted(() => vi.fn());
vi.mock('$lib/modules/shoes/proxy/api', async (orig) => ({ ...(await orig<typeof import('$lib/modules/shoes/proxy/api')>()), listProxies }));
vi.mock('$lib/modules/shoes/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/shoes/api')>()),
	getState: h.getState,
	getModel: h.getModel,
	putModel: h.putModel,
	getNodes: h.getNodes,
	listTunnels: h.listTunnels,
	select: h.select,
	enable: h.enable,
	disable: h.disable,
}));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: (fn: (nav: unknown) => void) => (h.leave = fn) }));
vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/shoes') }) };
});

import Page from './+page.svelte';
import { page as location$ } from '$app/stores';
import type { Writable } from 'svelte/store';

const HOME = 'http://localhost/engine/shoes';
/** Адресная строка: переходы по своей странице меняют её, как в браузере. */
const address = location$ as unknown as Writable<{ url: URL }>;
let here = new URL(HOME);
const goTo = (to: string | URL) => address.set({ url: (here = new URL(to, HOME)) });
/** Переход, каким его видит страница: остановленный вопросом не случается. Возвращает, остановлен ли. */
function navigate(to: string | URL, changes: { type?: string; delta?: number } = {}): boolean {
	const url = new URL(to, HOME);
	let stopped = false;
	h.leave?.({
		willUnload: false,
		type: 'link',
		from: { route: { id: here.pathname }, url: here },
		to: { route: { id: url.pathname }, url },
		cancel: () => (stopped = true),
		...changes,
	});
	if (!stopped) goTo(url);
	return stopped;
}

const OFF = shoesState({ running: false, ready: false, right: { held: false, holder: null, lock: null, error: null } });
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
/** Закладка: у имени — счётчик или то, что на ней не так. */
const chip = (name: string) => screen.getByRole('button', { name: new RegExp(`^${name}( |$)`) });
const tab = async (name: string) => {
	await fireEvent.click(chip(name));
	await flush();
};
const group = (title: string) => `Изменить группу «${title}»`;
const note = () => screen.queryByText(m.m_shoes_save_note());

beforeEach(() => {
	for (const fn of Object.values(h)) if (vi.isMockFunction(fn)) fn.mockReset();
	h.getNodes.mockResolvedValue({ tunnels: [], proxies: [], groups: [] });
	h.listTunnels.mockResolvedValue([]);
	listProxies.mockReset().mockResolvedValue([]);
	h.putModel.mockResolvedValue(undefined);
	h.select.mockResolvedValue(undefined);
	h.leave = undefined;
	// Как kit: `beforeNavigate` — не сразу, а когда всё изменённое в обработчике уже дошло до компонентов.
	h.goto.mockImplementation(async (to: string | URL) => {
		await tick();
		navigate(to, { type: 'goto' });
	});
	goTo(HOME);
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
	it('FIRC stopped from the console: «Проверить» frees the toggle', async () => {
		await open(shoesState({ ...OFF, right: { ...OFF.right, lock: 'FIRC' } }));
		expect(screen.getByRole('checkbox', { name: 'Маршрутизация' })).toBeDisabled();
		h.getState.mockResolvedValue(OFF);
		await press('Проверить');
		expect(screen.getByRole('checkbox', { name: 'Маршрутизация' })).toBeEnabled();
		expect(button('Проверить')).toBeNull();
	});

	it('a failed read is an ordinary load error', async () => {
		h.getState.mockRejectedValue(new ApiError('module_unavailable', 'm', 503, { state: 'starting' }));
		h.getModel.mockRejectedValue(new ApiError('module_unavailable', 'm', 503, { state: 'starting' }));
		render(Page);
		await flush();
		expect(screen.getAllByRole('button', { name: m.common_retry() })).not.toHaveLength(0);
		expect(screen.queryByRole('heading', { level: 2 })).toBeNull();

		h.getState.mockResolvedValue(OFF);
		h.getModel.mockResolvedValue(A);
		for (const button of screen.getAllByRole('button', { name: m.common_retry() })) await fireEvent.click(button);
		await flush();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.getByText('a.example')).toBeInTheDocument();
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
		expect(screen.getByText(m.edit_conflict()).closest('.save-bar')).toContainElement(button('Сохранить'));
		expect(button('Сохранить')).toBeDisabled();

		// Поверх чужого — только после второго вопроса.
		await press(m.edit_conflict_force());
		expect(h.putModel).not.toHaveBeenCalled();
		const dialog = screen.getByRole('dialog');
		await fireEvent.click([...dialog.querySelectorAll('button')].find((b) => b.textContent?.includes(m.edit_conflict_force()))!);
		await flush();
		expect(h.putModel.mock.calls.map(([sent]) => sent.rules)).toEqual([[A.rules[1], A.rules[0]]]);
	});

	it('taking the new settings drops the edits', async () => {
		await open();
		await edit();
		h.getModel.mockResolvedValue(B);
		await press('Сохранить');
		await press(m.edit_conflict_take());
		expect([screen.queryByText(m.edit_conflict()), button('Сохранить')]).toEqual([null, null]);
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

	const field = (name: string) => screen.getByLabelText<HTMLTextAreaElement>(name);
	const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });
	const heading = () => screen.getByRole('heading', { level: 1 });
	/** Поле своих сайтов на странице правила. */
	const ENTRY = 'Сайт, адрес или подсеть';

	it('a rule opens as its own view, «Готово» puts it into the draft and focus is back at its row', async () => {
		await open();
		await press('b.example');
		expect(h.goto.mock.calls.map(([to]) => to)).toEqual(['?rule=1']);
		expect(heading()).toHaveTextContent('b.example');
		expect(document.activeElement).toBe(heading());
		expect(screen.queryByRole('table')).toBeNull();

		await press('Убрать b.example');
		await type(ENTRY, 'c.example');
		await press('Готово');
		expect(screen.getAllByRole('row')[2]).toHaveTextContent('c.example');
		expect(document.activeElement).toBe(screen.getByRole('button', { name: 'c.example' }));
		expect(h.putModel).not.toHaveBeenCalled();
		await press('Сохранить');
		expect(h.putModel.mock.calls[0][0].rules).toEqual([A.rules[0], { ...A.rules[1], domainSuffixes: ['c.example'] }]);
	});

	it('a new rule goes to the end; cancelled, it leaves nothing', async () => {
		await open();
		await press('Добавить правило');
		await press('Отмена');
		expect([button('Сохранить'), document.activeElement]).toEqual([null, button('Добавить правило')]);

		await press('Добавить правило');
		await type(ENTRY, 'new.example');
		await fireEvent.click(screen.getByRole('radio', { name: 'Напрямую' }));
		await press('Готово');
		expect(screen.getAllByRole('row').map((r) => r.textContent!.trim()).filter((t) => t.includes('example'))).toHaveLength(3);
		expect(document.activeElement).toBe(button('new.example'));
	});

	it('delete asks nothing and returns to the list', async () => {
		await open();
		await press('b.example');
		await press('Удалить правило');
		expect([screen.queryByRole('dialog'), button('b.example')]).toEqual([null, null]);
		expect(document.activeElement).toBe(button('a.example'));
		await press('Отмена');
		expect(button('b.example')).toBeInTheDocument();
	});

	it('what is typed in a rule outlives events, a missing component and a foreign change', async () => {
		await open();
		await press('b.example');
		await type(ENTRY, 'half-typed');
		h.getModel.mockResolvedValue(B);
		h.getState.mockRejectedValue(new ApiError('module_unavailable', 'm', 503, { state: 'starting' }));
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		expect(field(ENTRY).value).toBe('half-typed');

		h.getState.mockResolvedValue(OFF);
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		await press('Готово');
		// Правка легла в свою строку, а не в чужую модель; что делать с чужой — решает пользователь.
		expect(screen.getAllByRole('row').slice(1, 3).map((r) => r.querySelector('.what .kv-link')?.textContent)).toEqual(['a.example', 'b.example, half-typed']);
		expect(screen.getByText(m.edit_conflict())).toBeInTheDocument();
	});

	it('leaving with something typed in a rule asks too, once', async () => {
		await open();
		await press('b.example');
		const away: Nav = { willUnload: false, type: 'link', from: { route: { id: '/engine' } }, to: { route: { id: '/tunnels' }, url: new URL('http://localhost/tunnels') }, cancel: vi.fn() };
		h.leave!(away);
		expect(away.cancel).not.toHaveBeenCalled();
		await type(ENTRY, 'half-typed');
		h.leave!(away);
		await flush();
		expect(away.cancel).toHaveBeenCalledTimes(1);
		h.goto.mockImplementation(async () => {
			await tick();
			h.leave!(away);
		});
		await press(m.tunnel_unsaved_confirm());
		expect(away.cancel).toHaveBeenCalledTimes(1);
	});

	const TG = { tag: 'tg', title: 'Telegram', url: 'https://e.example/tg.srs', format: 'srs' as const, updateInterval: '1d', via: null };
	const FAST = { tag: 'g', title: 'Быстрые', kind: 'selector' as const, members: members('t-1', 't-2') };
	const C = model({ ...A, groups: [FAST], ruleSets: [TG] });

	it('a group and a list are edited in windows; the server hears of them on save', async () => {
		h.listTunnels.mockResolvedValue([{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }]);
		await open(OFF, C);
		await tab('Группы');
		button(group('Быстрые'))!.focus();
		await press(group('Быстрые'));
		await type('Название', 'Скорые');
		await press('Готово');
		expect(button(group('Скорые'))).toHaveFocus();
		await tab('Списки');
		await press('Telegram');
		await type('Название', 'Мессенджер');
		await press('Готово');
		expect(h.putModel).not.toHaveBeenCalled();
		await press('Сохранить');
		expect(h.putModel.mock.calls).toEqual([[{ ...C, groups: [{ ...FAST, title: 'Скорые' }], ruleSets: [{ ...TG, title: 'Мессенджер' }] }]]);
	});

	it('deleting from a window empties the row', async () => {
		await open(OFF, C);
		await tab('Группы');
		await press(group('Быстрые'));
		await press('Удалить');
		expect([button(group('Быстрые')), screen.queryByRole('dialog')]).toEqual([null, null]);
		await tab('Списки');
		await press('Telegram');
		await press('Удалить');
		expect([button('Telegram'), screen.queryByRole('dialog')]).toEqual([null, null]);
	});

	it('what is typed in a window outlives events, a missing component and a foreign change, and leaving asks', async () => {
		await open(OFF, C);
		await tab('Списки');
		await press('Telegram');
		await type('Название', 'Недопис');
		h.getModel.mockResolvedValue(B);
		h.getState.mockRejectedValue(new ApiError('module_unavailable', 'm', 503, { state: 'starting' }));
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		expect(field('Название').value).toBe('Недопис');
		const away: Nav = { willUnload: false, type: 'link', from: { route: { id: '/engine' } }, to: { route: { id: '/tunnels' }, url: new URL('http://localhost/tunnels') }, cancel: vi.fn() };
		h.leave!(away);
		expect(away.cancel).toHaveBeenCalledTimes(1);
		await flush();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Отмена' }).at(-1)!);
		await flush();

		h.getState.mockResolvedValue(OFF);
		document.dispatchEvent(new Event('visibilitychange'));
		await flush();
		await press('Готово');
		expect(button('Недопис')).toBeInTheDocument();
		expect(screen.getByText(m.edit_conflict())).toBeInTheDocument();
	});

	it('change of a manual group posts select and rereads nodes', async () => {
		const nodes = (now: string) => ({ tunnels: [], proxies: [], groups: [{ tag: 'g', kind: 'selector', now, members: ['t-1', 't-2'] }] });
		h.getNodes.mockResolvedValue(nodes('t-1'));
		await open(shoesState(), C);
		await tab('Группы');
		const choice = (id: string) => screen.getByRole('button', { name: new RegExp(`^${id}`) });
		const pressed = () => ['t-1', 't-2'].filter((id) => choice(id).getAttribute('aria-pressed') === 'true');
		expect(pressed()).toEqual(['t-1']);
		h.getNodes.mockResolvedValue(nodes('t-2'));
		let chosen!: () => void;
		h.select.mockReturnValue(new Promise<void>((done) => (chosen = done)));
		choice('t-2').focus();
		await fireEvent.click(choice('t-2'));
		await flush();
		// Ответа ещё нет: у отключённой кнопки браузер отнял бы фокус, поэтому второй выбор просто не берётся.
		expect(choice('t-2')).toBeEnabled();
		expect(choice('t-2')).toHaveFocus();
		await fireEvent.click(choice('t-2'));
		chosen();
		await flush();
		expect(h.select.mock.calls).toEqual([['g', { tunnel: 't-2' }]]);
		expect(pressed()).toEqual(['t-2']);
	});

	it('a list added from a rule is ticked in it and goes to the draft', async () => {
		await open();
		await press('b.example');
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'По ссылке' }));
		await flush();
		await type('Название', 'Мой');
		await type('Ссылка', 'https://e.example/my.srs');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Готово' }).at(-1)!);
		await flush();
		expect(button('Убрать список «Мой»')).toBeInTheDocument();
		await press('Готово');
		await press('Сохранить');
		const sent = h.putModel.mock.calls[0][0] as Model;
		expect(sent.rules[1].ruleSets).toEqual([sent.ruleSets[0].tag]);
	});

	it('ready sets become lists and rules at the end; from a rule — only lists, ticked in it', async () => {
		h.listTunnels.mockResolvedValue([{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }]);
		await open();
		await tab('Списки');
		await press('Добавить из готовых');
		await fireEvent.click(screen.getByLabelText('Telegram'));
		await fireEvent.click(screen.getByLabelText('Реклама и трекеры'));
		await fireEvent.click(screen.getByLabelText('Направление'));
		await fireEvent.click(screen.getByRole('option', { name: 'Хельсинки' }));
		await press('Добавить');
		await tab('Правила');
		await press('a.example');
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Из готовых наборов' }));
		await flush();
		await fireEvent.click(screen.getByLabelText('YouTube'));
		expect(screen.queryByLabelText('Направление')).toBeNull();
		// «Добавить» есть и на странице правила; окно — последним.
		await fireEvent.click(screen.getAllByRole('button', { name: 'Добавить' }).at(-1)!);
		await flush();
		expect(button('Убрать список «YouTube»')).toBeInTheDocument();
		await press('Готово');
		await press('Сохранить');
		const sent = h.putModel.mock.calls[0][0] as Model;
		expect(sent.ruleSets.map((x) => x.tag)).toEqual(['ads', 'telegram', 'youtube']);
		expect(sent.rules.map((r) => [r.ruleSets, r.target])).toEqual([
			[['youtube'], 'direct'],
			[[], 'direct'],
			[['ads'], 'block'],
			[['telegram'], { tunnel: 't-1' }],
		]);
	});

	// Мутация: правило без тегов новых списков → красный.
	it('a set ticked in a new rule comes to the draft with the rule; cancelled, it does not', async () => {
		await open();
		await press('Добавить правило');
		await fireEvent.click(screen.getByRole('checkbox', { name: 'YouTube' }));
		await press('Отмена');
		expect(button('Сохранить')).toBeNull();

		await press('Добавить правило');
		await fireEvent.click(screen.getByRole('checkbox', { name: 'YouTube' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'Напрямую' }));
		await press('Готово');
		await press('Сохранить');
		const sent = h.putModel.mock.calls[0][0] as Model;
		expect(sent.ruleSets.map((x) => x.tag)).toEqual(['youtube']);
		expect(sent.rules.at(-1)!.ruleSets).toEqual(['youtube']);
	});

	it('the plate of a failed download opens that list at «Скачивать через»; a list already removed cannot be opened', async () => {
		const failed = shoesState({ lastError: { code: 'shoes.rule_list', message: 'm', ruleList: { tag: 'tg', url: TG.url, via: null } } });
		await open(failed, C);
		await press('Открыть список');
		expect(document.activeElement).toBe(screen.getByLabelText('Скачивать через'));
		await press('Удалить');
		expect(button('Открыть список')).toBeNull();
	});

	it('what the component would refuse is told with its place before saving', async () => {
		await open(OFF, model({ ...A, groups: [FAST], ruleSets: [{ ...TG, updateInterval: '1h' }], ruleCacheDir: 'shoes-rules' }));
		await edit();
		expect(button('Сохранить')).toBeDisabled();
		expect(screen.getByText(/^Список «Telegram»: /)).toHaveTextContent('не чаще раза в 6 часов');
		// Откуда ошибка, видно и с другой закладки.
		expect(chip('Списки')).toHaveAccessibleName(/^Списки .*не чаще раза в 6 часов$/);
		await tab('Списки');
		await press('Telegram');
		await fireEvent.click(screen.getByLabelText('Обновление'));
		await fireEvent.click(screen.getByRole('option', { name: 'Раз в сутки' }));
		await press('Готово');
		expect(button('Сохранить')).toBeEnabled();
		expect(chip('Списки')).toHaveAccessibleName('Списки 1');
	});

	it('the settings go to the draft; a refusal opens their tab at the field', async () => {
		await open(OFF, C);
		await tab('Настройки');
		expect(here.search).toBe('?tab=settings');
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Google' }));
		await press('Добавить свой');
		await type('Адрес', 'dns.example');
		await press('Готово');
		await press('Добавить имя');
		await type('Имя', 'nas.home');
		await type('Адреса', '192.168.1.20\nfd00::20');
		await press('Готово');
		await tab('Правила');
		h.putModel.mockRejectedValue(new ApiError('shoes.invalid_model', 'm', 400, { field: 'dnsServers' }));
		await press('Сохранить');
		const dnsServers = ['https://1.1.1.1/dns-query', 'https://dns.example/dns-query'];
		expect(h.putModel.mock.calls).toEqual([[{ ...C, dnsServers, rewrites: [{ pattern: 'nas.home', addresses: ['192.168.1.20', 'fd00::20'] }] }]]);
		expect(here.search).toBe('?tab=settings');
		expect(chip('Настройки')).toHaveAccessibleName('Настройки Проверьте адрес сервера DNS');
		expect(screen.getByRole('group', { name: 'Серверы DNS' })).toHaveAccessibleDescription(/Проверьте адрес сервера DNS$/);
		// С неё можно уйти: открывает её только новый отказ.
		await tab('Группы');
		expect(here.search).toBe('?tab=groups');
		await tab('Настройки');
		button('dns.example')!.focus();
		await press('dns.example');
		await type('Адрес', 'other.example');
		await press('Готово');
		expect(button('other.example')).toHaveFocus();
		expect(chip('Настройки')).toHaveAccessibleName('Настройки');
		await press('nas.home');
		await press('Удалить');
		expect(button('nas.home')).toBeNull();
	});

	it('a refusal about a group or a list is told at it, on its tab', async () => {
		await open(OFF, C);
		await edit();
		h.putModel.mockRejectedValue(new ApiError('shoes.invalid_model', 'm', 400, { field: 'groups[0].members' }));
		await press('Сохранить');
		expect(screen.getByRole('alert')).toHaveTextContent('Группа «Быстрые»: ');
		expect(screen.getByRole('article', { name: 'Быстрые' })).toHaveTextContent('Один из участников группы недоступен');
		h.putModel.mockRejectedValue(new ApiError('shoes.invalid_model', 'm', 400, { field: 'ruleSets[0].via' }));
		await press('Сохранить');
		expect(button('Telegram')!.closest('li')).toHaveTextContent('Скачать через выбранное подключение нельзя. Выберите другое');
	});

	// Мутации: не передать группу из адреса.
	it('a link to a group opens the groups on it', async () => {
		goTo('?tab=groups&group=g');
		await open(OFF, C);
		expect(document.activeElement).toBe(screen.getByRole('article', { name: FAST.title }));
	});

	it('the tab is in the address; an unknown one is the rules; the draft is one for all', async () => {
		goTo('?tab=lists');
		await open(OFF, C);
		expect(button('Telegram')).toBeInTheDocument();
		cleanup();
		goTo('?tab=nothing');
		await open(OFF, C);
		expect(screen.getByRole('table')).toBeInTheDocument();
		expect(here.search).toBe('');
		await edit();
		for (const name of ['Группы', 'Списки', 'Настройки', 'Правила']) {
			await tab(name);
			expect([name, button('Сохранить')?.disabled]).toEqual([name, false]);
		}
		expect(here.search).toBe('');
		// Та же запись истории: «назад» уводит со страницы, а не по закладкам.
		expect(h.goto.mock.calls.map(([, options]) => options)).toEqual(Array(5).fill({ replaceState: true, keepFocus: true, noScroll: true }));
	});

	it('an unknown tab next to a rule does not close it', async () => {
		goTo('?rule=0&tab=nothing');
		await open();
		expect(button('Готово')).toBeInTheDocument();
		expect(here.search).toBe('?rule=0&tab=nothing');
	});

	it('a tab does not take the focus to the rule that was open before', async () => {
		await open();
		await press('b.example');
		await press('Отмена');
		expect(button('b.example')).toHaveFocus();
		await tab('Группы');
		chip('Правила').focus();
		await tab('Правила');
		expect(chip('Правила')).toHaveFocus();
	});

	const question = () => screen.queryByText(m.m_shoes_leave_typed());

	it('something typed in a rule is asked about on the way back to the list; the draft stays', async () => {
		const back = [
			() => navigate('/engine/shoes'),
			() => navigate('/engine/shoes', { type: 'popstate', delta: -1 }),
			() => navigate('?rule=0'),
		];
		const go = vi.spyOn(history, 'go').mockImplementation((delta) => void navigate('/engine/shoes', { type: 'popstate', delta }));
		await open();
		await edit();
		for (const [i, leave] of back.entries()) {
			await press('a.example');
			await type(ENTRY, 'half-typed');
			expect(leave()).toBe(true);
			await flush();
			expect(question()).toBeInTheDocument();
			await fireEvent.click(screen.getAllByRole('button', { name: 'Отмена' }).at(-1)!);
			await flush();
			expect([question(), field(ENTRY).value]).toEqual([null, 'half-typed']);

			leave();
			await flush();
			await press(m.tunnel_unsaved_confirm());
			expect(go).toHaveBeenCalledTimes(i > 0 ? 1 : 0);
			if (i === 2) {
				expect([field(ENTRY).value, button('Убрать b.example') !== null]).toEqual(['', true]);
				await press('Отмена');
			}
			// Недописанного нет, а порядок правил — прежняя правка — на месте.
			expect(screen.getAllByRole('row').slice(1, 3).map((r) => r.querySelector('.what .kv-link')?.textContent)).toEqual(['b.example', 'a.example']);
			expect(button('Сохранить')).toBeEnabled();
		}
		go.mockRestore();
	});

	it('nothing typed — nothing asked; the buttons of the rule ask nothing either', async () => {
		await open();
		await edit();
		await press('a.example');
		expect(navigate('/engine/shoes')).toBe(false);
		await flush();
		for (const name of ['Отмена', 'Готово', 'Удалить правило']) {
			navigate('?rule=1');
			await flush();
			await type(ENTRY, name === 'Готово' ? 'c.example' : 'half-typed');
			await press(name);
			expect([question(), screen.queryByRole('table') !== null]).toEqual([null, true]);
		}
		expect(screen.getAllByRole('row')).toHaveLength(3);
		// К строке правила, а не к началу страницы: прокрутку kit отменяет только это.
		const closing = h.goto.mock.calls.filter(([to]) => to === '/engine/shoes').map(([, options]) => options);
		// За «Удалить» последней строки адрес забывает и сама страница: такого правила уже нет.
		expect(closing).toEqual(Array(4).fill({ replaceState: true, keepFocus: true, noScroll: true }));
	});

	it('a window opened from a rule does not outlive it', async () => {
		await open();
		await press('b.example');
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'По ссылке' }));
		await flush();
		expect(navigate('/engine/shoes')).toBe(false);
		await flush();
		expect(screen.queryByRole('dialog')).toBeNull();

		await press('b.example');
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'По ссылке' }));
		await flush();
		await type('Название', 'Недопис');
		expect(navigate('/engine/shoes')).toBe(true);
		await flush();
		expect(question()).toBeInTheDocument();
		await press(m.tunnel_unsaved_confirm());
		expect([screen.queryByRole('dialog'), button('b.example') !== null]).toEqual([null, true]);
	});

	const byLink = async (title: string) => {
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'По ссылке' }));
		await flush();
		await type('Название', title);
		await type('Ссылка', `https://e.example/${title}.srs`);
		await fireEvent.click(screen.getAllByRole('button', { name: 'Готово' }).at(-1)!);
		await flush();
	};
	/** Что на самом деле в черновике: уходит по «Сохранить». */
	const saved = async () => {
		await press('Сохранить');
		const sent = h.putModel.mock.calls.at(-1)![0] as Model;
		return [sent.ruleSets.map((x) => x.title), sent.rules.map((r) => r.domainSuffixes[0])];
	};

	// Мутация: не возвращать черновик / помнить его с последнего добавления, а не с первого → красный.
	it('a cancelled rule leaves nothing its windows added; what was edited before stays', async () => {
		await open();
		await edit();
		await press('a.example');
		await byLink('Раз');
		await byLink('Два');
		await press('Отмена');
		expect(await saved()).toEqual([[], ['b.example', 'a.example']]);
	});

	// Мутация: возвращать только по кнопке «Отмена» → красный.
	it('the same on leaving through the question and by «back» with nothing to ask about', async () => {
		await open();
		await press('b.example');
		await byLink('Раз');
		expect(navigate('/engine/shoes')).toBe(true);
		await flush();
		await press(m.tunnel_unsaved_confirm());
		expect(button('Сохранить')).toBeNull();

		await press('b.example');
		await byLink('Два');
		await press('Убрать список «Два»');
		expect(navigate('/engine/shoes')).toBe(false);
		await flush();
		expect(button('Сохранить')).toBeNull();
	});

	// Мутация: не забывать запомненное по «Удалить правило» → красный.
	it('a deleted rule keeps the list its window added', async () => {
		await open();
		await press('b.example');
		await byLink('Раз');
		await press('Удалить правило');
		expect(await saved()).toEqual([['Раз'], ['a.example']]);
	});

	// Мутация: не забывать запомненное при уходе со страницы → старые правки вернулись бы.
	it('discarding everything on the way out is not undone by the open rule', async () => {
		const { unmount } = await open();
		await edit();
		await press('a.example');
		await byLink('Раз');
		expect(navigate('/tunnels')).toBe(true);
		await flush();
		await press(m.tunnel_unsaved_confirm());
		unmount();
		await open();
		expect(button('Сохранить')).toBeNull();
	});

	// Мутация: не возвращать черновик при снятии страницы → красный.
	it('a page taken away with a rule open keeps the edits, not what that rule added', async () => {
		const { unmount } = await open();
		await edit();
		await press('a.example');
		await byLink('Раз');
		unmount();
		goTo(HOME);
		await open();
		expect(await saved()).toEqual([[], ['b.example', 'a.example']]);
	});

	it('after deleting, focus is on the row that took the place, then on the button that adds', async () => {
		const rewrites = ['a.home', 'b.home'].map((pattern) => ({ pattern, addresses: ['192.0.2.1'] }));
		const dnsServers = ['https://a.dns/dns-query', 'https://1.1.1.1/dns-query', 'https://b.dns/dns-query'];
		await open(OFF, model({ groups: [FAST, { ...FAST, tag: 'h', title: 'Вторые' }], ruleSets: [TG, { ...TG, tag: 'ads', title: 'Реклама', url: 'https://e.example/ads.srs' }], rewrites, dnsServers }));
		for (const [where, first, second, add] of [
			['Группы', group('Быстрые'), group('Вторые'), 'Добавить группу'],
			['Списки', 'Telegram', 'Реклама', 'Добавить из готовых'],
			['Настройки', 'a.home', 'b.home', 'Добавить имя'],
			['Настройки', 'a.dns', 'b.dns', 'Добавить свой'],
		]) {
			await tab(where);
			await press(first);
			await press('Удалить');
			expect(button(second)).toHaveFocus();
			await press(second);
			await press('Удалить');
			expect(button(add)).toHaveFocus();
		}
	});

	it('after deleting from the middle and the end, focus is on the neighbour, not on the first row', async () => {
		await open(OFF, model({ dnsServers: ['a', 'b', 'c'].map((x) => `tls://${x}.dns`) }));
		await tab('Настройки');
		await press('b.dns');
		await press('Удалить');
		expect(button('c.dns')).toHaveFocus();
		await press('Добавить свой');
		await type('Адрес', 'tls://d.dns');
		await press('Готово');
		await press('d.dns');
		await press('Удалить');
		expect(button('c.dns')).toHaveFocus();
	});

	it('a rule that is not there opens the list', async () => {
		goTo('?rule=7');
		await open();
		expect(screen.getByRole('table')).toBeInTheDocument();
		// Адрес забыт: иначе восьмое правило, добавленное потом, открылось бы по «Обновить».
		expect(h.goto.mock.calls).toEqual([['/engine/shoes', { replaceState: true, keepFocus: true, noScroll: true }]]);
		expect(here.search).toBe('');
		cleanup();

		h.goto.mockClear();
		for (const [address, site] of [['?rule=0', 'a.example'], ['?rule=new', '']]) {
			goTo(address);
			await open();
			expect(button(`Убрать ${site}`) !== null).toBe(site !== '');
			expect(field(ENTRY).value).toBe('');
			cleanup();
		}
		// Пока настроек нет, неизвестно, есть ли такая строка.
		goTo('?rule=0');
		h.getModel.mockReturnValue(new Promise(() => {}));
		render(Page);
		await flush();
		expect(h.goto).not.toHaveBeenCalled();
	});

	it('without rules yet nothing is said about the DNS of the router', async () => {
		const { unmount } = await open(OFF, model());
		expect(document.body).not.toHaveTextContent('Если в роутере прописан');
		unmount();
		await open(OFF);
		expect(document.body).toHaveTextContent('Если в роутере прописан сервер DNS 172.18.0.2');
	});

	it('with a foreign change the marks of the running rules are not shown at the rows of the draft', async () => {
		const u = { rule: 0, ruleSet: null, ranges: ['0.0.0.0/0'], count: 1, code: 'defaultRoute' as const, reason: 'r' };
		await open(shoesState({ unrouted: [u] }));
		await edit();
		expect(screen.getAllByText(/Часть адресов идёт мимо туннеля/)).toHaveLength(2);
		h.getModel.mockResolvedValue(B);
		await press('Сохранить');
		expect(screen.getByText(m.edit_conflict())).toBeInTheDocument();
		expect(screen.queryByText(/Часть адресов идёт мимо туннеля/)).toBeNull();
	});

	it('a failed list of tunnels leaves the rest in place', async () => {
		h.listTunnels.mockRejectedValue(new TypeError('Failed to fetch'));
		await open();
		expect(screen.getByRole('alert')).toHaveTextContent('Список туннелей не получен');
		expect(screen.getByText('a.example')).toBeInTheDocument();
	});

	// Мутация: плашка только об отказе туннелей → красный.
	it('a failed list of proxies is named and can be retried', async () => {
		listProxies.mockRejectedValue(new TypeError('Failed to fetch'));
		await open();
		expect(screen.getByRole('alert')).toHaveTextContent('Список прокси не получен');
		listProxies.mockResolvedValue([]);
		await press('Повторить');
		expect(screen.queryByRole('alert')).toBeNull();
	});
});
