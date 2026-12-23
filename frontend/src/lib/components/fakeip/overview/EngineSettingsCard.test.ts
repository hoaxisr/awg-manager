import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';

const h = vi.hoisted(() => ({ wans: vi.fn(), save: vi.fn(), error: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { singboxRouterListWANInterfaces: h.wans } }));
vi.mock('$lib/components/sb-router/settingsActions', () => ({ mergeAndSaveSettings: h.save }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error } }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import EngineSettingsCard from './EngineSettingsCard.svelte';

const lists = () => [...document.querySelectorAll<HTMLButtonElement>('[aria-haspopup="listbox"]')];
const toggles = () => screen.getAllByRole<HTMLInputElement>('checkbox');

beforeEach(() => {
	vi.resetAllMocks();
	h.wans.mockResolvedValue([{ name: 'ppp0', label: 'Провайдер' }]);
	h.save.mockRejectedValue(new Error('занято'));
	render(EngineSettingsCard, {
		props: { engineOn: true, wanAutoDetect: true, snifferEnabled: true, onToggleEngine: () => {}, onRestart: () => {} },
	});
});
afterEach(cleanup);

describe('EngineSettingsCard: сохранение отклонено', () => {
	it('интерфейс провайдера остаётся прежним', async () => {
		const wan = () => lists()[1];
		await fireEvent.click(wan());
		await fireEvent.click(await screen.findByRole('option', { name: /ppp0/ }));
		expect(h.save).toHaveBeenCalledWith({ wanAutoDetect: false, wanInterface: 'ppp0' });
		await waitFor(() => expect(h.error).toHaveBeenCalled());
		await waitFor(() => expect(wan().disabled).toBe(false));
		expect(wan().textContent).toContain(m.fakeip_engine_wan_auto());
	});

	it('переключатель sniffing возвращается', async () => {
		await fireEvent.click(toggles()[1]);
		expect(h.save).toHaveBeenCalledWith({ snifferEnabled: false });
		await waitFor(() => expect(h.error).toHaveBeenCalled());
		expect(toggles()[1].checked).toBe(true);
	});
});
