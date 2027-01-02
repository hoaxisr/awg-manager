import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import type { ModuleRow } from '$lib/api/coreModules';
import type { PortRow, PublicationRow, Publications } from '$lib/api/externalAccess';
import { modules as store } from '$lib/stores/modules';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';

const api = vi.hoisted(() => ({
	listPorts: vi.fn(),
	closePort: vi.fn(),
	listPublications: vi.fn(),
	removePublication: vi.fn(),
	applyPublications: vi.fn(),
}));
vi.mock('$lib/api/externalAccess', () => api);
const listen = vi.hoisted(() => ({ getListen: vi.fn() }));
vi.mock('$lib/api/listen', () => listen);
const modules = vi.hoisted(() => ({ listModules: vi.fn(), getCatalog: vi.fn() }));
vi.mock('$lib/api/coreModules', () => modules);

import ExternalAccess from './ExternalAccess.svelte';
import { AccessState } from './state.svelte';

const both = (s: string) => ({ ru: s, en: s });
const module_ = (name: string, title: string) => ({ name, title: both(title), menu: [{ href: `/${name}` }] }) as ModuleRow;
const port = (n: number, over: Partial<PortRow> = {}): PortRow => ({ proto: 'tcp', port: n, state: 'applied', module: 'vless', ...over });
const route = (module: string, over: Partial<PublicationRow['routes'][number]> = {}) => ({ module, pathPrefix: '/', running: true, ...over });
const pub = (name: string, over: Partial<PublicationRow> = {}): PublicationRow => ({
	name,
	fqdn: `${name}.example.keenetic.pro`,
	state: 'applied',
	routes: [route('vless')],
	...over,
});
const pubs = (over: Partial<Publications> = {}): Publications => ({
	keendns: { configured: true, name: 'example.keenetic.pro' },
	items: [],
	foreign: [],
	...over,
});

let stop: () => void;
const settled = () => new Promise((r) => setTimeout(r));
async function show(ports: PortRow[] = [], publications: Publications = pubs()) {
	api.listPorts.mockResolvedValue(ports);
	api.listPublications.mockResolvedValue(publications);
	return mount();
}
async function mount() {
	const state = new AccessState();
	render(ExternalAccess, { props: { state } });
	stop = state.start();
	await settled();
	return state;
}

/** Строки всех таблиц: ячейки текстом, как их читает человек. */
const cells = () =>
	screen
		.queryAllByRole('row')
		.map((r) => within(r).queryAllByRole('cell').map((c) => c.textContent?.replace(/\s+/g, ' ').trim()))
		.filter((c) => c.length);
const button = (name: string) => screen.getAllByRole<HTMLButtonElement>('button', { name }).at(-1)!;
const dialog = () => within(screen.getByRole('dialog'));

beforeEach(() => {
	modules.listModules.mockResolvedValue([module_('vless', 'Серверы VLESS'), module_('tg', 'Telegram-прокси')]);
	listen.getListen.mockResolvedValue({ addresses: ['127.0.0.1:2222', '192.168.1.1:2222'] });
	api.closePort.mockResolvedValue(undefined);
	api.removePublication.mockResolvedValue(undefined);
});
afterEach(() => {
	stop();
	Object.values(api).forEach((fn) => fn.mockReset());
	modules.listModules.mockReset();
	// Стор один на все тесты файла, а при отказе он держит прежние данные.
	store.applyMutationResponse([]);
});

