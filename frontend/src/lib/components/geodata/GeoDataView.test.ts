import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { locale } from '$lib/i18n';
import type { GeoFileEntry } from '$lib/types';

// Всё, чего нет в списке, отвечает отказом: загрузку маршрута скачивания вид переживает сам.
const api = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return new Proxy(fns, { get: (t, k: string) => (t[k] ??= vi.fn().mockRejectedValue(new Error('not mocked'))) });
});
vi.mock('$lib/api/client', () => ({ api }));

import GeoDataView from './GeoDataView.svelte';

afterEach(() => {
	cleanup();
	locale.set('ru');
});

describe('GeoDataView', () => {
	it('файл не удалился: имя файла и причина, текст следует за языком', async () => {
		api.deleteGeoFile.mockRejectedValue(new TypeError('Failed to fetch'));
		const file = { path: '/opt/etc/geo/geoip.dat', type: 'geoip', size: 1024, tagCount: 3, updated: '2026-12-22T10:00:00Z' } as GeoFileEntry;
		const onrefresh = vi.fn();
		render(GeoDataView, { props: { files: [file], onrefresh } });
		await fireEvent.click(screen.getByRole('button', { name: 'Удалить' }));
		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Удалить' }));

		expect(await screen.findByText(/^Не удалось удалить «geoip\.dat»: панель не отвечает/)).toBeTruthy();
		expect(onrefresh).not.toHaveBeenCalled();
		// Окно не заслоняет причину.
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		locale.set('en');
		flushSync();
		expect(screen.getByText(/geoip\.dat.*not responding|not responding.*geoip\.dat/i)).toBeTruthy();
	});
});
