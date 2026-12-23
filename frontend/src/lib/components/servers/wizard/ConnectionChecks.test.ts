// Подпись категории «Маршрут :порт» — порт диспетчера, который передал владелец.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { recordServerVerification } from '$lib/stores/serverVerification';
import type { VerificationReport } from '$lib/types/serverWizard';

const api = vi.hoisted(() => ({ getWizardCapabilities: vi.fn(), verifyWizard: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api }));

import ConnectionChecks from './ConnectionChecks.svelte';

const report: VerificationReport = {
	kind: 'xray', checked_at: '2026-12-20T10:00:00Z', state_fingerprint: '', scope: '', scope_note: '', overall_status: 'blocked',
	checks: [{ id: 'origin', service: 'dispatcher', title: 'Origin', status: 'blocked', category: 'http_origin', message: 'x' }],
};

afterEach(cleanup);

describe('ConnectionChecks: категория http_origin', () => {
	it('порт диспетчера в подписи', () => {
		recordServerVerification('xray', report);
		render(ConnectionChecks, { props: { kind: 'xray', dispatcherPort: 9443 } });
		expect(screen.getByText(m.servers_wizard_checks_cat_http_origin({ port: 9443 }))).toBeTruthy();
	});

	it('порт неизвестен — подпись без номера', () => {
		recordServerVerification('tgwebproxy', { ...report, kind: 'tgwebproxy' });
		render(ConnectionChecks, { props: { kind: 'tgwebproxy' } });
		expect(screen.getByText(m.servers_wizard_checks_cat_http_origin_any())).toBeTruthy();
	});
});

describe('ConnectionChecks: проверка не выполнилась', () => {
	it('причина словами, ответ сервера — под «Подробности»; удачный повтор её снимает', async () => {
		api.verifyWizard.mockRejectedValueOnce(new Error('verify: exit 1'));
		render(ConnectionChecks, { props: { kind: 'xray' } });
		await fireEvent.click(screen.getByRole('button', { name: /роверить/ }));
		expect(await screen.findByText(`${m.servers_wizard_checks_failed()}: роутер вернул ошибку`)).toBeTruthy();
		expect(screen.getByText('verify: exit 1').tagName).toBe('DETAILS');
		api.verifyWizard.mockResolvedValueOnce(report);
		await fireEvent.click(screen.getByRole('button', { name: /роверить/ }));
		expect(screen.queryByText('verify: exit 1')).toBeNull();
	});
});
