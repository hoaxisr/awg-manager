import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { ProtonAccount, WarpTunnelRef } from '$lib/types/warpscout';
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import ProtonCard from './ProtonCard.svelte';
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

describe('ProtonCard', () => {
	const account: ProtonAccount = { source: 'free', publicKey: 'pubkey-1234567', certExpires: '2100-01-01T00:00:00Z', servers: [srv('NL-FREE#1', '203.0.113.10:51820')] };
	const tunnel = { ...warp, id: 'pv1', name: 'Прага', isWarp: false, isProton: true };
	const props = () => ({ account, unreadable: false, targets: [tunnel], routeSummary: 'WAN', onchanged: vi.fn(async () => {}), ontargetschanged: vi.fn(async () => {}) });

	it('меняет ключ при живом туннеле и предупреждает, что с ним будет', async () => {
		const connect = vi.spyOn(api, 'protonConnect').mockResolvedValue(account);
		const p = props();
		render(ProtonCard, p);
		// Удаление закрыто туннелем — карточка объясняет почему.
		expect(screen.getByText(/после удаления туннеля «Прага»|once tunnel "Прага" is deleted/)).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /^(Сменить ключ|Change key)$/ }));
		expect(connect).not.toHaveBeenCalled();
		expect(screen.getByText(/Туннель «Прага» получит новый ключ|Tunnel "Прага" gets the new key/)).toBeTruthy();
		const buttons = screen.getAllByRole('button', { name: /^(Сменить ключ|Change key)$/ });
		await fireEvent.click(buttons[buttons.length - 1]);
		await vi.waitFor(() => expect(connect).toHaveBeenCalledWith(true));
		await vi.waitFor(() => expect(p.ontargetschanged).toHaveBeenCalled());
		connect.mockRestore();
	});

	it('показывает, почему ключ не продлён, и что срок истёк', async () => {
		const view = render(ProtonCard, { ...props(), renewError: 'нет связи' });
		expect(screen.getByRole('alert').textContent).toContain('нет связи');
		await view.rerender({ ...props(), renewError: '', account: { ...account, certExpires: '2020-01-01T00:00:00Z' } });
		expect(screen.getByRole('alert').textContent).toMatch(/Сменить ключ|Change key/);
	});

	it.each([
		{ name: 'переключить', targets: [tunnel], button: () => m.proton_switch() },
		{ name: 'создать', targets: [warp], button: () => m.proton_create() },
	])('с истёкшим ключом $name нельзя, причина — у списка серверов', async ({ targets, button }) => {
		const apply = vi.spyOn(api, 'warpscoutApply');
		const view = render(ProtonCard, { ...props(), targets });
		expect(screen.getByRole('button', { name: button() }).hasAttribute('disabled')).toBe(false);
		expect(screen.queryByText(m.proton_servers_expired())).toBeNull();
		await view.rerender({ ...props(), targets, renewError: 'нет связи', account: { ...account, certExpires: '2020-01-01T00:00:00Z' } });
		expect(screen.getByRole('button', { name: button() }).hasAttribute('disabled')).toBe(true);
		expect(screen.getByText(m.proton_servers_expired())).toBeTruthy();
		expect(apply).not.toHaveBeenCalled();
		apply.mockRestore();
	});

	it('созданный туннель не запустился — причина видна', async () => {
		const reason = 'адрес 10.2.0.2/32 пересекается с включённым интерфейсом «Proton» (Wireguard2)';
		const apply = vi.spyOn(api, 'warpscoutApply').mockResolvedValue({ tunnel: { ...tunnel, startError: reason } });
		const warning = vi.spyOn(notifications, 'warning');
		render(ProtonCard, { ...props(), targets: [warp] });
		await fireEvent.click(screen.getByRole('button', { name: m.proton_create() }));
		await vi.waitFor(() => expect(warning).toHaveBeenCalled());
		expect(warning.mock.calls[0][0]).toContain(reason);
		apply.mockRestore();
		warning.mockRestore();
	});

	it('«Обновить» сообщает о новом ключе и перечитывает туннели', async () => {
		const refresh = vi.spyOn(api, 'protonRefresh').mockResolvedValue({ ...account, publicKey: 'pubkey-new' });
		const success = vi.spyOn(notifications, 'success');
		const p = props();
		render(ProtonCard, p);
		await fireEvent.click(screen.getByRole('button', { name: /^(Обновить|Refresh)$/ }));
		await vi.waitFor(() => expect(p.ontargetschanged).toHaveBeenCalled());
		expect(success.mock.calls[0][0]).toMatch(/туннель переведён|tunnel moved/);
		success.mockClear();
		refresh.mockResolvedValue(account);
		await fireEvent.click(screen.getByRole('button', { name: /^(Обновить|Refresh)$/ }));
		await vi.waitFor(() => expect(success).toHaveBeenCalled());
		expect(success.mock.calls[0][0]).toMatch(/сертификат обновлены|certificate refreshed/);
		refresh.mockRestore();
		success.mockRestore();
	});

	it('«Обновить» без туннеля не говорит, что он переведён', async () => {
		const refresh = vi.spyOn(api, 'protonRefresh').mockResolvedValue({ ...account, publicKey: 'pubkey-new' });
		const success = vi.spyOn(notifications, 'success');
		render(ProtonCard, { ...props(), targets: [warp] });
		await fireEvent.click(screen.getByRole('button', { name: /^(Обновить|Refresh)$/ }));
		await vi.waitFor(() => expect(success).toHaveBeenCalled());
		expect(success.mock.calls[0][0]).toMatch(/зарегистрирован новый|new one was registered/);
		expect(success.mock.calls[0][0]).not.toMatch(/туннель|tunnel/i);
		refresh.mockRestore();
		success.mockRestore();
	});

	it('показывает незаконченный перевод туннеля на новый ключ', async () => {
		const moving = { ...account, oldKeys: ['old'] };
		const view = render(ProtonCard, { ...props(), account: moving });
		expect(screen.getByRole('alert').textContent).toMatch(/ещё не переведён|not been moved/);
		await view.rerender({ ...props(), account: moving, moveError: 'туннель занят' });
		expect(screen.getByRole('alert').textContent).toContain('туннель занят');
		await view.rerender({ ...props(), moveError: 'туннель занят' });
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('ProtonServerList', () => {
	it('без туннеля — создание, с туннелем — смена сервера в нём', async () => {
		const onapply = vi.fn();
		const servers = [srv('NL-FREE#1', '203.0.113.10:51820'), srv('JP-FREE#2', '203.0.113.20:51820')];
		const view = render(ProtonServerList, { servers, tunnel: null, targets: [warp], busy: false, expired: false, onapply });
		await fireEvent.click(screen.getAllByRole('button', { name: /Создать туннель|Create tunnel/ })[1]);
		expect(onapply).toHaveBeenLastCalledWith(
			expect.objectContaining({ action: 'create', provider: 'proton', endpoint: '203.0.113.20:51820', mode: 'native', enableAutopilot: true }),
		);

		const tunnel = { ...warp, id: 'pv1', name: 'ProtonVPN', isWarp: false, isProton: true, endpoint: '203.0.113.10:51820' };
		await view.rerender({ servers, tunnel, targets: [warp, tunnel], busy: false, expired: false, onapply });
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
