// Окно клиента, окно `.conf` и меню строки (B17–B20, B22, B30).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard/s-1'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$lib/utils/copyNotify', () => ({ copyNotify: vi.fn() }));
vi.mock('$lib/utils/saveConf', () => ({ saveConf: vi.fn() }));
const draw = vi.hoisted(() => vi.fn(async () => '<svg viewBox="0 0 185 185"/>'));
vi.mock('qrcode', () => ({ default: { toString: draw } }));
import { copyNotify } from '$lib/utils/copyNotify';
import { saveConf } from '$lib/utils/saveConf';
import { event } from '$lib/test-utils/coreStream';
import { peer, router, view } from './pages.test-helper';
import ServerPage from './ServerPage.svelte';

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

const flush = () => new Promise((done) => setTimeout(done));
const CONF = '[Interface]\nPrivateKey = secret\nI1 = <b 0xab12>\n';

async function open(server = view(), extra: Record<string, unknown> = {}) {
	const fake = router({ '/servers/s-1': server, ...extra });
	render(ServerPage, { id: 's-1' });
	await screen.findByText('Добавить клиента');
	return fake;
}
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const field = (name: string | RegExp) => screen.getByRole<HTMLInputElement>('textbox', { name });
const type = (name: string | RegExp, value: string) => fireEvent.input(field(name), { target: { value } });
const line = (name: string) => screen.getByText(name, { selector: '.name-link' }).closest('tr')!;
async function menu(name: string, item: string) {
	await fireEvent.click(within(line(name)).getByRole('button', { name: 'Действия' }));
	await fireEvent.click(screen.getByRole('menuitem', { name: item }));
}
/** Отказ следующего изменяющего запроса. */
const refuse = (body: object) => vi.mocked(fetch).mockResolvedValueOnce(new Response(JSON.stringify(body), { status: 409 }));

