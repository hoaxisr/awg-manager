import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const goto = vi.hoisted(() => vi.fn());
vi.mock('$app/navigation', () => ({ goto }));

import { confirmHref } from '$lib/utils/panelAddress';
import Page from './+page.svelte';

const fetched = vi.fn<(url: string, init?: RequestInit) => Promise<Response>>();
const TOKEN = 'ab'.repeat(32);

const at = (link: Partial<{ token: string; until: number; prev: string }> = {}) =>
	history.replaceState(
		null,
		'',
		confirmHref('', { token: TOKEN, until: Date.now() + 47_000, prev: '192.168.1.1:2222', ...link }),
	);
const keep = () => screen.getByRole('button', { name: 'Оставить новый адрес' });
const noKeep = () => screen.queryByRole('button', { name: 'Оставить новый адрес' });
/** Ссылка-кнопка: общий Button с `href`. */
const openLink = () => screen.queryByRole('button', { name: 'Открыть панель' });
const refuse = (status: number, reason: string) =>
	new Response(JSON.stringify({ code: 'forbidden', message: 'm', details: { reason } }), { status });

beforeEach(() => {
	vi.stubGlobal('fetch', fetched);
	fetched.mockReset().mockResolvedValue(new Response(null, { status: 204 }));
	goto.mockReset();
	at();
});
afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('подтверждение адреса', () => {
	it('токен уходит из адресной строки и идёт только в теле, один запрос на двойной щелчок', async () => {
		render(Page);
		expect(location.hash).toBe('');
		expect(fetched).not.toHaveBeenCalled();
		const button = keep();
		button.click();
		button.click();
		await waitFor(() => expect(goto).toHaveBeenCalledExactlyOnceWith('/', { replaceState: true }));
		expect(fetched).toHaveBeenCalledTimes(1);
		const [url, init] = fetched.mock.calls[0];
		expect([url, init?.method, init?.body]).toEqual(['/api/listen/confirm', 'POST', JSON.stringify({ token: TOKEN })]);
	});

	it('отсчёт тикает, по нулю — «Вернулся прежний адрес» со ссылкой на него', async () => {
		vi.useFakeTimers();
		at();
		render(Page);
		expect(screen.getByText('0:47')).toBeTruthy();
		await vi.advanceTimersByTimeAsync(1000);
		expect(screen.getByText('0:46')).toBeTruthy();
		await vi.advanceTimersByTimeAsync(46_000);
		expect(screen.getByRole('heading').textContent).toBe('Вернулся прежний адрес');
		expect(openLink()!.getAttribute('href')).toBe('http://192.168.1.1:2222/');
		expect(noKeep()).toBeNull();
	});

	it('403 — прежний адрес вернулся, кнопки нет', async () => {
		fetched.mockResolvedValue(refuse(403, 'confirm'));
		render(Page);
		await fireEvent.click(keep());
		await waitFor(() => expect(screen.getByRole('heading').textContent).toBe('Вернулся прежний адрес'));
		expect(noKeep()).toBeNull();
		expect(goto).not.toHaveBeenCalled();
	});

	it('другой отказ — причина словами, кнопка остаётся', async () => {
		fetched.mockResolvedValue(refuse(500, 'store'));
		render(Page);
		await fireEvent.click(keep());
		expect((await screen.findByRole('alert')).textContent).toBe('Не удалось записать настройки на накопитель.');
		expect(keep()).toBeTruthy();
	});

	it.each([
		'evil.example:80',
		'8.8.8.8:2222',
		'010.0.0.1:2222',
		'172.32.0.1:2222',
		'100.128.0.1:2222',
		'192.168.1.1:2222@evil.example',
		'192.168.1.1:2222/x',
		'192.168.1.1:65536',
		'192.168.256.1:80',
		'192.168.1.1',
	])('чужой прежний адрес %s не показан и не открывается', (prev) => {
		at({ prev });
		render(Page);
		expect(document.body.textContent).not.toContain(prev);
		expect(screen.queryByText('Прежний')).toBeNull();
		document.body.innerHTML = '';
		at({ prev, until: Date.now() - 1 });
		render(Page);
		expect(openLink()).toBeNull();
		expect(document.body.textContent).not.toContain(prev);
	});

	it.each(['10.0.0.1:80', '172.16.0.1:2222', '172.31.255.1:2222', '100.64.0.1:2222'])('частный %s — показан', (prev) => {
		at({ prev });
		render(Page);
		expect(screen.getByText(prev)).toBeTruthy();
	});

	it('без токена подтверждать нечего', () => {
		history.replaceState(null, '', '/listen/confirm');
		render(Page);
		expect(screen.getByRole('heading').textContent).toBe('Ссылка не действует');
		expect(noKeep()).toBeNull();
	});
});
