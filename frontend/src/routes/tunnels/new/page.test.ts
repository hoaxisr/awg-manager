import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		page: writable({ url: new URL('http://router/tunnels/new?tab=paste') }),
		goto: vi.fn(),
		create: vi.fn(),
		system: vi.fn(),
		refetch: vi.fn(),
		toast: { success: vi.fn(), error: vi.fn() },
	};
});
vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/api/tunnels', async (original) => ({
	...(await original<typeof import('$lib/api/tunnels')>()),
	create: h.create,
	system: h.system,
}));
vi.mock('$lib/stores/tunnels', () => ({ tunnels: { refetch: h.refetch } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: h.toast }));
vi.mock('$lib/utils/vpnlink', () => ({
	isVpnLink: (s: string) => s.startsWith('vpn://'),
	vpnLinkUnsupportedPortalReason: (s: string) => (s === 'vpn://premium' ? 'Ключ Premium не принимается' : null),
	classifyVpnLink: () => 'regular',
	decodeVpnLink: () => ({ config: '[Interface]\nfrom = link', name: 'Нидерланды' }),
}));

import { handOver } from '$lib/utils/confFile';
import Page from './+page.svelte';

const CONF = '[Interface]\nPrivateKey = k';
const system = (nativewg: boolean, kernel: boolean) => ({ backends: { nativewg, kernel: { available: kernel } } });

const open = (query = '?tab=paste') => {
	h.page.set({ url: new URL('http://router/tunnels/new' + query) });
	return render(Page);
};
const conf = (c: HTMLElement, value = CONF) => fireEvent.input(c.querySelector('textarea')!, { target: { value } });
const addButton = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Добавить' });
const submit = (c: HTMLElement) => fireEvent.submit(c.querySelector('form')!);
const sent = () => h.create.mock.calls[0][0];

beforeEach(() => {
	vi.resetAllMocks();
	h.system.mockResolvedValue(system(true, true));
	h.create.mockResolvedValue({ id: 't-new' });
	h.refetch.mockResolvedValue(undefined);
});

