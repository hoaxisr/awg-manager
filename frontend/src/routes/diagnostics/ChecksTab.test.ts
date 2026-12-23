import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';

const h = vi.hoisted(() => ({
	api: { streamDiagnostics: vi.fn(), downloadDiagnosticsReport: vi.fn() },
	environment: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/utils/diagnostics-environment', () => ({ collectDiagnosticsEnvironmentSnapshot: h.environment }));
vi.mock('$lib/components/diagnostics/ClientDnsCheck.svelte', () => ({ default: () => {} }));

import { diagnosticsStore } from '$lib/stores/diagnostics';
import ChecksTab from './ChecksTab.svelte';

beforeEach(() => {
	vi.resetAllMocks();
	diagnosticsStore.reset();
	diagnosticsStore.start([]);
	diagnosticsStore.finish({ total: 1, passed: 1, failed: 0, skipped: 0, hasReport: true });
	h.environment.mockResolvedValue({});
});

describe('ChecksTab: отчёт', () => {
	it('не скачался — что не вышло и почему, а не сырой текст', async () => {
		h.api.downloadDiagnosticsReport.mockRejectedValue(new TypeError('Failed to fetch'));
		render(ChecksTab, { props: { tunnels: [] } });
		await fireEvent.click(screen.getByRole('button', { name: /Отчёт/ }));
		expect(await screen.findByText(/^Не удалось скачать отчёт: панель не отвечает/)).toBeTruthy();
	});
});
