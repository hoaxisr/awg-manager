import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { DownloadOutbound, Settings } from '$lib/types';
import DownloadSettings from './DownloadSettings.svelte';
import { m } from '$lib/i18n';

// jsdom без ResizeObserver; Dropdown следит им за размером панели.
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
afterEach(cleanup);

// F997: туннели ядра (kind iface) видны в «Служебных загрузках» своей группой,
// подпись без суффикса вида.
describe('DownloadSettings', () => {
	it('показывает туннели ядра', async () => {
		const outbounds: DownloadOutbound[] = [
			{ tag: 'direct', kind: 'direct', label: 'Direct (WAN)', detail: '', available: true },
			{ tag: 'tunvless0', kind: 'iface', label: 'AWGM Route · tunvless0', detail: 'tunvless0', available: true },
		];
		render(DownloadSettings, {
			props: {
				settings: { download: { routeTag: 'direct' } } as Settings,
				saving: false,
				outbounds,
				loading: false,
				error: '',
				onRefresh: () => {},
				onSelectRoute: () => {},
			},
		});
		await fireEvent.click(screen.getByRole('button', { name: /Direct/ }));
		expect(screen.getByRole('option', { name: 'AWGM Route · tunvless0' })).toBeInTheDocument();
		expect(screen.getByText(m.settings_download_group_iface())).toBeInTheDocument();
	});

	it('маршрут не сохранился — на экране прежний, выбрать его можно снова', async () => {
		const onSelectRoute = vi.fn();
		render(DownloadSettings, {
			props: {
				settings: { download: { routeTag: 'direct' } } as Settings,
				saving: false,
				outbounds: [
					{ tag: 'direct', kind: 'direct', label: 'Direct (WAN)', detail: '', available: true },
					{ tag: 'awg1', kind: 'awg', label: 'NL', detail: '', available: true },
				] satisfies DownloadOutbound[],
				loading: false,
				error: '',
				onRefresh: () => {},
				onSelectRoute,
			},
		});
		for (const attempt of [1, 2]) {
			await fireEvent.click(screen.getByRole('button', { name: /Direct/ }));
			await fireEvent.click(screen.getByRole('option', { name: 'NL (AWG)' }));
			expect(onSelectRoute).toHaveBeenCalledTimes(attempt);
			expect(screen.getByRole('button', { name: /Direct/ })).toBeInTheDocument();
		}
	});
});
