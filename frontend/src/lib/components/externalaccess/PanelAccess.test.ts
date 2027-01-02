import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import type { Publications } from '$lib/api/externalAccess';

const api = vi.hoisted(() => ({ openPanel: vi.fn(), removePublication: vi.fn(), listPublications: vi.fn(), applyPublications: vi.fn() }));
vi.mock('$lib/api/externalAccess', () => api);

import { Loaded } from '$lib/utils/loaded.svelte';
import { NameRetry } from './nameRetry.svelte';
import PanelAccess from './PanelAccess.svelte';

const reload = vi.fn(async () => {});
const names = (over: Partial<Publications> = {}): Publications => ({
	keendns: { configured: true, name: 'example.keenetic.pro' },
	items: [],
	foreign: [],
	...over,
});
const own = (over: Partial<NonNullable<Publications['panel']>> = {}) =>
	names({ panel: { name: 'awgm', fqdn: 'awgm.example.keenetic.pro', state: 'applied', ...over } });
const show = (n: Publications) =>
	render(PanelAccess, { props: { names: n, addresses: ['192.168.1.1:2222'], component: (c: string) => `«${c}»`, retry: new NameRetry(new Loaded(api.listPublications)), reload } });

const settled = () => new Promise((r) => setTimeout(r));
const dialog = () => within(screen.getByRole('dialog'));
const field = () => dialog().getByRole<HTMLInputElement>('textbox', { name: 'Домен' });
const submit = () => dialog().getByRole<HTMLButtonElement>('button', { name: 'Открыть доступ' });
const cells = () => screen.getAllByRole('cell').map((c) => c.textContent?.replace(/\s+/g, ' ').trim());

afterEach(() => {
	Object.values(api).forEach((fn) => fn.mockReset());
	reload.mockClear();
});

