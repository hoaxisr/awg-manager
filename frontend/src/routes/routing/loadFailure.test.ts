// Раздел не загрузился — причина словами и «Повторить», а не «здесь пусто».
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ listAccessPolicies: vi.fn(), listClientRoutes: vi.fn(), listPolicyDevices: vi.fn(async () => []), listPolicyInterfaces: vi.fn(async () => []) }));
vi.mock('$lib/api/client', () => ({ api: h }));

import AccessPoliciesTab from './AccessPoliciesTab.svelte';
import ClientRoutesTab from './ClientRoutesTab.svelte';

afterEach(() => cleanup());

describe.each([
	['политики', h.listAccessPolicies, 'Не удалось загрузить политики', /^Нет политик доступа/, /^0 политик, 0 устройств/, () => render(AccessPoliciesTab, { accessPolicies: [], policyDevices: [], policyInterfaces: [] })],
	['правила клиентов', h.listClientRoutes, 'Не удалось загрузить правила клиентов', /^Нет правил/, /^0 правил/, () => render(ClientRoutesTab, { clientRoutes: [], policyDevices: [], routingTunnels: [] })],
] as const)('%s', (_name, load, title, empty, count, open) => {
	it('отказ — причина и «Повторить», счётчика нет; повтор удался — ошибки нет, счётчик есть', async () => {
		load.mockRejectedValue(new Error('Роутер занят обновлением'));
		open();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(`${title}: Роутер занят обновлением`);
		expect(screen.queryByText(empty)).toBeNull();
		expect(screen.queryByText(count)).toBeNull();

		load.mockResolvedValue([]);
		screen.getByRole('button', { name: 'Повторить' }).click();
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		expect(screen.getByText(empty)).toBeTruthy();
		expect(screen.getByText(count)).toBeTruthy();
	});
});
