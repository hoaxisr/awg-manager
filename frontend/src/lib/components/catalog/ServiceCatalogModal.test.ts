import { describe, expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';

vi.mock('$lib/stores/presets', async () => {
	const { writable } = await import('svelte/store');
	return { presetCatalog: writable([]), presetCatalogLoaded: writable(true), loadPresetCatalog: vi.fn(async () => {}) };
});
// Подпись о маршруте загрузки — маркер вместо настоящей (та ходит за списком выходов).
vi.mock('$lib/components/downloads/DownloadRouteNote.svelte', () => ({
	default: (anchor: Comment) => {
		const el = document.createElement('div');
		el.dataset.testid = 'download-route-note';
		anchor.before(el);
	},
}));

import ServiceCatalogModal from './ServiceCatalogModal.svelte';

const props = { open: true, footer: 'tunnel' as const, tunnelOptions: [{ value: 'x', label: 'X' }], onclose: () => {} };

describe('ServiceCatalogModal: подпись о маршруте загрузки', () => {
	it('есть по умолчанию', () => {
		render(ServiceCatalogModal, { props });
		expect(document.querySelector('[data-testid="download-route-note"]')).not.toBeNull();
	});

	it('hideDownloadRouteNote её убирает', () => {
		render(ServiceCatalogModal, { props: { ...props, hideDownloadRouteNote: true } });
		expect(document.querySelector('[data-testid="download-route-note"]')).toBeNull();
	});
});