describe('окно клиента', () => {
	it('добавление: сети списком, сигнатура создаётся без полей на экране (B17)', async () => {
		const { sent } = await open();
		await fireEvent.click(button('Добавить клиента'));
		expect(button('Добавить').disabled).toBe(true);
		expect(screen.queryByRole('textbox', { name: /I1|сигнатур/i })).toBeNull();
		await type('Название', ' Дача ');
		await type('Сети за клиентом', '192.168.5.0/24\n192.168.6.0/24, ');
		await fireEvent.click(button('Добавить'));
		await vi.waitFor(() => expect(sent).toHaveLength(1));
		const [method, path, body] = sent[0] as [string, string, Record<string, unknown> & { signature: { profile: string; i1: string } }];
		expect([method, path]).toEqual(['POST', '/servers/s-1/peers']);
		expect(body).toMatchObject({ name: 'Дача', dns: [], allowedIps: [], remoteSubnets: ['192.168.5.0/24', '192.168.6.0/24'] });
		expect(body.address).toBeUndefined();
		expect(body.signature.profile).toBe('quic_initial');
		expect(body.signature.i1).toMatch(/^<b 0x/);
		await vi.waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('занятая сеть: текст модуля под полем сетей, окно не закрывается (B38)', async () => {
		await open();
		await fireEvent.click(button('Добавить клиента'));
		await type('Название', 'Дача');
		await type('Сети за клиентом', '192.168.1.0/24');
		const message = 'Сеть 192.168.1.0/24 занята: сеть «Home»';
		const second = 'Сети по обе стороны должны быть разными.';
		refuse({ code: 'awgserver.subnet_occupied', message, details: { field: 'remoteSubnets' } });
		await fireEvent.click(button('Добавить'));
		await vi.waitFor(() => expect(field('Сети за клиентом').getAttribute('aria-invalid')).toBe('true'));
		const hint = field('Сети за клиентом').getAttribute('aria-describedby')!;
		expect(document.getElementById(hint)!.textContent).toContain(`${message}. ${second}`);
		expect(screen.queryByRole('alert', { name: /не сохранён/ })).toBeNull();
		expect(screen.queryByText(/Клиент не сохранён/)).toBeNull();
		expect(field('Название').value).toBe('Дача');
	});

	it.each([
		['name', 'Название'],
		['address', 'Адрес'],
		['dns', 'DNS клиента'],
		['remoteSubnets', 'Сети за клиентом'],
		['allowedIps', 'Сети, по одной в строке'],
	])('отказ о поле %s — под ним, правка его снимает', async (name, label) => {
		await open();
		await fireEvent.click(button('Добавить клиента'));
		await type('Название', 'Дача');
		await fireEvent.click(screen.getByRole('button', { name: /Что клиент пускает/ }));
		await fireEvent.click(screen.getByRole('option', { name: 'Свой список' }));
		await type('Сети, по одной в строке', '10.0.0.0/8');
		refuse({ code: 'invalid_body', message: 'не годится', details: { field: name } });
		await fireEvent.click(button('Добавить'));
		await vi.waitFor(() => expect(field(label).getAttribute('aria-invalid')).toBe('true'));
		expect(document.getElementById(field(label).getAttribute('aria-describedby')!)!.textContent).toBe('не годится');
		expect(screen.queryByText(/Клиент не сохранён/)).toBeNull();
		await type('Название', 'Баня');
		expect(field(label).getAttribute('aria-invalid')).toBeNull();
	});

	it('прочий отказ — под окном, не под полем сетей', async () => {
		await open();
		await fireEvent.click(button('Добавить клиента'));
		await type('Название', 'Дача');
		refuse({ code: 'conflict', message: 'адрес занят' });
		await fireEvent.click(button('Добавить'));
		expect((await screen.findByText(/Клиент не сохранён: адрес занят/))).toBeTruthy();
		expect(field('Сети за клиентом').getAttribute('aria-invalid')).toBeNull();
	});

	it('правка шлёт только изменённое, перечитывание ввод не затирает (B18)', async () => {
		const server = view({ peers: [peer('p2', 'Телефон', { dns: ['1.1.1.1'], remoteSubnets: ['192.168.5.0/24'] })] });
		const fake = await open(server);
		await menu('Телефон', 'Изменить');
		await type('Название', 'Планшет');
		fake.gets['/servers/s-1'] = view({ peers: [peer('p2', 'Другой', { dns: ['9.9.9.9'] })] });
		vi.useFakeTimers();
		await event('awgserver.servers');
		vi.useRealTimers();
		await screen.findByText('Другой', { selector: '.name-link' });
		expect(field('Название').value).toBe('Планшет');
		expect(field('DNS клиента').value).toBe('1.1.1.1');
		await fireEvent.click(button('Сохранить'));
		await vi.waitFor(() => expect(fake.sent).toEqual([['PUT', '/servers/s-1/peers/p2', { name: 'Планшет' }]]));
	});
});

describe('конфигурация', () => {
	const conf = { '/servers/s-1/peers/p2/conf': CONF };
	const withConf = async (text = CONF, server = view()) => {
		await open(server, conf);
		vi.mocked(fetch).mockResolvedValueOnce(new Response(text));
		await fireEvent.click(within(line('Телефон')).getByRole('button', { name: 'Конфигурация клиента' }));
		await vi.waitFor(() => expect(button('Копировать').disabled).toBe(false));
	};

	it('содержимое у QR, «Копировать» и «Скачать .conf» одно: в коде отличается только регистр hex (B22)', async () => {
		await withConf();
		const code = await screen.findByRole('img', { name: /QR/ });
		expect(code.getAttribute('src')).toBe(`data:image/svg+xml;charset=utf-8,${encodeURIComponent('<svg viewBox="0 0 185 185"/>')}`);
		expect(code.style.getPropertyValue('--cell')).toBe('185px');
		await fireEvent.click(button('Копировать'));
		await fireEvent.click(button('Скачать .conf'));
		expect(vi.mocked(copyNotify).mock.calls).toEqual([[CONF]]);
		expect(vi.mocked(saveConf).mock.calls).toEqual([['Телефон', CONF]]);
		expect(draw.mock.calls[0]).toContain(CONF.replace('ab12', 'AB12'));
		expect(vi.mocked(fetch).mock.calls.at(-1)![0]).toBe('/api/m/awgserver/servers/s-1/peers/p2/conf');
	});

	it.each([['3.1', 'AmneziaWG'], ['wireguard', 'WireGuard']] as const)('подпись под кодом: %s — приложение %s', async (mode, app) => {
		await withConf(CONF, view({ mode }));
		expect(await screen.findByText(`Отсканируйте в приложении ${app}`)).toBeTruthy();
	});

	it('не помещается в код: «скачайте файл», картинки нет', async () => {
		draw.mockRejectedValueOnce(new Error('The amount of data is too big to be stored in a QR Code'));
		await withConf();
		expect(await screen.findByText(/скачайте файл/)).toBeTruthy();
		expect(screen.queryByRole('img', { name: /QR/ })).toBeNull();
		expect(button('Скачать .conf').disabled).toBe(false);
	});

	it('без ключа клиента — «файл только у клиента», ни кнопки, ни пункта меню (B28)', async () => {
		await open(view({ peers: [peer('p2', 'Телефон', { hasSecret: false }), peer('p3', 'Ноутбук')] }));
		expect(line('Телефон').textContent!.replace(/\s+/g, ' ')).toContain('10.8.0.2 · файл только у клиента');
		expect(line('Ноутбук').textContent).not.toContain('только у клиента');
		expect(within(line('Телефон')).queryByRole('button', { name: /Конфигурация клиента/ })).toBeNull();
		expect(within(line('Ноутбук')).getByRole('button', { name: /Конфигурация клиента/ })).toBeTruthy();
		await fireEvent.click(within(line('Телефон')).getByRole('button', { name: 'Действия' }));
		expect(screen.getByRole('menuitem', { name: 'Изменить' })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: 'Конфигурация клиента' })).toBeNull();
	});
});

describe('меню строки', () => {
	it('«Сбросить счётчик» шлёт запрос своего клиента (B30)', async () => {
		const { sent } = await open();
		await menu('Ноутбук', 'Сбросить счётчик');
		await flush();
		expect(sent).toEqual([['POST', '/servers/s-1/peers/p3/traffic/reset', undefined]]);
	});

	it('удаление — после подтверждения и своего клиента', async () => {
		const { sent } = await open();
		await menu('Ноутбук', 'Удалить');
		expect(screen.getByText('Удалить клиента «Ноутбук»?')).toBeTruthy();
		expect(sent).toEqual([]);
		await fireEvent.click(button('Удалить'));
		await vi.waitFor(() => expect(sent).toEqual([['DELETE', '/servers/s-1/peers/p3', undefined]]));
	});
});
