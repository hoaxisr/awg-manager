import { describe, it, expect, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import TunnelEditHeader from './TunnelEditHeader.svelte';

function setup(over: { running?: boolean; locked?: boolean } = {}) {
	const props = {
		tunnelName: 'NL', running: true, saving: null, ...over,
		onReplace: vi.fn(), onExport: vi.fn(), onSave: vi.fn(), onSaveAndRestart: vi.fn(),
	};
	render(TunnelEditHeader, { props });
	return props;
}
const button = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });

describe('TunnelEditHeader', () => {
	it('у включённого есть «Сохранить» и «Сохранить и перезапустить»', async () => {
		const p = setup();
		await fireEvent.click(button(m.common_save())!);
		expect(p.onSave).toHaveBeenCalledOnce();
		expect(p.onSaveAndRestart).not.toHaveBeenCalled();
		await fireEvent.click(button(m.tunnel_edit_header_save_restart())!);
		expect(p.onSaveAndRestart).toHaveBeenCalledOnce();
	});

	it('у выключенного перезапускать нечего', () => {
		setup({ running: false });
		expect(button(m.tunnel_edit_header_save_restart())).toBeNull();
		expect(button(m.common_save())).toBeTruthy();
	});

	it('защищённый: сохранять и заменять нельзя, скачать — можно', () => {
		setup({ locked: true });
		expect(button(m.common_save())!.disabled).toBe(true);
		expect(button(m.tunnels_replace())!.disabled).toBe(true);
		expect(button(m.common_download())!.disabled).toBe(false);
	});
});