describe('новый туннель', () => {
	it('new_posts_conf_once: два «Добавить» — один POST с conf, туннель включён, потом его карточка', async () => {
		const { container } = open();
		await conf(container);
		await fireEvent.input(screen.getByLabelText('Название туннеля'), { target: { value: ' Дом ' } });
		await submit(container);
		await submit(container);
		await waitFor(() => expect(h.goto).toHaveBeenCalledWith('/tunnels/t-new'));
		expect(h.create).toHaveBeenCalledOnce();
		expect(sent()).toEqual({ name: 'Дом', enabled: true, backend: 'nativewg', defaultRoute: false, wan: 'auto', conf: CONF });
		expect(h.refetch).toHaveBeenCalled();
	});

	it('new_backend_from_system: средствами Keenetic нельзя — модуль ядра с маршрутом по умолчанию', async () => {
		h.system.mockResolvedValue(system(false, true));
		const { container } = open();
		await conf(container);
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent()).toMatchObject({ backend: 'kernel', defaultRoute: true, name: 'Импортированный туннель' });
		expect(screen.getByText(/«Средствами Keenetic» — недоступно/)).toBeTruthy();
		expect(screen.queryByText('Как поднимать туннель')).toBeNull();
	});

	it('сведения о системе ещё идут — «Добавить» их ждёт', async () => {
		let answer!: (v: unknown) => void;
		h.system.mockReturnValue(new Promise((r) => (answer = r)));
		const { container } = open();
		await conf(container);
		await submit(container);
		expect(h.create).not.toHaveBeenCalled();
		answer(system(false, true));
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent().backend).toBe('kernel');
	});

	it('сведения не пришли — nativewg, выбора нет', async () => {
		h.system.mockRejectedValue(new TypeError('нет'));
		const { container } = open();
		await conf(container);
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent().backend).toBe('nativewg');
		expect(screen.queryByText('Как поднимать туннель')).toBeNull();
	});

	it('доступны оба — выбранный руками вид и уходит', async () => {
		const { container } = open();
		await conf(container);
		await waitFor(() => expect(screen.getByText('Как поднимать туннель')).toBeTruthy());
		expect(screen.getByText(/^Перевести такой туннель на модуль ядра потом нельзя/)).toBeTruthy();
		await fireEvent.click(screen.getByLabelText('Как поднимать туннель'));
		await fireEvent.click(screen.getByRole('option', { name: /Через модуль ядра/ }));
		expect(screen.getByText(/^Потом туннель можно перевести на средства Keenetic/)).toBeTruthy();
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent().backend).toBe('kernel');
	});

	it('добавить нечем — причины видны, POST нет', async () => {
		h.system.mockResolvedValue(system(false, false));
		const { container } = open();
		await conf(container);
		await waitFor(() => expect(addButton().disabled).toBe(true));
		expect(screen.getByText(/«Через модуль ядра» — недоступно/)).toBeTruthy();
		await submit(container);
		await new Promise((r) => setTimeout(r, 0));
		expect(h.create).not.toHaveBeenCalled();
	});

	it.each([
		['на странице', false],
		['уже ушли', true],
	])('связь прервалась во время POST (%s) — исход неизвестен, так и сказано', async (_, leave) => {
		let fail!: (e: unknown) => void;
		h.create.mockReturnValue(new Promise((_, no) => (fail = no)));
		const { container, unmount } = open();
		await conf(container);
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		if (leave) unmount();
		fail(new TypeError('Failed to fetch'));
		const said = 'Связь прервалась: туннель мог добавиться. Проверьте список туннелей.';
		if (leave) await waitFor(() => expect(h.toast.error.mock.calls[0]?.[0]).toBe(said));
		else expect((await screen.findByRole('alert')).textContent).toBe(said);
	});

	it('new_error_names_field: отказ ядра — его текстом у формы, введённое на месте', async () => {
		h.create.mockRejectedValue(new ApiError('invalid_body', 'conf: нет PublicKey в [Peer]', 400));
		const { container } = open();
		await conf(container);
		await submit(container);
		expect((await screen.findByRole('alert')).textContent).toBe('conf: нет PublicKey в [Peer]');
		expect(container.querySelector('textarea')!.value).toBe(CONF);
		expect(h.goto).not.toHaveBeenCalled();
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalledTimes(2));
	});

	it('ушли со страницы, пока шёл запрос, — обратно не тащим', async () => {
		let done!: (v: unknown) => void;
		h.create.mockReturnValue(new Promise((r) => (done = r)));
		const { container, unmount } = open();
		await conf(container);
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		unmount();
		done({ id: 't-new' });
		await new Promise((r) => setTimeout(r, 0));
		expect(h.goto).not.toHaveBeenCalled();
	});

	it('vpn:// во вставленном тексте разбирается, имя — из ссылки', async () => {
		const { container } = open();
		await conf(container, 'vpn://abc');
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent()).toMatchObject({ name: 'Нидерланды', conf: '[Interface]\nfrom = link' });
	});

	it('ключ Premium — отказ у формы, POST нет', async () => {
		const { container } = open();
		await conf(container, 'vpn://premium');
		await submit(container);
		expect((await screen.findByRole('alert')).textContent).toBe('Ключ Premium не принимается');
		expect(h.create).not.toHaveBeenCalled();
	});

	it('вкладка «Вставить ссылку»: конфиг из ссылки уходит сразу после ввода', async () => {
		const { container } = open('?tab=link');
		await fireEvent.input(screen.getByLabelText('Ссылка или команда установки'), { target: { value: 'vpn://abc' } });
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent().conf).toBe('[Interface]\nfrom = link');
	});

	it('тело больше предела ядра не шлётся', async () => {
		const { container } = open();
		await conf(container, '#' + 'x'.repeat(2 * 1024 * 1024));
		await submit(container);
		expect((await screen.findByRole('alert')).textContent).toContain('слишком большая');
		expect(h.create).not.toHaveBeenCalled();
	});

	it('файл больше предела не читается', async () => {
		const { container } = open('');
		const file = new File(['x'], 'big.conf');
		Object.defineProperty(file, 'size', { value: 2 * 1024 * 1024 + 1 });
		await fireEvent.change(container.querySelector('input[type=file]')!, { target: { files: [file] } });
		expect(h.toast.error).toHaveBeenCalledWith('Конфигурация слишком большая: роутер принимает не больше 2 МБ.');
		expect(addButton().disabled).toBe(true);
	});

	it('имя длиннее 256 байт — ошибка у поля, POST нет', async () => {
		const { container } = open();
		await conf(container);
		await fireEvent.input(screen.getByLabelText('Название туннеля'), { target: { value: 'я'.repeat(129) } });
		expect(screen.getByLabelText('Название туннеля').getAttribute('aria-invalid')).toBe('true');
		await submit(container);
		await new Promise((r) => setTimeout(r, 0));
		expect(h.create).not.toHaveBeenCalled();
	});

	it('переключение вкладок форму не отправляет', async () => {
		const { container } = open('');
		for (const name of ['Вставить текст', 'Вставить ссылку', 'Файл']) {
			await fireEvent.click(screen.getByRole('button', { name }));
		}
		expect(screen.queryByRole('alert')).toBeNull();
		expect(container.querySelector('input[type=file]')).not.toBeNull();
		expect(h.create).not.toHaveBeenCalled();
	});

	it('старый адрес ?tab=phobos открывает «файл»', () => {
		const { container } = open('?tab=phobos');
		expect(container.querySelector('input[type=file]')).not.toBeNull();
		expect(screen.queryByText('Phobos')).toBeNull();
	});

	it('файл, брошенный на список, уже на месте; второй раз страница пустая', async () => {
		handOver({ name: 'home', content: CONF });
		const { container, unmount } = open('');
		expect(screen.getByLabelText<HTMLInputElement>('Название туннеля').value).toBe('home');
		await submit(container);
		await waitFor(() => expect(h.create).toHaveBeenCalled());
		expect(sent()).toMatchObject({ name: 'home', conf: CONF });
		unmount();
		open('');
		expect(screen.getByLabelText<HTMLInputElement>('Название туннеля').value).toBe('');
	});
});
