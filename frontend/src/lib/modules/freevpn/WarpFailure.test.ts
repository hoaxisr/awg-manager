import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { STATE_FAILED, STATE_UNKNOWN_CREATE, STATE_UNKNOWN_SWAP, parseState } from './fixtures.test-helper';
import { failure, type Failure } from './view';
import WarpFailure from './WarpFailure.svelte';

const of = (body: string) => failure(parseState(body).getWarp, '', true)!;
const failed = of(STATE_FAILED);
const upstream: Failure = { ...failed, stage: 'account', code: 'freevpn.upstream_error', text: m.m_freevpn_err_upstream_error(), fallback: null };

function show(f: Failure, over = {}) {
	const on = { onretry: vi.fn(), onfallback: vi.fn(), ondismiss: vi.fn() };
	const { container } = render(WarpFailure, {
		props: { failure: f, name: '', accountSaved: false, busy: false, dismissible: false, locale: 'ru', ...on, ...over },
	});
	return { ...on, text: container.textContent ?? '' };
}
const buttons = () => screen.queryAllByRole('button').map((b) => b.textContent?.trim() || b.getAttribute('aria-label'));

afterEach(cleanup);

describe('WarpFailure', () => {
	it('failure offers the fallback server with its city and delay', async () => {
		const { text, onfallback, onretry } = show(failed);
		expect(text).toContain('Подходящий сервер не нашёлся');
		expect(text).toContain('Отвечает только Москва, а этот сервер мы пропускаем.');
		await fireEvent.click(screen.getByRole('button', { name: 'Подключиться через Москву, 12 мс' }));
		expect(onfallback).toHaveBeenCalledTimes(1);
		expect(onretry).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить поиск' }));
		expect(onretry).toHaveBeenCalledTimes(1);
	});

	it('a server outside the city table is still offered', () => {
		const { text } = show({ ...failed, fallback: { ...failed.fallback!, colo: 'XXX' } });
		expect(text).toContain('Отвечает только XXX,');
		expect(buttons()).toEqual(['Повторить поиск', 'Подключиться через этот сервер, 12 мс']);
		cleanup();
		expect(show({ ...failed, fallback: { ...failed.fallback!, colo: '' } }).text).toContain('только 162.159.192.12:2408,');
	});

	it('failure without fallback shows the reason and no fallback link', () => {
		const { text } = show(upstream);
		expect(text).toContain('Получить WARP не удалось');
		expect(text).toContain(m.m_freevpn_err_upstream_error());
		expect(buttons()).toEqual(['Повторить']);
	});

	it('failure of a switch says the connection is kept', () => {
		const { text } = show({ ...failed, targetId: 't-1', fallback: null }, { accountSaved: true });
		expect(text).toContain('Другой сервер не нашёлся');
		expect(text).not.toContain('осталось на прежнем');
		expect(text).not.toContain(m.m_freevpn_fail_account_kept());
		cleanup();
		expect(show({ ...failed, targetId: 't-1' }, { name: 'WARP 2' }).text).toContain('Подключение «WARP 2» осталось на прежнем.');
		cleanup();
		expect(show({ ...upstream, targetId: 't-1' }).text).toContain('Сменить сервер не удалось');
		cleanup();
		expect(show(failed).text).not.toContain('осталось на прежнем');
	});

	it('a switch refused by the router names the connection only when it is known to be there', () => {
		const refused = { ...upstream, targetId: 't-1', code: 'freevpn.router_refused', text: '' };
		const known = show(refused, { name: 'WARP 2' }).text;
		expect(known).toMatch(/Роутер не принял смену сервера\s*Подключение «WARP 2» осталось на прежнем\./);
		cleanup();
		const unknown = show(refused).text;
		expect(unknown).toContain('Роутер не принял смену сервера');
		expect(unknown).not.toMatch(/осталось|удалили/);
	});

	it('a refused new connection keeps the words of the router under the details and does not push the repeat', () => {
		const refused = { ...upstream, stage: 'create' as const, code: 'freevpn.router_refused', text: '', reason: 'nativewg — только на…', final: true };
		const { text } = show(refused, { accountSaved: true });
		expect(text).toContain('Роутер не принял новое подключение');
		expect(text).not.toMatch(/Попробуйте|не удалось/);
		const details = document.querySelector('details')!;
		expect(details.open).toBe(false);
		expect(details.textContent).toContain('nativewg — только на…');
		expect(screen.getByRole('button', { name: 'Повторить' }).className).toContain('variant-secondary');
		cleanup();
		show(upstream);
		expect(document.querySelector('details')).toBeNull();
		expect(screen.getByRole('button', { name: 'Повторить' }).className).toContain('variant-primary');
	});

	it('a tunnel that is already on a new server is not said to be on the previous one', () => {
		const silent = { ...upstream, stage: 'create' as const, code: 'freevpn.not_connected', text: m.m_freevpn_err_not_connected(), written: 't-1' };
		const { text } = show(silent, { accountSaved: true });
		expect(text).toContain('Получить WARP не удалось');
		expect(text).toContain('Серверы нашлись, но туннель ни к одному не подключился. Попробуйте ещё раз.');
		expect(text).not.toContain(m.m_freevpn_fail_account_kept());
		expect(buttons()).toEqual(['Повторить']);
		cleanup();
		const swap = show({ ...silent, stage: 'swap', targetId: 't-1' }, { name: 'WARP 2' }).text;
		expect(swap).toContain('Сменить сервер не удалось');
		expect(swap).not.toContain('осталось на прежнем');
		cleanup();
		// Туннель создан, отвергнута смена его сервера.
		expect(show({ ...silent, code: 'freevpn.router_refused', text: '' }).text).not.toContain('Роутер не принял новое подключение');
	});

	it('bad saved data is not called safely kept', () => {
		const bad = { ...upstream, code: 'freevpn.invalid_input', text: m.m_freevpn_fail_saved_data(), reason: 'x' };
		const { text } = show(bad, { accountSaved: true });
		expect(text).toContain(m.m_freevpn_fail_saved_data());
		expect(text).not.toContain(m.m_freevpn_fail_account_kept());
	});

	it('failure says the account is kept only when it is', () => {
		expect(show(failed, { accountSaved: true }).text).toContain('Аккаунт и маскировка сохранены.');
		cleanup();
		expect(show(failed).text).not.toContain('сохранены');
	});

	it('an unknown outcome is not called a refusal and offers no repeat', () => {
		for (const [body, reason] of [
			[STATE_UNKNOWN_CREATE, m.m_freevpn_unknown_create()],
			[STATE_UNKNOWN_SWAP, m.m_freevpn_unknown_swap()],
		]) {
			const { text } = show(of(body), { accountSaved: true, dismissible: true });
			expect(text).toContain('Результат неизвестен');
			expect(text).toContain(reason);
			expect(text).not.toMatch(/не удалось|не нашёлся|осталось|сохранены/);
			expect(buttons()).toEqual([m.common_close()]);
			cleanup();
		}
	});

	it('can be closed only when there is something under it', async () => {
		show(failed);
		expect(buttons()).not.toContain(m.common_close());
		cleanup();
		const { ondismiss } = show(failed, { dismissible: true });
		await fireEvent.click(screen.getByRole('button', { name: m.common_close() }));
		expect(ondismiss).toHaveBeenCalledTimes(1);
	});

	it('nothing can be started while a request is in flight', () => {
		show(failed, { busy: true });
		expect(screen.getAllByRole<HTMLButtonElement>('button').map((b) => b.disabled)).toEqual([true, true]);
	});
});
