import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import type { SingboxRouterDNSRewrite } from '$lib/types';

const h = vi.hoisted(() => ({ api: { singboxRouterDeleteDNSRewrite: vi.fn() }, error: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error, info: vi.fn() } }));

import DNSRewritesList from './DNSRewritesList.svelte';

const rewrites = [{ pattern: 'nas.lan', ips: ['10.0.0.2'] }] as SingboxRouterDNSRewrite[];

async function remove(onChange: () => Promise<void>) {
	render(DNSRewritesList, { props: { rewrites, onChange } });
	await fireEvent.click(screen.getByRole('button', { name: 'Удалить DNS-перезапись nas.lan' }));
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Удалить' }));
	await waitFor(() => expect(h.error).toHaveBeenCalledOnce());
	return h.error.mock.calls[0][0] as string;
}

beforeEach(() => vi.resetAllMocks());

describe('DNSRewritesList: удаление', () => {
	it('отказ — названа перезапись, список не перечитан, вопрос остался', async () => {
		h.api.singboxRouterDeleteDNSRewrite.mockRejectedValue(new Error('Конфиг занят'));
		const onChange = vi.fn(async () => {});
		expect(await remove(onChange)).toBe('Не удалось удалить «nas.lan»: Конфиг занят');
		expect(onChange).not.toHaveBeenCalled();
		expect(screen.queryByRole('dialog')).not.toBeNull();
	});

	it('удалено, а список не перечитался — это не отказ удаления', async () => {
		h.api.singboxRouterDeleteDNSRewrite.mockResolvedValue(undefined);
		expect(await remove(() => Promise.reject(new TypeError('Failed to fetch')))).toBe(
			'Перезапись удалена, но список не обновился: панель не отвечает',
		);
	});
});
