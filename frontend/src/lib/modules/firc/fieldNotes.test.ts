import { describe, expect, it } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import SettingField from './SettingField.svelte';
import { FIELDS } from './settingKeys';

describe('пояснения настроек FIRC', () => {
	// Мутации: SettingField без help; пояснение снова строкой под переключателем.
	it('что даёт «Скрывать адреса IPv6», сказано за «?», а не строкой', async () => {
		const field = FIELDS['app.dnsProxy.disableDropAAAA'];
		render(SettingField, { props: { field, value: true, onchange: () => {} } });
		expect(screen.queryByText(m.m_firc_set_aaaa_hint())).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: m.ui_field_help_aria({ label: field.label() }) }));
		expect(screen.getByRole('tooltip').textContent?.trim()).toBe(m.m_firc_set_aaaa_hint());
	});
});
