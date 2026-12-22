// Раздел не загрузился — причина словами и «Повторить», а не «здесь пусто».
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ listAccessPolicies: vi.fn(), listClientRoutes: vi.fn(), listPolicyDevices: vi.fn(async () => []), listPolicyInterfaces: vi.fn(async () => []) }));
vi.mock('$lib/api/client', () => ({ api: h }));

import AccessPoliciesTab from './AccessPoliciesTab.svelte';
import ClientRoutesTab from './ClientRoutesTab.svelte';

afterEach(() => cleanup());

describe.each([
	['политики', h.listAccessPolicies, 'Не удалось загрузить политики', /^Нет политик доступа/, () => render(AccessPoliciesTab, { accessPolicies: [], policyDevices: [], policyInterfaces: [] })],
	['правила клиентов', h.listClientRoutes, 'Не удалось загрузить правила клиентов', /^Нет правил/, () => render(ClientRoutesTab, { clientRoutes: [], policyDevices: [], routingTunnels: [] })],
] as const)('%s', (_name, load, title, empty, open) => {
	it('отказ — причина и «Повторить»; повтор удался — ошибки нет', async () => {
		load.mockRejectedValue(new Error('Роутер занят обновлением'));
		open();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(`${title}: Роутер занят обновлением`);
		expect(screen.queryByText(empty)).toBeNull();

		load.mockResolvedValue([]);
		screen.getByRole('button', { name: 'Повторить' }).click();
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		expect(screen.getByText(empty)).toBeTruthy();
	});
});
