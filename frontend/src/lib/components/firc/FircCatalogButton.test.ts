import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { CatalogPreset } from '$lib/types';

const { fetcher, modalProps, notifications } = vi.hoisted(() => {
	const fetcher = Object.assign(vi.fn(), { get: vi.fn() });
	return {
		fetcher,
		modalProps: [] as Record<string, unknown>[],
		notifications: { success: vi.fn(), error: vi.fn() },
	};
});
vi.mock('$lib/firc-ui/utils/fetcher', () => ({ fetcher }));
vi.mock('$lib/firc-ui/data/interfaces.svelte', () => ({
	interfaces: { list: [{ id: 'opkgtun0', name: 'AWG', role: 'tunnel' }, { id: 'blackhole' }] },
	fetchInterfaces: vi.fn(async () => {}),
}));
vi.mock('$lib/stores/notifications', () => ({ notifications }));
vi.mock('$lib/stores/presets', async () => {
	const { writable } = await import('svelte/store');
	return { presetCatalog: writable([]), loadPresetCatalog: vi.fn(async () => {}) };
});
// Окно каталога — заглушка: тест берёт его props и сам зовёт oncreate.
vi.mock('$lib/components/catalog', () => ({
	ServiceCatalogModal: (_anchor: unknown, props: Record<string, unknown>) => {
		modalProps.push(props);
	},
}));

import FircCatalogButton from './FircCatalogButton.svelte';
import { m } from '$lib/i18n';

const preset = (id: string): CatalogPreset => ({
	id,
	name: id,
	iconSlug: '',
	category: 'media',
	origin: 'builtin',
	engines: { dns: { domains: [`${id}.com`] } },
});

beforeEach(() => {
	vi.clearAllMocks();
	modalProps.length = 0;
	fetcher.get.mockResolvedValue({ groups: [{ name: 'Old' }] });
});

describe('FircCatalogButton', () => {
	it('ошибка на одном сервисе не останавливает остальные', async () => {
		fetcher.mockRejectedValueOnce(new Error('400 bad')).mockResolvedValueOnce({});
		render(FircCatalogButton);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_catalog_button() }));
		await waitFor(() => expect(modalProps.at(-1)?.open).toBe(true));

		const props = modalProps.at(-1)!;
		expect(props.existingNames).toEqual(['Old']);
		expect(props.tunnelOptions).toEqual([{ value: 'opkgtun0', label: 'AWG' }]);

		await (props.oncreate as (p: CatalogPreset[], iface: string) => Promise<void>)([preset('a'), preset('b')], 'opkgtun0');

		const posts = fetcher.mock.calls.filter(([url]) => url === '/groups?save=true');
		expect(posts).toHaveLength(2);
		expect(JSON.parse(posts[1][1].body)).toMatchObject({ name: 'b', interface: 'opkgtun0' });
		expect(notifications.error).toHaveBeenCalledTimes(1);
		expect(notifications.error).toHaveBeenCalledWith(m.firc_catalog_failed({ name: 'a', error: 'роутер вернул ошибку' }), { details: '400 bad' });
		expect(notifications.success).toHaveBeenCalledTimes(1);
	});
});