describe('порты', () => {
	it('shows state and reason by the mock, and closes only an open port', async () => {
		await show([
			port(443),
			port(8443, { module: 'tg', state: 'not_applied', reason: { code: 'listening', message: 'порт слушает другой процесс' } }),
			port(2053, { state: 'removed', reason: { code: 'gone', message: 'правила больше нет в настройках роутера' } }),
			port(5000, { proto: 'udp', module: 'x-foo', state: 'not_applied', reason: { code: 'no_wan', message: 'нет подключения к интернету' } }),
		]);
		expect(cells()).toEqual([
			['443 TCP', 'Серверы VLESS', 'Открыт', 'Закрыть'],
			['8443 TCP', 'Telegram-прокси', 'Не открыт Порт занят другой программой. Выберите другой на странице компонента.', ''],
			['2053 TCP', 'Серверы VLESS', 'Закрыт Правило удалили на роутере. Чтобы открыть порт, включите доступ на странице компонента.', ''],
			['5000 UDP', 'x-foo', 'Не открыт Нет подключения к интернету.', ''],
		]);
		expect(screen.getAllByRole('link', { name: 'Серверы VLESS' })[0].getAttribute('href')).toBe('/vless');
		expect(screen.queryByRole('link', { name: 'x-foo' })).toBeNull();
		expect(screen.queryByText('Из интернета к компонентам доступа нет.')).toBeNull();
	});

	it('asks before closing, sends once and rereads the list', async () => {
		await show([port(443)]);
		await fireEvent.click(button('Закрыть'));
		expect(dialog().getByText('Закрыть порт 443?')).toBeTruthy();
		expect(dialog().getByText('Компонент «Серверы VLESS» перестанет принимать подключения из интернета. Открыть порт снова можно на странице компонента.')).toBeTruthy();
		expect(api.closePort).not.toHaveBeenCalled();

		await fireEvent.click(dialog().getByRole('button', { name: 'Отмена' }));
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(api.closePort).not.toHaveBeenCalled();

		let done!: () => void;
		api.closePort.mockReturnValue(new Promise<void>((r) => (done = r)));
		await fireEvent.click(button('Закрыть'));
		await fireEvent.click(button('Закрыть порт'));
		const busy = dialog().getByRole<HTMLButtonElement>('button', { name: 'Выполнение…' });
		expect(busy.disabled).toBe(true);
		expect(dialog().getByRole<HTMLButtonElement>('button', { name: 'Отмена' }).disabled).toBe(true);
		await fireEvent.click(busy);
		expect(api.closePort.mock.calls).toEqual([['tcp', 443]]);

		api.listPorts.mockResolvedValue([port(443, { state: 'removed', reason: { code: 'closed', message: 'порт закрыли в панели' } })]);
		done();
		await settled();
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(cells()[0][2]).toBe('Закрыт Порт закрыли в панели.');
	});

	it('shows the refusal of the core in the dialog', async () => {
		await show([port(443)]);
		api.closePort.mockRejectedValue(new ApiError('upstream', 'роутер отказал', 502));
		await fireEvent.click(button('Закрыть'));
		await fireEvent.click(button('Закрыть порт'));
		await settled();
		expect(dialog().getByRole('alert').textContent).toContain('Не выполнено: роутер отказал');
		expect(button('Закрыть порт').disabled).toBe(false);
		// Новое окно — без прежнего отказа.
		await fireEvent.click(dialog().getByRole('button', { name: 'Отмена' }));
		await fireEvent.click(button('Закрыть'));
		expect(dialog().queryByRole('alert')).toBeNull();
	});
});

