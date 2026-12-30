import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { ShoesState } from './api';
import { model, rule, shoesState, STATE_LIST_FAILED, STATE_OVER_LIMIT } from './fixtures.test-helper';
import { draftOf, moveRule } from './model';
import StatePanel from './StatePanel.svelte';

const FREE = { held: false, holder: null, lock: null, error: null };
const HELD = { ...FREE, held: true, holder: 'shoes' };
const titles: Record<string, string> = { ads: 'Реклама' };

function show(state: ShoesState, changes: Record<string, unknown> = {}) {
	const ontoggle = vi.fn();
	const onrecheck = vi.fn();
	const onopenlist = vi.fn();
	const props = {
		state,
		draft: draftOf(model()),
		titleOf: (tag: string) => titles[tag] ?? tag,
		tunnelName: () => 'Хельсинки',
		busy: false,
		error: null,
		ontoggle,
		onrecheck,
		onopenlist,
		...changes,
	};
	return { ontoggle, onrecheck, onopenlist, ...render(StatePanel, { props }) };
}
const text = () => document.body.textContent!.replace(/\s+/g, ' ');
const toggle = () => screen.getByRole<HTMLInputElement>('checkbox', { name: 'Маршрутизация' });
const button = (name: string) => screen.queryByRole('button', { name });

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

