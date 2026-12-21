// Подсказка порта Reality: «Заняты» — с текущим портом диспетчера, без повтора 9007–9009.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';

vi.mock('$lib/api/client', () => ({ api: { checkXrayRealityDest: vi.fn(), getXrayReality: vi.fn() } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: vi.fn() } }));

import RealityFields from './RealityFields.svelte';

afterEach(cleanup);

async function busyText(dispatcherPort: number): Promise<string> {
	render(RealityFields, { props: { rs: null, port: 2053, transport: 'tcp', dest: 'www.microsoft.com:443', dispatcherPort } });
	await fireEvent.click(screen.getByRole('button', { name: m.ui_field_help_aria({ label: m.servers_xray_reality_port() }) }));
	return (await screen.findByRole('tooltip')).textContent ?? '';
}

describe('RealityFields: занятые порты', () => {
	it('диспетчер переехал — его порт в списке', async () => {
		expect(await busyText(9443)).toContain('9007–9009, 51820, 9443');
	});

	it('диспетчер в 9007–9009 — без повтора', async () => {
		const text = await busyText(9008);
		expect(text).toContain('9007–9009, 51820.');
		expect(text).not.toContain('9008');
	});
});
