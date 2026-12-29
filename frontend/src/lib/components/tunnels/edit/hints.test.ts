import { describe, it, expect } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import ASCEditor from '$lib/components/asc/ASCEditor.svelte';
import { m } from '$lib/i18n';
import TunnelCheckForm from './TunnelCheckForm.svelte';
import type { TunnelForm } from './model';

const form = (checkMethod: 'http' | 'warp') =>
	({ checkEnabled: true, checkMethod, checkTarget: '', excludeColos: '', checkInterval: 30, checkThreshold: 3 }) as TunnelForm;

describe('пояснения туннеля', () => {
	// Мутации: hint без условия по способу; без hint вовсе.
	it('о Cloudflare WARP сказано видимой строкой и только при этом способе', () => {
		const props = { errors: {}, target: 'http://x' };
		const { unmount } = render(TunnelCheckForm, { props: { ...props, form: form('http') } });
		expect(screen.queryByText(m.tunnel_card_check_warp_only())).toBeNull();
		unmount();
		render(TunnelCheckForm, { props: { ...props, form: form('warp') } });
		expect(screen.getByText(m.tunnel_card_check_warp_only())).toBeTruthy();
	});

	// Мутация: HelpTitle без FieldHint; прежняя строка-описание на месте.
	it('пояснение раздела маскировки — за «?» у заголовка', async () => {
		const params = { jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0, h1: '1', h2: '2', h3: '3', h4: '4' };
		render(ASCEditor, { props: { params, extended: false } });
		expect(screen.queryByText(m.asc_padding_desc())).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: m.ui_field_help_aria({ label: m.asc_padding_title({ fields: 'S1-S2' }) }) }));
		expect(screen.getByRole('tooltip').textContent?.trim()).toBe(m.asc_padding_desc());
	});
});
