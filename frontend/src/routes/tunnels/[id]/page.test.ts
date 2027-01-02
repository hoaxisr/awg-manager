// Карточка туннеля на ядре: тело PUT, ввод против свежих данных, отказы, уход со страницы.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import type { Tunnel } from '$lib/api/tunnels';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';

const h = vi.hoisted(() => ({
	refetch: vi.fn(),
	edit: vi.fn(),
	wan: vi.fn(),
	system: vi.fn(),
	success: vi.fn(),
	error: vi.fn(),
	goto: vi.fn(),
	guard: null as null | ((nav: unknown) => void),
	page: null as null | { set: (v: unknown) => void },
}));
vi.mock('$lib/stores/tunnels', async () => {
	const { get, writable } = await import('svelte/store');
	const state = writable({ data: null as unknown, status: 'loading', error: null as unknown });
	return { tunnels: { subscribe: state.subscribe, set: state.set, peek: () => get(state), refetch: h.refetch } };
});
vi.mock('$lib/api/tunnels', () => ({ edit: h.edit, wan: h.wan, system: h.system, restoreMtu: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/api/system', () => ({ getTraffic: () => new Promise(() => {}) }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error, warning: vi.fn() } }));
vi.mock('$app/navigation', () => ({
	goto: h.goto,
	replaceState: vi.fn(),
	beforeNavigate: (fn: (nav: unknown) => void) => (h.guard = fn),
}));
vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	const page = writable({ params: { id: 't-aaaaaa' }, url: new URL('http://localhost/tunnels/t-aaaaaa') });
	h.page = page as unknown as typeof h.page;
	return { page };
});

import { tunnels } from '$lib/stores/tunnels';
import Page from './+page.svelte';

const KEY = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=';

const tunnel = (over: Partial<Tunnel> = {}): Tunnel => ({
	id: 't-aaaaaa',
	name: 'Германия',
	enabled: false,
	backend: 'kernel',
	defaultRoute: true,
	wan: 'auto',
	publicKey: KEY,
	hasPresharedKey: false,
	interface: { addresses: ['10.0.0.2/32'], mtu: 1280, dns: [], awg: { qlen: 0, jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0, s3: 0, s4: 0, h1: '1', h2: '2', h3: '3', h4: '4' } },
	peer: { publicKey: KEY, endpoint: 'de.example:51820', allowedIps: ['0.0.0.0/0'], persistentKeepalive: '25' },
	link: null,
	state: 'stopped',
	rx: 0,
	tx: 0,
	stale: false,
	check: { settings: { enabled: true, method: 'http', target: '', intervalSec: 45, failThreshold: 3, excludeColos: [] }, state: 'off', fails: 0, target: 'http://cp.cloudflare.com/' },
	...over,
});

const set = (data: Tunnel[] | null, status = 'fresh', error: unknown = null) => {
	(tunnels as unknown as { set: (v: unknown) => void }).set({ data, status, error });
	flushSync();
};

const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const type = (label: string, value: string) => fireEvent.input(field(label), { target: { value } });
const saveButton = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Сохранить' });
const PSK = m.tunnel_card_psk();
/** Состояние ключа — в самом поле, пояснение — за «?». */
const pskState = () => field(PSK).placeholder;
const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const tab = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const sentBody = () => h.edit.mock.calls[0][1];

async function save() {
	await fireEvent.click(saveButton());
	await waitFor(() => expect(h.edit).toHaveBeenCalled());
}

beforeEach(() => {
	vi.resetAllMocks();
	h.refetch.mockResolvedValue(undefined);
	h.edit.mockResolvedValue(undefined);
	h.wan.mockResolvedValue([
		{ id: 'ISP', label: 'Провайдер', up: true },
		{ id: 'UsbLte0', label: 'Модем', up: false },
	]);
	h.system.mockReturnValue(new Promise(() => {}));
	h.page!.set({ params: { id: 't-aaaaaa' }, url: new URL('http://localhost/tunnels/t-aaaaaa') });
	set([tunnel()]);
});

describe('карточка туннеля', () => {
	it('у тумблеров нет отступа под спиннер — край общий с полями', async () => {
		const { container } = render(Page);
		await tab('Проверка');
		expect(container.querySelector('.tab-form .toggle-container')).not.toBeNull();
		expect(container.querySelector('.tab-form .toggle-spinner-slot')).toBeNull();
	});

	it('MTU изменили в Keenetic — плашка; совпадает — плашки нет', () => {
		render(Page);
		const plate = () => screen.queryByText(/MTU туннеля изменили в Keenetic: теперь 1300/);
		expect(plate()).toBeNull();
		set([tunnel({ routerMtu: 1300 })]);
		expect(plate()).not.toBeNull();
	});

	it('card_put_only_changed_blocks: правка имени шлёт только имя', async () => {
		render(Page);
		expect(saveButton().disabled).toBe(true);
		await type('Название туннеля', 'Дом');
		await save();
		expect(h.edit.mock.calls[0][0]).toBe('t-aaaaaa');
		expect(sentBody()).toEqual({ name: 'Дом' });
		await waitFor(() => expect(saveButton().disabled).toBe(true));
	});

	it('card_never_sends_empty_private_key: блок interface целиком, ключа нет', async () => {
		render(Page);
		await type('MTU', '1400');
		await save();
		expect(sentBody()).toEqual({
			interface: { addresses: ['10.0.0.2/32'], mtu: 1400, dns: [], awg: tunnel().interface.awg },
		});
		expect(sentBody().interface).not.toHaveProperty('privateKey');
	});

	it('введённый приватный ключ уходит, а после сохранения поле пустое', async () => {
		render(Page);
		await type('Приватный ключ', KEY);
		await save();
		expect(sentBody().interface.privateKey).toBe(KEY);
		await waitFor(() => expect(field('Приватный ключ').value).toBe(''));
		expect(saveButton().disabled).toBe(true);
	});

	it('общий ключ задан: «Убрать» шлёт пустую строку, «Вернуть» — отменяет', async () => {
		set([tunnel({ hasPresharedKey: true })]);
		render(Page);
		expect(pskState()).toBe(m.tunnel_card_key_set());
		await type('Адрес сервера (Endpoint)', 'nl.example:51820');
		await type(PSK, KEY);
		await click(m.tunnel_card_psk_remove());
		expect(field(PSK).disabled).toBe(true);
		expect(field(PSK).value).toBe('');
		expect(pskState()).toBe(m.tunnel_card_psk_removing());
		await click(m.tunnel_card_psk_restore());
		expect(field(PSK).disabled).toBe(false);
		await save();
		expect(sentBody().peer).not.toHaveProperty('presharedKey');
		expect(sentBody()).not.toHaveProperty('interface');
		h.edit.mockClear();
		await click(m.tunnel_card_psk_remove());
		// Свежий ответ ядра после сохранения: ключа больше нет.
		h.refetch.mockImplementation(async () => set([tunnel()]));
		await save();
		expect(sentBody().peer.presharedKey).toBe('');
		await waitFor(() => expect(pskState()).toBe(m.tunnel_card_psk_unset()));
		expect(field(PSK).disabled).toBe(false);
		expect(screen.queryByRole('button', { name: m.tunnel_card_psk_remove() })).toBeNull();
		expect(screen.queryByRole('button', { name: m.tunnel_card_psk_restore() })).toBeNull();
	});

	it('общий ключ не задан: ссылки нет, новый ключ уходит и поле пустеет', async () => {
		render(Page);
		expect(pskState()).toBe(m.tunnel_card_psk_unset());
		expect(screen.queryByRole('button', { name: m.tunnel_card_psk_remove() })).toBeNull();
		await type(PSK, KEY);
		h.refetch.mockImplementation(async () => set([tunnel({ hasPresharedKey: true })]));
		await save();
		expect(sentBody().peer.presharedKey).toBe(KEY);
		await waitFor(() => expect(pskState()).toBe(m.tunnel_card_key_set()));
		expect(field(PSK).value).toBe('');
	});

	it('ошибка числового поля маскировки видна у него', async () => {
		render(Page);
		await tab('Маскировка');
		await type('Jc', '-1');
		await fireEvent.click(saveButton());
		expect(h.edit).not.toHaveBeenCalled();
		expect(field('Jc').getAttribute('aria-invalid')).toBe('true');
	});

	it('проверка — по полям', async () => {
		render(Page);
		await tab('Проверка');
		await type('Проверять каждые, с', '60');
		await save();
		expect(sentBody()).toEqual({ check: { intervalSec: 60 } });
	});

	it('исключение из политик: уходит только check.hold', async () => {
		render(Page);
		await tab('Проверка');
		await fireEvent.click(screen.getByRole('checkbox', { name: m.tunnel_card_check_hold() }));
		await save();
		expect(sentBody()).toEqual({ check: { hold: true } });
	});

	it('проверка выключена — исключать нечем: переключатель недоступен', async () => {
		render(Page);
		await tab('Проверка');
		const hold = screen.getByRole<HTMLInputElement>('checkbox', { name: m.tunnel_card_check_hold() });
		expect(hold.disabled).toBe(false);
		await fireEvent.click(screen.getByRole('checkbox', { name: m.tunnel_card_check_enabled() }));
		expect(hold.disabled).toBe(true);
	});

	const checked = (method: 'http' | 'icmp', target: string, live: string) =>
		tunnel({ check: { ...tunnel().check, settings: { ...tunnel().check.settings, method, target }, target: live } });
	const pick = async (name: string) => {
		await fireEvent.click(screen.getByLabelText(m.tunnel_card_check_method()));
		await fireEvent.click(screen.getByRole('option', { name }));
	};

	it('способ Ping: адрес очищается, подсказка своя, городов выхода нет', async () => {
		set([checked('http', 'http://a/b', 'http://a/b')]);
		render(Page);
		await tab('Проверка');
		await pick('Ping');
		expect(field(m.tunnel_card_check_target()).value).toBe('');
		expect(screen.getByText('IP-адрес или домен. Пусто — узел общего адреса')).toBeTruthy();
		expect(screen.queryByLabelText(m.tunnel_card_check_colos())).toBeNull();
		await save();
		expect(sentBody()).toEqual({ check: { method: 'icmp', target: '' } });
	});

	it('после Ping узел не выдаётся за адрес страницы', async () => {
		set([checked('icmp', '1.1.1.1', '1.1.1.1')]);
		render(Page);
		await tab('Проверка');
		expect(field(m.tunnel_card_check_target()).value).toBe('1.1.1.1');
		await pick(m.tunnel_card_check_http());
		expect(field(m.tunnel_card_check_target()).value).toBe('');
		expect(screen.queryByText(/Сейчас:/)).toBeNull();
	});

	it('свежие данные не затирают ввод, нетронутое обновляется; «не применено» у состояния', async () => {
		render(Page);
		await type('Название туннеля', 'Дом');
		set([tunnel({ name: 'Другое', stale: true, interface: { ...tunnel().interface, mtu: 1380 } })]);
		expect(field('Название туннеля').value).toBe('Дом');
		expect(field('MTU').value).toBe('1380');
		expect(screen.getByText('Изменения не применены')).toBeTruthy();
		await save();
		expect(sentBody()).toEqual({ name: 'Дом' });
	});

	it('перевод туннеля: правка «среди выходов», сделанная до него, не уезжает', async () => {
		set([tunnel({ defaultRoute: false })]);
		render(Page);
		await tab('Маршруты');
		await fireEvent.click(screen.getByRole('checkbox', { name: m.tunnel_card_default_route() }));
		await tab('Основное');
		await type('Название туннеля', 'Дом');
		set([tunnel({ backend: 'nativewg', defaultRoute: false })]);
		await save();
		expect(sentBody()).toEqual({ name: 'Дом' });
	});

	it('отказ ядра — текстом у полосы сохранения, ввод остаётся', async () => {
		h.edit.mockRejectedValue(new ApiError('invalid_body', 'неверное значение: endpoint host:port', 400));
		render(Page);
		await type('Название туннеля', 'Дом');
		await save();
		await waitFor(() => expect(screen.getByRole('alert').textContent).toBe('неверное значение: endpoint host:port'));
		expect(field('Название туннеля').value).toBe('Дом');
		expect(saveButton().disabled).toBe(false);
	});

	it('негодное поле не отправляется, ошибка у поля', async () => {
		render(Page);
		await type('MTU', '9000');
		await fireEvent.click(saveButton());
		expect(h.edit).not.toHaveBeenCalled();
		expect(screen.getByText('Целое число от 576 до 1500')).toBeTruthy();
	});

	it.each<[string, Partial<Tunnel>, boolean]>([
		['проверка не прошла при свежем рукопожатии', { state: 'running', handshake: Math.floor(Date.now() / 1000) - 30, check: { ...tunnel().check, state: 'down' } }, true],
		['проверка не прошла, рукопожатие давно', { state: 'running', handshake: Math.floor(Date.now() / 1000) - 3600, check: { ...tunnel().check, state: 'down' } }, false],
		['проверка проходит', { state: 'running', handshake: Math.floor(Date.now() / 1000) - 30, check: { ...tunnel().check, state: 'ok' } }, false],
	])('card_hint_r055: %s', (_, over, shown) => {
		set([tunnel(over)]);
		render(Page);
		expect(screen.queryByText(m.tunnel_card_hint_check_down()) !== null).toBe(shown);
	});

	it('card_asks_before_leaving_dirty: уход спрашивает, согласие уводит', async () => {
		render(Page);
		const at = (path: string) => {
			const url = new URL(path, 'http://localhost');
			const id = url.pathname.split('/')[2];
			return { url, route: { id: id ? '/tunnels/[id]' : '/tunnels' }, params: { id } };
		};
		const nav = (path: string) => ({
			type: 'link',
			from: at('/tunnels/t-aaaaaa'),
			to: at(path),
			willUnload: false,
			cancel: vi.fn(),
		});
		const clean = nav('/tunnels');
		h.guard!(clean);
		expect(clean.cancel).not.toHaveBeenCalled();

		await type('Название туннеля', 'Дом');
		const sameRouteOtherId = nav('/tunnels/t-bbbbbb');
		h.guard!(sameRouteOtherId);
		expect(sameRouteOtherId.cancel).toHaveBeenCalled();
		const otherTab = nav('/tunnels/t-aaaaaa?tab=check');
		h.guard!(otherTab);
		expect(otherTab.cancel).not.toHaveBeenCalled();

		flushSync();
		await fireEvent.click(screen.getByRole('button', { name: 'Уйти без сохранения' }));
		expect(h.goto.mock.calls[0][0].pathname).toBe('/tunnels/t-bbbbbb');
		expect(field('Название туннеля').value).toBe('Германия');
	});

	it('туннеля нет — так и сказано, после перечитывания списка', async () => {
		let done!: () => void;
		h.refetch.mockReturnValue(new Promise<void>((ok) => (done = ok)));
		set([]);
		render(Page);
		expect(screen.queryByText('Туннеля нет')).toBeNull();
		done();
		await waitFor(() => expect(screen.getByText('Туннеля нет')).toBeTruthy());
		expect(screen.getByRole('link', { name: m.tunnels_back_to_list() }).getAttribute('href')).toBe('/tunnels');
	});

	it('подключение: ни себя, ни своих потомков; пропавший интерфейс виден и выбран', async () => {
		set([
			tunnel({ wan: { iface: 'Gone0' } }),
			tunnel({ id: 't-bbbbbb', name: 'Дочерний', wan: { tunnel: 't-aaaaaa' } }),
			tunnel({ id: 't-cccccc', name: 'Внук', wan: { tunnel: 't-bbbbbb' } }),
			tunnel({ id: 't-dddddd', name: 'Сосед' }),
		]);
		render(Page);
		await tab('Маршруты');
		const trigger = screen.getByLabelText('Через что подключаться к серверу');
		await waitFor(() => expect(trigger.textContent).toContain('Gone0 — сейчас нет на роутере'));
		await fireEvent.click(trigger);
		const options = screen.getAllByRole('option').map((o) => o.textContent!.trim());
		expect(options).toEqual(['Автоматически', 'Gone0 — сейчас нет на роутере', 'Провайдер (ISP)', 'Модем (UsbLte0) — нет подключения', 'Сосед']);
	});

	// Мутации: не смотреть на тип родителя / прятать все туннели / не отсеивать потомков.
	it('NativeWG: идёт только через NativeWG, переключателя маршрута по умолчанию нет', async () => {
		const nativewg = (over: Partial<Tunnel>) => tunnel({ backend: 'nativewg', defaultRoute: false, ...over });
		set([
			nativewg({}),
			nativewg({ id: 't-bbbbbb', name: 'Дочерний', wan: { tunnel: 't-aaaaaa' } }),
			nativewg({ id: 't-cccccc', name: 'WARP' }),
			tunnel({ id: 't-dddddd', name: 'Сосед' }),
		]);
		render(Page);
		await tab('Маршруты');
		await waitFor(() => expect(h.wan).toHaveBeenCalled());
		await fireEvent.click(screen.getByLabelText('Через что подключаться к серверу'));
		const options = screen.getAllByRole('option').map((o) => o.textContent!.trim());
		expect(options).toEqual(['Автоматически', 'Провайдер (ISP)', 'Модем (UsbLte0) — нет подключения', 'WARP']);
		expect(screen.queryByRole('checkbox', { name: 'Показывать среди интернет-выходов роутера' })).toBeNull();
		expect(screen.getByText(m.tunnel_card_default_route_nativewg())).toBeTruthy();
		await fireEvent.click(screen.getByRole('option', { name: 'WARP' }));
		await save();
		expect(sentBody()).toEqual({ wan: { tunnel: 't-cccccc' } });
	});
});
