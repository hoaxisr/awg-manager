import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';

const { terminalStatus, terminalStart, terminalStop } = vi.hoisted(() => ({
	terminalStatus: vi.fn(),
	terminalStart: vi.fn(async () => ({ port: 7681 })),
	terminalStop: vi.fn(async () => {}),
}));
vi.mock('$lib/api/client', () => ({ api: { terminalStatus, terminalStart, terminalStop } }));

import SystemTerminal from './SystemTerminal.svelte';

describe('SystemTerminal: терминал занят другим сеансом', () => {
	beforeEach(() => vi.clearAllMocks());
	afterEach(cleanup);

	it('говорит, что занят, не подключается и чужой сеанс не останавливает', async () => {
		terminalStatus.mockResolvedValue({ installed: true, running: true, sessionActive: true });
		const { unmount } = render(SystemTerminal);
		await waitFor(() => expect(screen.getByText(m.system_terminal_busy())).toBeInTheDocument());
		expect(terminalStart).not.toHaveBeenCalled();
		unmount();
		expect(terminalStop).not.toHaveBeenCalled();
	});
});
