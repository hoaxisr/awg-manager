import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import type { SingboxRouterIssue, SingboxRouterStatus } from '$lib/types';

vi.mock('$lib/api/client', () => ({
	api: new Proxy({}, { get: () => vi.fn().mockResolvedValue([]) }),
}));

import OverviewTab from './OverviewTab.svelte';

function show(issues: SingboxRouterIssue[]) {
	render(OverviewTab, {
		engineState: 'stopped',
		engineOn: false,
		wanAutoDetect: true,
		snifferEnabled: true,
		settings: null,
		status: { issues } as SingboxRouterStatus,
		toggleBusy: false,
		onToggleEngine: vi.fn(),
		onRestart: vi.fn(),
	});
}

describe('замечание о сниффере FakeIP', () => {
	it('видно в строке переключателя', () => {
		show([
			{ severity: 'warning', kind: 'other', message: 'постороннее' },
			{ severity: 'warning', kind: 'fakeip-sniffer-inert', message: 'ядро старое' },
		]);
		const row = screen.getByText('Sniffing (SNI/host)').parentElement;
		expect(row?.textContent).toContain('ядро старое');
		expect(screen.queryByText('постороннее')).toBeNull();
	});

	it('без замечания строка пуста', () => {
		show([{ severity: 'warning', kind: 'other', message: 'постороннее' }]);
		const row = screen.getByText('Sniffing (SNI/host)').parentElement;
		expect(row?.querySelector('.warn')).toBeNull();
	});
});