describe('домены KeenDNS', () => {
	it('shows addresses, states and reasons by the mock', async () => {
		await show(
			[],
			pubs({
				items: [
					pub('vless'),
					pub('tg', { routes: [route('tg', { pathPrefix: '/proxy' })] }),
					pub('stop', { routes: [route('vless', { running: false })] }),
					pub('home', { state: 'not_applied', reason: { code: 'foreign', message: 'домен занят записью роутера' } }),
					pub('bad', { state: 'not_applied', reason: { code: 'router', message: 'ndms: boom' }, routes: [route('vless', { running: false })] }),
					pub('left', { state: 'not_applied', reason: { code: 'ownerless', message: 'владельцев нет, запись ещё не снята' }, routes: [] }),
					pub('big', { reason: { code: 'long_uploads', message: '/etc/nginx/nginx.conf подменён другой программой' } }),
				],
			}),
		);
		expect(cells()).toEqual([
			['vless.example.keenetic.pro', 'Серверы VLESS', 'Работает', 'Отключить'],
			['tg.example.keenetic.pro/proxy', 'Telegram-прокси', 'Работает', 'Отключить'],
			['stop.example.keenetic.pro', 'Серверы VLESS', 'Не работает Компонент остановлен.', 'Отключить'],
			['home.example.keenetic.pro', 'Серверы VLESS', 'Не работает Домен «home» уже занят на роутере. Выберите другой на странице компонента.', 'Повторить Отключить'],
			['bad.example.keenetic.pro', 'Серверы VLESS', 'Не работает Роутер отказал или не ответил. Подробностиndms: boom', 'Повторить Отключить'],
			['left.example.keenetic.pro', '—', 'Не работает Домен больше никому не нужен, но роутер его ещё не снял.', 'Повторить Отключить'],
			['big.example.keenetic.pro', 'Серверы VLESS', 'Работает Долгие закачки не действуют. Подробности/etc/nginx/nginx.conf подменён другой программой', 'Отключить'],
		]);
		expect(screen.getByText('Работают по HTTPS, порты для них открывать не нужно.')).toBeTruthy();
	});

	it('without a KeenDNS name says so in both sections and hides router records', async () => {
		await show(
			[],
			pubs({
				keendns: { configured: false },
				items: [pub('vless', { fqdn: undefined, state: 'not_applied', reason: { code: 'no_keendns', message: 'KeenDNS не настроен' } })],
				foreign: [{ name: 'home', upstream: 'http://192.168.1.20:5000', public: true }],
			}),
		);
		expect(screen.getAllByText('У роутера нет домена KeenDNS')).toHaveLength(2);
		expect(screen.getByText('Без него адреса компонентов не работают. Домен задаётся в веб-интерфейсе роутера, раздел «Доменное имя».')).toBeTruthy();
		expect(cells()).toEqual([['vless', 'Серверы VLESS', 'Не работает', 'Повторить Отключить']]);
		expect(screen.queryByText('Работают по HTTPS, порты для них открывать не нужно.')).toBeNull();
		expect(screen.queryByText('Другие домены на роутере')).toBeNull();
	});

	it('an unread router is not reported as a missing KeenDNS name', async () => {
		await show([], pubs({ keendns: { configured: false }, items: [pub('vless')], error: { code: 'router', message: 'ndms: роутер не отвечает' } }));
		expect(screen.getByRole('alert').textContent).toContain('Не удалось прочитать настройки роутера: роутер отказал или не ответил');
		expect(screen.getByRole('alert').querySelector('details')?.textContent).toContain('ndms: роутер не отвечает');
		expect(screen.queryByText('У роутера нет домена KeenDNS')).toBeNull();
		expect(screen.queryByText('Из интернета к компонентам доступа нет.')).toBeNull();
	});

	it('lists records made by others', async () => {
		const panel = { name: 'panel', upstream: 'http://192.168.1.1:2222', public: false };
		await show([], pubs({ foreign: [{ name: 'home', upstream: 'http://192.168.1.20:5000', public: true }, panel] }));
		expect(screen.getByText('Из интернета к компонентам доступа нет.')).toBeTruthy();
		expect(screen.getByText('Их завели не компоненты. Изменить можно в веб-интерфейсе роутера.')).toBeTruthy();
		expect(cells().flat()).toEqual(['home.example.keenetic.pro', '192.168.1.20:5000', 'Из интернета', 'panel.example.keenetic.pro', '192.168.1.1:2222', 'Только из домашней сети']);
		expect(screen.queryByText('Порты')).toBeNull();
		expect(screen.queryByText('Домены KeenDNS')).toBeNull();
	});

	it('a router record leading to the panel is shown once, in the panel section', async () => {
		const record = { name: 'panel', upstream: 'http://192.168.1.1:2222', public: true };
		await show([], pubs({ foreign: [record, { name: 'nas', upstream: 'http://192.168.1.20:2222', public: true }] }));
		expect(cells()).toEqual([
			['panel.example.keenetic.pro', 'Заведён на роутере'],
			['nas.example.keenetic.pro', '192.168.1.20:2222', 'Из интернета'],
		]);
		stop();
		cleanup();
		// Без адресов панели чужую запись не узнать: она остаётся среди чужих.
		listen.getListen.mockRejectedValue(new Error('занято'));
		await show([], pubs({ foreign: [record] }));
		expect(cells()).toEqual([['panel.example.keenetic.pro', '192.168.1.1:2222', 'Из интернета']]);
		expect(button('Открыть доступ')).toBeTruthy();
	});

	it('asks before disconnecting and removes by name', async () => {
		await show([], pubs({ items: [pub('tg', { routes: [route('tg', { pathPrefix: '/proxy' })] })] }));
		await fireEvent.click(button('Отключить'));
		expect(dialog().getByText('Отключить tg.example.keenetic.pro?')).toBeTruthy();
		expect(api.removePublication).not.toHaveBeenCalled();
		api.listPublications.mockResolvedValue(pubs());
		await fireEvent.click(dialog().getByRole('button', { name: 'Отключить' }));
		await settled();
		expect(api.removePublication.mock.calls).toEqual([['tg']]);
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByText('Из интернета к компонентам доступа нет.')).toBeTruthy();
	});
});

