// Терминал — вкладка «Система» и отдельная страница: отказ объяснён словами,
// технический текст — под «Подробности».
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({
	api: { terminalStatus: vi.fn(), terminalInstall: vi.fn(), terminalStart: vi.fn(), terminalStop: vi.fn() },
	error: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error, success: vi.fn(), info: vi.fn() } }));
// xterm рисует на canvas, в jsdom его нет.
vi.mock('$lib/components/terminal/TerminalView.svelte', () => ({ default: () => {} }));

import SystemTerminal from '$lib/components/system/SystemTerminal.svelte';
import TerminalPage from '../../../routes/terminal/+page.svelte';

beforeEach(() => {
	vi.resetAllMocks();
	h.api.terminalStop.mockResolvedValue(undefined);
});

describe.each([
	['вкладка «Система»', () => render(SystemTerminal)],
	['страница терминала', () => render(TerminalPage)],
])('%s', (_name, open) => {
	it('ttyd не установился — причина словами, ответ роутера под «Подробности»', async () => {
		h.api.terminalStatus.mockResolvedValue({ installed: false, sessionActive: false });
		h.api.terminalInstall.mockRejectedValue(new Error('opkg: exit 255'));
		open();
		await fireEvent.click(await screen.findByRole('button', { name: 'Установить ttyd' }));
		const alert = await screen.findByRole('alert');
		expect(alert.querySelector('p')!.textContent).toBe('Не удалось установить ttyd: роутер вернул ошибку');
		expect(alert.querySelector('details')!.textContent).toContain('opkg: exit 255');
	});

	it('не запустился — причина словами', async () => {
		h.api.terminalStatus.mockResolvedValue({ installed: true, sessionActive: false });
		h.api.terminalStart.mockRejectedValue(new Error('exec: ttyd'));
		open();
		await waitFor(() =>
			expect(h.error).toHaveBeenCalledWith('Не удалось запустить терминал: роутер вернул ошибку', { details: 'exec: ttyd' }),
		);
	});
});

describe('вкладка «Система»', () => {
	it('не остановился — сказано, что именно не вышло', async () => {
		h.api.terminalStatus.mockResolvedValue({ installed: true, sessionActive: true });
		h.api.terminalStop.mockRejectedValue(new TypeError('Failed to fetch'));
		render(SystemTerminal);
		await fireEvent.click(await screen.findByRole('button', { name: 'Остановить терминал' }));
		await waitFor(() => expect(h.error.mock.calls[0]?.[0]).toBe('Не удалось остановить терминал: панель не отвечает'));
	});
});
