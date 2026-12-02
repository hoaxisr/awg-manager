import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { WarpTunnelRef } from '$lib/types/warpscout';
import ProtonConnectForm from './ProtonConnectForm.svelte';
import ProtonServerList from './ProtonServerList.svelte';
import { profileTargetSelectable } from './warpscoutUi';

afterEach(cleanup);

const srv = (name: string, endpoint: string) => ({ name, country: 'NL', endpoint, publicKey: 'k' });
const warp: WarpTunnelRef = { mode: 'native', id: 'w1', name: 'WARP', iface: 'nwg1', endpoint: '', isWarp: true, running: true, protected: false };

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

describe('ProtonServerList', () => {
	it('без туннеля — создание, с туннелем — смена сервера в нём', async () => {
		const onapply = vi.fn();
		const servers = [srv('NL-FREE#1', '203.0.113.10:51820'), srv('JP-FREE#2', '203.0.113.20:51820')];
		const view = render(ProtonServerList, { servers, tunnel: null, targets: [warp], busy: false, onapply });
		await fireEvent.click(screen.getAllByRole('button', { name: /Создать туннель|Create tunnel/ })[1]);
		expect(onapply).toHaveBeenLastCalledWith(
			expect.objectContaining({ action: 'create', provider: 'proton', endpoint: '203.0.113.20:51820', mode: 'native', enableAutopilot: true }),
		);

		const tunnel = { ...warp, id: 'pv1', name: 'ProtonVPN', isWarp: false, isProton: true, endpoint: '203.0.113.10:51820' };
		await view.rerender({ servers, tunnel, targets: [warp, tunnel], busy: false, onapply });
		expect(screen.getByRole('button', { name: /Текущий|Current/ }).hasAttribute('disabled')).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: /Переключить|Switch/ }));
		expect(onapply).toHaveBeenLastCalledWith({
			action: 'swap', provider: 'proton', endpoint: '203.0.113.20:51820', mode: 'native', targetId: 'pv1', enableAutopilot: false,
		});
	});
});

describe('profileTargetSelectable', () => {
	it('профилю доступны туннели WARP и ProtonVPN, но не защищённые и не чужие', () => {
		expect(profileTargetSelectable(warp)).toBe(true);
		expect(profileTargetSelectable({ ...warp, isWarp: false, isProton: true })).toBe(true);
		expect(profileTargetSelectable({ ...warp, isWarp: false })).toBe(false);
		expect(profileTargetSelectable({ ...warp, isProton: true, protected: true })).toBe(false);
	});
});