describe('загрузка', () => {
	it('a failed port list does not hide the names, and retry reloads it', async () => {
		api.listPorts.mockRejectedValueOnce(new Error('ядро перезапускается')).mockResolvedValue([port(443)]);
		api.listPublications.mockResolvedValue(pubs({ items: [pub('vless')] }));
		await mount();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось загрузить порты: ядро перезапускается');
		expect(cells()).toHaveLength(1);
		await fireEvent.click(button('Повторить'));
		await settled();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(cells()).toHaveLength(2);
	});

	it('a failed name list does not hide the ports and is not an empty page', async () => {
		api.listPorts.mockResolvedValue([port(443)]);
		api.listPublications.mockRejectedValue(new Error('занято'));
		await mount();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось загрузить домены KeenDNS: занято');
		expect(cells()).toHaveLength(1);
		expect(screen.queryByText('Из интернета к компонентам доступа нет.')).toBeNull();
	});

	it('one unread list is not proof that nothing is open', async () => {
		api.listPorts.mockResolvedValue([]);
		api.listPublications.mockRejectedValueOnce(new Error('занято')).mockResolvedValue(pubs({ error: { code: 'router', message: 'ndms: роутер не отвечает' } }));
		await mount();
		expect(screen.queryByText('Из интернета к компонентам доступа нет.')).toBeNull();
		await fireEvent.click(button('Повторить'));
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('роутер не отвечает');
		expect(screen.queryByText('Из интернета к компонентам доступа нет.')).toBeNull();
	});

	it('a failed refresh keeps the list', async () => {
		await show([port(443)]);
		api.listPorts.mockRejectedValue(new Error('занято'));
		invalidateResource('ports');
		await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS + 20));
		expect(screen.getByRole('alert').textContent).toContain('Не удалось загрузить порты: занято');
		expect(cells()).toHaveLength(1);
	});

	it('without the module list shows module names', async () => {
		modules.listModules.mockRejectedValue(new Error('нет'));
		await show([port(443)]);
		expect(cells()[0][1]).toBe('vless');
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('rereads on core invalidation without polling', async () => {
		await show();
		const event = async (key: 'ports' | 'publications' | 'modules') => {
			invalidateResource(key);
			await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS + 20));
		};
		api.listPorts.mockResolvedValue([port(443)]);
		await event('ports');
		expect(cells()).toHaveLength(1);
		api.listPublications.mockResolvedValue(pubs({ items: [pub('vless')] }));
		await event('publications');
		expect(cells()).toHaveLength(2);
		// Остановка компонента публикации не инвалидирует, только `modules`.
		api.listPublications.mockResolvedValue(pubs({ items: [pub('vless', { routes: [route('vless', { running: false })] })] }));
		await event('modules');
		expect(cells()[1][2]).toContain('Компонент остановлен.');
	});
});
