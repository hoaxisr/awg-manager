import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import type { SingboxRouterDNSRewrite } from '$lib/types';

const h = vi.hoisted(() => ({ api: { singboxRouterDeleteDNSRewrite: vi.fn() }, error: vi.fn(), success: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error, success: h.success, info: vi.fn() } }));

import DNSRewritesList from './DNSRewritesList.svelte';

// Что бывает, когда после правки список не перечитался, — в sb-router/ExpertPanel.test.ts.
const rewrites = [{ pattern: 'nas.lan', ips: ['10.0.0.2'] }] as SingboxRouterDNSRewrite[];

async function remove() {
	render(DNSRewritesList, { props: { rewrites, editRows: (change) => change() } });
	await fireEvent.click(screen.getByRole('button', { name: 'Удалить DNS-перезапись nas.lan' }));
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Удалить' }));
}

beforeEach(() => vi.resetAllMocks());

describe('DNSRewritesList: удаление', () => {
	it('отказ — названа перезапись, вопрос остался', async () => {
		h.api.singboxRouterDeleteDNSRewrite.mockRejectedValue(new Error('Конфиг занят'));
		await remove();
		await waitFor(() => expect(h.error).toHaveBeenCalledOnce());
		expect(h.error.mock.calls[0][0]).toBe('Не удалось удалить «nas.lan»: Конфиг занят');
		expect(h.success).not.toHaveBeenCalled();
		expect(screen.queryByRole('dialog')).not.toBeNull();
	});

	it('удалено — сказано что, вопрос закрыт', async () => {
		h.api.singboxRouterDeleteDNSRewrite.mockResolvedValue(undefined);
		await remove();
		await waitFor(() => expect(h.success).toHaveBeenCalledWith('Перезапись «nas.lan» удалена'));
		expect(h.api.singboxRouterDeleteDNSRewrite).toHaveBeenCalledExactlyOnceWith(0);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});
});
