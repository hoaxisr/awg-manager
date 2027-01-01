// Страница принятого из Keenetic: обычный WireGuard, расхождения и возврат.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';

// Ссылка на закладку «Маскировка» — из истории или чужая.
vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard/s-1?tab=masking'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$lib/utils/failure', async (original) => ({ ...(await original<object>()), notifyActionFailure: vi.fn() }));
import { goto } from '$app/navigation';
import { notifyActionFailure } from '$lib/utils/failure';
import { router, settle, view } from './pages.test-helper';
import ServerPage from './ServerPage.svelte';

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
	vi.clearAllMocks();
});

const ADOPTED = view({ mode: 'wireguard', adopted: true, drift: [] });

async function open(server = ADOPTED) {
	const fake = router({ '/servers/s-1': server });
	render(ServerPage, { id: 's-1' });
	await settle();
	return fake;
}
const press = async (name: string | RegExp, from: HTMLElement = document.body) => {
	await fireEvent.click(within(from).getByRole('button', { name }));
	await settle();
};
const button = (name: string) => screen.queryByRole('button', { name });
const tab = (name: RegExp) => screen.queryByRole('button', { name });
const settings = async () => {
	await fireEvent.click(screen.getByRole('button', { name: /^Настройки/ }));
	await settle();
};

describe('обычный WireGuard', () => {
	it('закладки «Маскировка» нет, ссылка на неё открывает клиентов', async () => {
		await open();
		expect(tab(/Маскировка/)).toBeNull();
		expect(button('Добавить клиента')).toBeTruthy();
	});

	it('режим сменили в Keenetic, пока открыта «Маскировка», — «Взять» открывает клиентов', async () => {
		const fake = await open(view({ adopted: true, drift: ['изменён «Телефон»'] }));
		await fireEvent.click(screen.getByRole('button', { name: /^Маскировка/ }));
		await settle();
		fake.gets['/servers/s-1'] = ADOPTED;
		await press('Взять из Keenetic');
		expect(button('Добавить клиента')).toBeTruthy();
		expect(screen.queryByText('Создать другие значения')).toBeNull();
	});

	it('у нового клиента нет сигнатуры', async () => {
		const { sent } = await open();
		await press('Добавить клиента');
		await fireEvent.input(screen.getByRole('textbox', { name: 'Название' }), { target: { value: 'Планшет' } });
		await press('Добавить');
		await vi.waitFor(() => expect(sent).toHaveLength(1));
		expect(sent[0][2]).toEqual({ name: 'Планшет', dns: [], allowedIps: [], remoteSubnets: [] });
	});
});

describe('изменения в Keenetic', () => {
	const drift = ['добавлен «Ноутбук»', 'порт 51900 → 51901'];

	it('пусто — плашки нет', async () => {
		await open();
		expect(screen.queryByText(/В Keenetic изменили/)).toBeNull();
	});

	it('«Взять из Keenetic» шлёт take и перечитывает сервер', async () => {
		const fake = await open({ ...ADOPTED, drift });
		expect(screen.getByText('В Keenetic изменили: добавлен «Ноутбук», порт 51900 → 51901')).toBeTruthy();
		fake.gets['/servers/s-1'] = ADOPTED;
		await press('Взять из Keenetic');
		expect(fake.sent).toEqual([['POST', '/servers/s-1/take', undefined]]);
		expect(screen.queryByText(/В Keenetic изменили/)).toBeNull();
	});

	it('«Применить заново» одна и при «Не совпадает», шлёт apply', async () => {
		const fake = await open({ ...ADOPTED, state: 'mismatch', drift });
		fake.replies['POST /servers/s-1/apply'] = [[200, { dropped: [], left: [] }]];
		await press('Применить заново');
		expect(fake.sent).toEqual([['POST', '/servers/s-1/apply', undefined]]);
		expect(screen.queryByText('Роутер не принял последнюю правку')).toBeNull();
	});

	it('отказ «взять» — в плашке', async () => {
		const fake = await open({ ...ADOPTED, drift });
		fake.replies['POST /servers/s-1/take'] = [[409, { code: 'awgserver.not_adopted', message: 'сервер завела панель' }]];
		await press('Взять из Keenetic');
		expect(screen.getByRole('alert').textContent).toContain('сервер завела панель');
	});
});

describe('«Вернуть Keenetic»', () => {
	it('только у принятого, который есть на роутере', async () => {
		await open(view());
		await settings();
		expect(button('Удалить сервер')).toBeTruthy();
		expect(button('Вернуть Keenetic')).toBeNull();
		cleanup();
		await open({ ...ADOPTED, state: 'missing' });
		await settings();
		expect(button('Вернуть Keenetic')).toBeNull();
	});

	it('после подтверждения шлёт release и уходит к списку', async () => {
		const { sent } = await open();
		await settings();
		await press('Вернуть Keenetic');
		const window = screen.getByRole('dialog');
		for (const text of ['останется на роутере', 'Доступ в домашнюю сеть, открытый здесь, закроется', 'здесь сотрутся'])
			expect(window.textContent).toContain(text);
		expect(sent).toEqual([]);
		await press('Вернуть', window);
		expect(sent).toEqual([['POST', '/servers/s-1/release', undefined]]);
		expect(goto).toHaveBeenCalledWith('/servers/wireguard');
	});

	it('отказ — уведомление, страница остаётся', async () => {
		const { replies } = await open();
		replies['POST /servers/s-1/release'] = [[409, { code: 'awgserver.not_adopted', message: 'сервер завела панель' }]];
		await settings();
		await press('Вернуть Keenetic');
		await press('Вернуть', screen.getByRole('dialog'));
		expect(notifyActionFailure).toHaveBeenCalledWith('Не удалось вернуть сервер', expect.any(Error));
		// `goto` зовут и закладки (адрес страницы): проверяется только уход к списку.
		expect(goto).not.toHaveBeenCalledWith('/servers/wireguard');
		expect(screen.queryByRole('dialog')).toBeNull();
	});
});
