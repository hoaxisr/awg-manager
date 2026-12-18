import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import ProtonConnectForm from './ProtonConnectForm.svelte';

afterEach(cleanup);

describe('ProtonConnectForm', () => {
	it('не подключает сторонний сервис без согласия', async () => {
		const onconnect = vi.fn();
		render(ProtonConnectForm, { busy: false, onconnect, onimport: vi.fn() });
		const btn = screen.getByRole('button', { name: /Подключить|Connect/ });
		expect(btn.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(screen.getByRole('checkbox'));
		expect(btn.hasAttribute('disabled')).toBe(false);
		await fireEvent.click(btn);
		expect(onconnect).toHaveBeenCalledOnce();
	});

	it('делит вставку на конфиги по [Interface]', async () => {
		const onimport = vi.fn();
		render(ProtonConnectForm, { busy: false, onconnect: vi.fn(), onimport });
		const area = screen.getByRole('textbox');
		await fireEvent.input(area, { target: { value: '[Interface]\nPrivateKey = a\n[Peer]\n\n[Interface]\nPrivateKey = b\n' } });
		await fireEvent.click(screen.getByRole('button', { name: /\(2\)/ }));
		expect(onimport.mock.calls[0][0]).toEqual(['[Interface]\nPrivateKey = a\n[Peer]', '[Interface]\nPrivateKey = b']);
	});
});