describe('shoes state panel', () => {
	it('names every state in words', () => {
		const lastError = { code: 'shoes.config', message: 'bad', ruleList: null };
		const cases: [Partial<ShoesState>, string, string | null][] = [
			[{ right: FREE, running: false, ready: false }, 'Выключена', null],
			[{}, 'Включена', 'Работает'],
			[{ ready: false }, 'Включена', 'Запускается'],
			[{ ready: false, running: false, lastError }, 'Включена', 'Не работает'],
			[{ ready: false, running: false }, 'Включена', 'Не работает'],
			[{ ready: false, running: false, starting: true }, 'Включена', 'Запускается'],
			[{ right: { ...HELD, lock: 'FIRC' } }, 'Включена', 'Не работает'],
		];
		const tags = ['Работает', 'Запускается', 'Не работает'];
		for (const [changes, label, tag] of cases) {
			const { unmount } = show(shoesState(changes));
			expect(screen.getByText(label)).toBeInTheDocument();
			expect(toggle().checked).toBe(label === 'Включена');
			expect(tags.filter((t) => screen.queryByText(t))).toEqual(tag ? [tag] : []);
			unmount();
		}
	});

	it('over-limit warning is shown beside the state, with the list, its routes and the limit from the state', () => {
		show({ ...(JSON.parse(STATE_OVER_LIMIT) as ShoesState), listRouteLimit: 1500 });
		expect(text()).toContain('Список «Реклама» слишком большой: ему нужно 2001 маршрутов, а на все списки отведено 1500.');
	});

	it('every reason the router is not answered for has its own words', () => {
		const told: Record<string, string> = {
			no_fake_dns: m.m_shoes_redirect_no_fake_dns(),
			no_iptables: m.m_shoes_redirect_no_iptables(),
			no_addresses: m.m_shoes_redirect_no_addresses(),
			slow_start: m.m_shoes_redirect_slow_start(),
			failed: m.m_shoes_redirect_failed(),
			// Причина от более новой сборки.
			from_the_future: m.m_shoes_redirect_unknown(),
		};
		expect(new Set(Object.values(told)).size).toBe(6);
		for (const [reason, words] of Object.entries(told)) {
			show(shoesState({ dnsRedirect: { active: false, reason } }));
			expect(screen.getByText(words)).toBeInTheDocument();
			expect(text()).not.toContain(m.m_shoes_redirect_on());
			expect(text()).not.toContain(m.common_policy_filter_off());
			cleanup();
		}
	});

	it('off and not running are left to the switch and the failure plate', () => {
		for (const reason of ['off', 'not_running']) {
			show(shoesState({ dnsRedirect: { active: false, reason } }));
			expect(text()).not.toContain(m.m_shoes_redirect_unknown());
			expect(document.querySelector('.notice')).toBeNull();
			cleanup();
		}
	});

	it('a working redirect asks nothing of the devices, warns of the policy filter and offers no DNS address', () => {
		show(shoesState({ dnsRedirect: { active: true } }));
		expect(text()).toContain('Устройствам дома ничего настраивать не нужно');
		expect(screen.getByText(m.common_policy_filter_off())).toBeInTheDocument();
		expect(text()).not.toContain('172.18.0.2');
		expect(button('Где указать?')).toBeNull();
		cleanup();
		// Прежний модуль поля не даёт.
		show(shoesState());
		expect(text()).not.toContain('172.18.0.2');
		expect(text()).not.toContain(m.common_policy_filter_off());
	});

	it('what the module refused is told under the words, also while the rules still stand', () => {
		const message = 'iptables: No chain/target/match by that name.';
		const { rerender } = show(shoesState({ dnsRedirect: { active: false, reason: 'failed', message } }));
		const plate = () => document.querySelector('.notice.error')!;
		expect(plate()).toHaveTextContent(m.m_shoes_redirect_failed());
		expect(plate().querySelector('details')).toHaveTextContent(message);
		return rerender({ state: shoesState({ dnsRedirect: { active: true, reason: 'failed', message } }) }).then(() => {
			expect(plate()).toHaveTextContent(m.m_shoes_redirect_failed_active());
			expect(text()).not.toContain(m.m_shoes_redirect_on());
			expect(screen.getByText(m.common_policy_filter_off())).toBeInTheDocument();
		});
	});

	it('with routing down the DNS address is to be taken off the router', async () => {
		const down = { running: false, ready: false };
		const remove = (dns: string) => `Если в роутере прописан сервер DNS ${dns}, уберите его: без маршрутизации он не отвечает.`;
		const { rerender } = show(shoesState({ ...down, clientDns: '172.19.7.2' }));
		// Не запустилась — её запустят снова: убирать адрес рано.
		expect(text()).toContain('Если в роутере прописан сервер DNS 172.19.7.2, то пока маршрутизация не работает, он не отвечает.');
		expect(text()).not.toContain('уберите его');
		const off = shoesState({ ...down, right: FREE, clientDns: '172.19.7.3' });
		await rerender({ state: off });
		expect(text()).toContain(remove('172.19.7.3'));
		expect(text()).not.toContain('то пока маршрутизация не работает');
		const engine = { status: 'absent' as const, version: null, build: null, reason: null };
		await rerender({ state: shoesState({ ...down, engine }) });
		expect(text()).toContain(remove('172.18.0.2'));

		// Правил ещё не было — и DNS никто не советовал.
		await rerender({ state: off, noRules: true });
		expect(text()).not.toContain('сервер DNS');
		await rerender({ state: shoesState(down) });
		expect(text()).not.toContain('DNS 172.18.0.2');
		await rerender({ noRules: false });
		for (const state of [
			shoesState(),
			shoesState({ ready: false }),
			// По этому адресу может отвечать другой движок.
			shoesState({ ...down, right: { ...FREE, holder: 'ibbur' } }),
		]) {
			await rerender({ state });
			expect(text()).not.toContain('Если в роутере прописан');
		}
	});

	it('the toggle is disabled while another module holds the right and while a request is in flight', async () => {
		const { ontoggle, onrecheck, rerender } = show(shoesState({ right: { ...FREE, holder: 'ibbur' }, running: false, ready: false }));
		expect(toggle()).toBeDisabled();
		expect(text()).toContain('Сейчас маршрутами управляет ibbur.');
		expect(text()).toContain('Выключите ibbur');
		expect(text()).not.toContain('S99firc');
		expect(button('Проверить')).toBeNull();

		// Занято службой вне ядра — ещё до включения.
		await rerender({ state: shoesState({ right: { ...FREE, lock: 'FIRC' }, running: false, ready: false }) });
		expect(toggle()).toBeDisabled();
		expect(text()).toContain('Сейчас маршрутами управляет FIRC.');
		expect(text()).toContain('FIRC работает сам, без AWG Manager.');
		expect(screen.getByText('touch /opt/etc/firc/disabled && /opt/etc/init.d/S99firc stop')).toBeInTheDocument();
		await fireEvent.click(button('Проверить')!);
		expect(onrecheck).toHaveBeenCalledOnce();

		await rerender({ state: shoesState({ right: FREE, running: false, ready: false }), busy: true });
		expect(toggle()).toBeDisabled();
		await rerender({ busy: false });
		expect(toggle()).toBeEnabled();
		await fireEvent.click(toggle());
		expect(ontoggle.mock.calls).toEqual([[true]]);
		// Включено — это ответ модуля, а не нажатие.
		expect(toggle().checked).toBe(false);
	});

	it('routing can always be turned off, even without the engine or beside FIRC', async () => {
		const absent = { status: 'absent' as const, version: null, build: null, reason: null };
		const { ontoggle, rerender } = show(shoesState({ engine: absent, right: FREE, running: false, ready: false }));
		expect(toggle()).toBeDisabled();
		expect(text()).toContain('Движок не установлен');
		expect(text()).toContain('Переустановите компонент маршрутизации.');
		expect(screen.queryByText(m.failure_details())).toBeNull();

		const unsupported = { ...absent, status: 'unsupported' as const, reason: 'version 0.3.8-awgm.1 is below 0.3.8-awgm.4' };
		await rerender({ state: shoesState({ engine: unsupported, right: FREE, running: false, ready: false }) });
		expect(toggle()).toBeDisabled();
		expect(text()).toContain(m.m_shoes_engine_unsupported());
		expect(text()).toContain('Обновите компонент маршрутизации.');
		expect(text()).toContain('version 0.3.8-awgm.1 is below');

		await rerender({ state: shoesState({ engine: absent, running: false, ready: false, blocked: ['192.0.2.0/24'] }) });
		expect(toggle()).toBeEnabled();
		expect(screen.getByText('Не работает')).toBeInTheDocument();
		await fireEvent.click(toggle());
		expect(ontoggle.mock.calls).toEqual([[false]]);

		await rerender({ state: shoesState({ right: { ...HELD, lock: 'FIRC' } }) });
		expect(toggle()).toBeEnabled();
	});

	it('a list that failed is opened at its tunnel field, and routing is started again', async () => {
		const failed = { ...(JSON.parse(STATE_LIST_FAILED) as ShoesState), running: false, ready: false };
		const { onopenlist, ontoggle, rerender } = show(failed);
		expect(text()).toContain('Не скачался список «Реклама». Проверьте туннель «Хельсинки».');
		await fireEvent.click(button('Открыть список')!);
		expect(onopenlist.mock.calls).toEqual([['ads', 'via']]);
		await fireEvent.click(button('Запустить снова')!);
		expect(ontoggle.mock.calls).toEqual([[true]]);

		// Движок работает на прежних списках: новые настройки сам он не повторит (B46).
		ontoggle.mockClear();
		await rerender({ state: { ...failed, running: true, ready: true } });
		expect(button('Открыть список')).toBeInTheDocument();
		expect(button('Запустить снова')).toBeNull();
		await fireEvent.click(button('Повторить')!);
		expect(ontoggle.mock.calls).toEqual([[true]]);
	});

	it('a start is not told as a failure before it has failed', async () => {
		const { rerender } = show(shoesState({ running: false, ready: false, starting: true }));
		expect(document.querySelector('.notice.error, .notice.warn')).toBeNull();
		expect(button('Запустить снова')).toBeNull();
		// Не вышло — и сказать об этом нечего, кроме самого отказа.
		await rerender({ state: shoesState({ running: false, ready: false, starting: false }) });
		expect(screen.getByText('Движок не запущен').closest('.notice')).toHaveClass('error');
		expect(button('Запустить снова')).toBeEnabled();
	});

	it('the routes given back by FIRC are not told as taken', () => {
		const lastError = { code: 'shoes.lock_held', message: 'busy', ruleList: null };
		show(shoesState({ running: false, ready: false, lastError }));
		expect(text()).toContain('Движок не запущен');
		expect(text()).not.toContain('Маршруты заняты');
		expect(button('Запустить снова')).toBeEnabled();
		cleanup();
		show(shoesState({ running: false, ready: false, lastError, right: { ...HELD, lock: 'FIRC' } }));
		expect(text().split('маршрутами управляет FIRC')).toHaveLength(2);
	});

	it('nothing is offered to repeat where turning on would only refuse or is already going on', async () => {
		const lastError = { code: 'shoes.exited', message: 'm', ruleList: null };
		const { rerender } = show(shoesState());
		const offered = () => [button('Повторить'), button('Запустить снова')].some(Boolean);
		expect(offered()).toBe(false);
		await rerender({ state: shoesState({ ready: false, lastError }) });
		expect(screen.getByText('Запускается')).toBeInTheDocument();
		expect(screen.getByText('Движок упал, запускается снова').closest('.notice')).toHaveClass('warn');
		expect(offered()).toBe(false);
		await rerender({ state: shoesState({ running: false, ready: false, right: { ...HELD, lock: 'FIRC' }, lastError }) });
		expect(offered()).toBe(false);
		await rerender({ state: shoesState({ running: false, ready: false, right: FREE, lastError }) });
		expect(offered()).toBe(false);
	});

	it('a refused switch is told by what was asked, once', async () => {
		const off = { right: FREE, running: false, ready: false };
		const e = new ApiError('shoes.firc_outdated', 'update it', 409);
		const lastError = { code: 'shoes.firc_outdated', message: 'update it', ruleList: null };
		const { rerender } = show(shoesState({ ...off, lastError }), { error: { on: true, error: e } });
		expect(text().split('Обновите FIRC')).toHaveLength(2);

		const internal = new ApiError('internal', 'm', 500);
		await rerender({ state: shoesState(off), error: { on: true, error: internal } });
		expect(text()).toContain('Не удалось включить маршрутизацию');
		await rerender({ state: shoesState(), error: { on: false, error: internal } });
		expect(text()).toContain('Выключите ещё раз');
	});

	it('addresses closed with the engine down are counted and the first ones are named', async () => {
		const blocked = Array.from({ length: 12 }, (_, i) => `192.0.2.${i}/32`);
		const { rerender } = show(shoesState({ running: false, ready: false, blocked }));
		expect(text()).toContain('12 адресов из правил не открываются совсем');
		expect(text()).toContain('192.0.2.9/32 и ещё 2');
		expect(text()).not.toContain('192.0.2.10/32');
		await rerender({ state: shoesState({ blocked }) });
		expect(text()).not.toContain('не открываются совсем');

		// Уборка сорвалась уже без права: адреса закрыты, хотя маршрутизация выключена.
		const lastError = { code: 'shoes.teardown_failed', message: 'm', ruleList: null };
		await rerender({ state: shoesState({ right: { ...FREE, holder: 'firc' }, running: false, ready: false, blocked, lastError }) });
		expect(text()).toContain('12 адресов из правил не открываются совсем');
		expect(text()).toContain('Уборка повторится сама');
		await rerender({ state: shoesState({ right: FREE, running: false, ready: false, blocked, lastError }) });
		expect(text()).toContain('12 адресов из правил не открываются совсем');
		expect(text()).toContain('Включите маршрутизацию и выключите снова.');
	});

	it('an ordinary start does not name the closed addresses, a start after a fall does', async () => {
		const starting = { running: true, starting: true, ready: false, blocked: ['198.18.0.0/15'], lastError: null };
		const { rerender } = show(shoesState(starting));
		expect(screen.getByText('Запускается')).toBeInTheDocument();
		expect(text()).not.toContain('198.18.0.0/15');
		await rerender({ state: shoesState({ ...starting, lastError: { code: 'shoes.exited', message: 'm', ruleList: null } }) });
		expect(screen.getByText('Запускается')).toBeInTheDocument();
		expect(text()).toContain('198.18.0.0/15');
		// «Не работает», причины нет.
		await rerender({ state: shoesState({ ...starting, running: false, starting: false }) });
		expect(text()).toContain('198.18.0.0/15');
	});

	it('routes the router refused are told with the reason, and the writing is not shown as going on', async () => {
		const routesError = { code: 'notAdded', message: 'the router refused 192.0.2.0/24', list: null };
		const { rerender } = show(shoesState({ routesError, pendingRoutes: 3 }));
		const plate = screen.getByText('Роутер не принял часть маршрутов: эти адреса идут мимо туннеля').closest<HTMLElement>('.notice')!;
		expect(plate).toHaveClass('warn');
		expect(plate.querySelector('details')).not.toHaveAttribute('open');
		expect(plate.querySelector('details')).toHaveTextContent('the router refused 192.0.2.0/24');
		expect(text()).not.toContain('Записываются маршруты');

		await rerender({ state: shoesState({ routesError: null, pendingRoutes: 3 }) });
		expect(text()).toContain('Записываются маршруты, осталось 3');
		// Прежний модуль поля не даёт.
		await rerender({ state: shoesState({ pendingRoutes: 3 }) });
		expect(text()).toContain('Записываются маршруты, осталось 3');
		expect(document.querySelector('.notice.warn')).toBeNull();
	});

	it('rules that miss the tunnel are named by their rows in the draft', () => {
		const d = draftOf(model({ rules: [rule({ ipCidrs: ['0.0.0.0/0'] }), rule(), rule()] }));
		const u = { rule: 0, ruleSet: null, ranges: ['0.0.0.0/0'], count: 1, code: 'defaultRoute' as const, reason: 'r' };
		show(shoesState({ unrouted: [u], pendingRoutes: 3 }), { draft: moveRule(d, 0, 1) });
		expect(text()).toContain('Часть адресов идёт мимо туннеля: правило 2');
		expect(text()).toContain('Записываются маршруты, осталось 3');
	});
});