describe('открыть доступ', () => {
	it('offers a name, sends it once and rereads', async () => {
		show(names());
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		expect(field().value).toBe('awgm');
		expect(dialog().getByText('Адрес панели: https://awgm.example.keenetic.pro')).toBeTruthy();
		await fireEvent.input(field(), { target: { value: ' Home-1 ' } });
		expect(dialog().getByText('Адрес панели: https://home-1.example.keenetic.pro')).toBeTruthy();
		let done!: () => void;
		api.openPanel.mockReturnValue(new Promise<void>((r) => (done = r)));
		await fireEvent.click(submit());
		await fireEvent.click(submit());
		expect(api.openPanel.mock.calls).toEqual([['home-1']]);
		done();
		await settled();
		expect(reload).toHaveBeenCalledTimes(1);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('does not send a name DNS will not take', async () => {
		show(names());
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		for (const bad of ['', '-a', 'a-', 'a.b', 'дом', 'a_b']) {
			await fireEvent.input(field(), { target: { value: bad } });
			expect(submit().disabled, bad).toBe(true);
			expect(dialog().getByText('Латинские буквы, цифры и дефис; дефис не в начале и не в конце.')).toBeTruthy();
		}
		expect(api.openPanel).not.toHaveBeenCalled();
	});

	it.each([
		[new ApiError('conflict', 'занято', 409, { reason: 'foreign' }), 'Домен «awgm» уже занят на роутере. Введите другой.'],
		[new ApiError('conflict', 'занято', 409, { holder: 'vless' }), 'Домен «awgm» занят компонентом ««vless»». Введите другой.'],
		[new ApiError('invalid_body', 'недопустимо', 400), 'Этот домен занят прошивкой. Введите другой.'],
		[new ApiError('conflict', 'занято', 409, { reason: 'panel' }), 'Панель уже открыта на другом домене. Закройте окно: адрес появится на странице.'],
	])('a refusal of the name stays at the field until it is edited', async (error, text) => {
		show(names());
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		api.openPanel.mockRejectedValue(error);
		await fireEvent.click(submit());
		await settled();
		expect(dialog().getByText(text)).toBeTruthy();
		expect(dialog().queryByText(/Не выполнено/)).toBeNull();
		await fireEvent.input(field(), { target: { value: 'awgm2' } });
		expect(dialog().queryByText(text)).toBeNull();
	});

	it('Enter sends the name, but not a bad one', async () => {
		show(names());
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		const form = field().closest('form')!;
		await fireEvent.input(field(), { target: { value: '-a' } });
		await fireEvent.submit(form);
		expect(api.openPanel).not.toHaveBeenCalled();
		await fireEvent.input(field(), { target: { value: 'home' } });
		await fireEvent.submit(form);
		await settled();
		expect(api.openPanel.mock.calls).toEqual([['home']]);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('shows no half of an address when the router stops answering', async () => {
		const { rerender } = show(names());
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		await rerender({ names: names({ keendns: { configured: false }, error: { code: 'router', message: 'ndms: роутер не отвечает' } }) });
		expect(dialog().queryByText(/https:/)).toBeNull();
	});

	it('any other refusal is shown in the dialog', async () => {
		show(names());
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		api.openPanel.mockRejectedValue(new ApiError('internal', 'диск полон', 500));
		await fireEvent.click(submit());
		await settled();
		expect(dialog().getByRole('alert').textContent).toContain('Не выполнено: диск полон');
	});
});

describe('состояние', () => {
	it('open: link and disconnect', async () => {
		show(own());
		expect(cells()).toEqual(['awgm.example.keenetic.pro', 'Работает', 'Отключить']);
		expect(screen.getByRole('link').getAttribute('href')).toBe('https://awgm.example.keenetic.pro');
		expect(screen.queryByRole('button', { name: 'Открыть доступ' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Отключить' }));
		expect(dialog().getByText('Отключить awgm.example.keenetic.pro?')).toBeTruthy();
		expect(dialog().queryByText('Вы открыли панель по этому адресу')).toBeNull();
		const confirm = dialog().getByRole('button', { name: 'Отключить' });
		expect(confirm.className).toContain('danger');
		await fireEvent.click(confirm);
		await settled();
		expect(api.removePublication.mock.calls).toEqual([['awgm']]);
		expect(reload).toHaveBeenCalledTimes(1);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('the question goes away with the name and does not come back by itself', async () => {
		const { rerender } = show(own());
		await fireEvent.click(screen.getByRole('button', { name: 'Отключить' }));
		await rerender({ names: names() });
		await rerender({ names: own() });
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('a late answer to disconnecting does not close the other question', async () => {
		let done!: () => void;
		api.removePublication.mockReturnValue(new Promise<void>((r) => (done = r)));
		const { rerender } = show(own());
		await fireEvent.click(screen.getByRole('button', { name: 'Отключить' }));
		await fireEvent.click(dialog().getByRole('button', { name: 'Отключить' }));
		await rerender({ names: names() });
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть доступ' }));
		done();
		await settled();
		expect(reload).toHaveBeenCalledTimes(1);
		expect(field()).toBeTruthy();
	});

	it('warns when disconnecting the address of this page', async () => {
		show(own({ fqdn: location.hostname.toUpperCase() }));
		await fireEvent.click(screen.getByRole('button', { name: 'Отключить' }));
		expect(dialog().getByText('Вы открыли панель по этому адресу')).toBeTruthy();
	});

	it('not working: says why', () => {
		show(own({ state: 'not_applied', reason: { code: 'foreign', message: 'домен занят записью роутера' } }));
		expect(cells()[1]).toBe('Не работает Домен «awgm» уже занят на роутере. Отключите доступ и откройте его с другим доменом.');
	});

	it('without a KeenDNS name there is nothing to open, but an open name can be removed', () => {
		const none = { configured: false };
		const { unmount } = show(names({ keendns: none, foreign: [{ name: 'panel', upstream: 'http://192.168.1.1:2222', public: true }] }));
		expect(screen.getByText('У роутера нет домена KeenDNS')).toBeTruthy();
		expect(screen.queryByRole('button')).toBeNull();
		expect(screen.queryByRole('link')).toBeNull();
		unmount();
		show({ ...own({ fqdn: undefined, state: 'not_applied', reason: { code: 'no_keendns', message: 'KeenDNS не настроен' } }), keendns: none });
		expect(cells()).toEqual(['awgm', 'Не работает', 'Повторить Отключить']);
		expect(screen.queryByRole('link')).toBeNull();
	});

	it('a router record that opens only at home is not access: still offers to open', () => {
		const record = { name: 'panel', upstream: 'http://192.168.1.1:2222', public: true };
		const { unmount } = show(names({ foreign: [record] }));
		expect(screen.getByText(/^Панель уже открывается из интернета/)).toBeTruthy();
		expect(screen.queryByRole('button')).toBeNull();
		unmount();
		show(names({ foreign: [{ ...record, public: false }] }));
		expect(screen.queryByText(/^Панель уже открывается/)).toBeNull();
		expect(screen.getByRole('button', { name: 'Открыть доступ' })).toBeTruthy();
	});

	it('an unread router does not offer to open', () => {
		const { container } = show(names({ keendns: { configured: false }, error: { code: 'router', message: 'ndms: роутер не отвечает' } }));
		expect(container.textContent?.trim()).toBe('');
	});
});
