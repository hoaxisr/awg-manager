import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import type { SingboxRouterDNSRewrite } from '$lib/types';

const h = vi.hoisted(() => ({ api: { singboxRouterDeleteDNSRewrite: vi.fn(), singboxRouterAddDNSRewrite: vi.fn() }, error: vi.fn(), success: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error, success: h.success, info: vi.fn() } }));

import DNSRewritesList from './DNSRewritesList.svelte';

// Что бывает, когда после правки список не перечитался, — в sb-router/ExpertPanel.test.ts.
const rewrites = [{ pattern: 'nas.lan', ips: ['10.0.0.2'] }] as SingboxRouterDNSRewrite[];

async function remove() {
	render(DNSRewritesList, { props: { rewrites, editRows: (change) => change(), reload: vi.fn() } });
	await fireEvent.click(screen.getByRole('button', { name: 'Удалить DNS-перезапись nas.lan' }));
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Удалить' }));
}

beforeEach(() => vi.resetAllMocks());

describe('DNSRewritesList: удаление', () => {
	it('отказ — названа перезапись, вопрос закрыт: номер строки мог смениться', async () => {
		h.api.singboxRouterDeleteDNSRewrite.mockRejectedValue(new Error('Конфиг занят'));
		await remove();
		await waitFor(() => expect(h.error).toHaveBeenCalledOnce());
		expect(h.error.mock.calls[0][0]).toBe('Не удалось удалить «nas.lan»: Конфиг занят');
		expect(h.success).not.toHaveBeenCalled();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('удалено — сказано что, вопрос закрыт', async () => {
		h.api.singboxRouterDeleteDNSRewrite.mockResolvedValue(undefined);
		await remove();
		await waitFor(() => expect(h.success).toHaveBeenCalledWith('Перезапись «nas.lan» удалена'));
		expect(h.api.singboxRouterDeleteDNSRewrite).toHaveBeenCalledExactlyOnceWith(0, rewrites[0]);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});
});

it('добавление номера строки не требует: по устаревшему списку проходит и перечитывает его', async () => {
	const editRows = vi.fn(async () => {
		throw new Error('список на экране устарел');
	});
	const reload = vi.fn();
	render(DNSRewritesList, { props: { rewrites, editRows, reload, addMode: true } });
	const dialog = within(screen.getByRole('dialog'));
	await fireEvent.input(dialog.getByLabelText('Шаблон домена', { exact: false }), { target: { value: 'tv.lan' } });
	await fireEvent.input(dialog.getByLabelText('IP-адреса (через запятую)'), { target: { value: '10.0.0.3' } });
	await fireEvent.click(dialog.getByRole('button', { name: 'Сохранить' }));
	await waitFor(() => expect(reload).toHaveBeenCalledOnce());
	expect(h.api.singboxRouterAddDNSRewrite).toHaveBeenCalledExactlyOnceWith({ pattern: 'tv.lan', ips: ['10.0.0.3'] });
	expect(editRows).not.toHaveBeenCalled();
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
});
