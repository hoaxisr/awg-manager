// Окно клиента сервера WireGuard (наш и системный сервер, создание и правка).
// Сценарии прежних модалок Add/EditManagedPeerModal и Add/EditSystemPeerModal
// перенесены сюда: проверки адреса и DNS, сети клиента с пресетами, сигнатура.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick, type ComponentProps } from 'svelte';
import { m } from '$lib/i18n';
import type { ManagedPeer, ManagedServer, WireguardServer, WireguardServerPeer } from '$lib/types';

const api = vi.hoisted(() => ({
	addManagedPeer: vi.fn(),
	updateManagedPeer: vi.fn(),
	getManagedPeerPresets: vi.fn(),
	addSystemServerPeer: vi.fn(),
	updateSystemServerPeer: vi.fn(),
	getSystemServerPeerPresets: vi.fn(),
	generateSignature: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const notifications = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications }));
const servers = vi.hoisted(() => ({ applyMutationResponse: vi.fn(), invalidate: vi.fn() }));
vi.mock('$lib/stores/servers', () => ({ servers }));

import WgPeerEditor from './WgPeerEditor.svelte';

type EditorProps = ComponentProps<typeof WgPeerEditor>;

const fresh = { servers: [], managed: [], managedStats: {} };

function managedServer(over: Partial<ManagedServer> = {}): ManagedServer {
	return {
		interfaceName: 'srv',
		address: '10.8.0.1',
		mask: '255.255.255.0',
		listenPort: 51820,
		policy: '',
		peers: [],
		...over,
	};
}

function managedPeer(over: Partial<ManagedPeer> = {}): ManagedPeer {
	return {
		publicKey: 'pk',
		privateKey: 'sk',
		presharedKey: '',
		description: 'client',
		tunnelIP: '10.8.0.2/32',
		enabled: true,
		i1: '',
		i2: '',
		i3: '',
		i4: '',
		i5: '',
		...over,
	};
}

const systemServer = { id: 'Wireguard0', address: '10.9.0.1', mask: '255.255.255.0', peers: [] } as unknown as WireguardServer;

function systemPeer(over: Partial<WireguardServerPeer> = {}): WireguardServerPeer {
	return {
		publicKey: 'pk',
		description: 'client',
		endpoint: '',
		allowedIPs: ['10.9.0.2/32'],
		rxBytes: 0,
		txBytes: 0,
		lastHandshake: '',
		online: false,
		enabled: true,
		confAvailable: true,
		...over,
	};
}

function mount(props: Omit<EditorProps, 'onclose'>) {
	const onclose = vi.fn();
	const all = { ...props, onclose } as EditorProps;
	const view = render(WgPeerEditor, { props: all });
	return { onclose, view, rerender: (next: Partial<EditorProps>) => view.rerender({ ...all, ...next } as EditorProps) };
}

const managedAdd = (server = managedServer()) => mount({ kind: 'managed', server, peer: null });
const managedEdit = (peer: ManagedPeer, routerIP = '') => mount({ kind: 'managed', server: managedServer(), peer, routerIP });
const systemAdd = () => mount({ kind: 'system', server: systemServer, peer: null });
const systemEdit = (peer: WireguardServerPeer, routerIP = '') => mount({ kind: 'system', server: systemServer, peer, routerIP });

const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const addBtn = () => button(m.common_add());
const saveBtn = () => button(m.common_save());
const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const area = (label: string) => screen.getByLabelText<HTMLTextAreaElement>(label);
const ALLOWED = 'AllowedIPs клиента';
const SUBNETS = 'Сети за клиентом';
const IP = 'Tunnel IP (CIDR)';

beforeEach(() => vi.clearAllMocks());
afterEach(() => cleanup());

describe('WgPeerEditor: новый клиент нашего сервера', () => {
	it('заголовок «Добавить клиента», адрес — следующий свободный', () => {
		managedAdd(managedServer({ peers: [managedPeer({ tunnelIP: '10.8.0.2/32' })] }));
		expect(screen.getByText(m.servers_peer_add_title())).toBeTruthy();
		expect(field(IP).value).toBe('10.8.0.3/32');
	});

	it('адрес без префикса — «Добавить» недоступна и ошибка, исправили — доступна', async () => {
		managedAdd();
		await fireEvent.input(field(IP), { target: { value: '10.0.0.2' } });
		expect(addBtn().disabled).toBe(true);
		expect(screen.getByText(/префикс/)).toBeTruthy();
		await fireEvent.input(field(IP), { target: { value: '10.0.0.2/32' } });
		expect(addBtn().disabled).toBe(false);
		expect(screen.queryByText(/префикс/)).toBeNull();
	});

	it('пресет «Всё, кроме сетей роутера» подставляет exceptRouter, тело содержит сети', async () => {
		api.getManagedPeerPresets.mockResolvedValue({ routerOnly: '10.8.0.0/24', exceptRouter: '0.0.0.0/5, 8.0.0.0/7, ::/0' });
		api.addManagedPeer.mockResolvedValue(managedPeer());
		const { onclose } = managedAdd();
		await fireEvent.click(screen.getByText('Всё, кроме сетей роутера'));
		await waitFor(() => expect(area(ALLOWED).value).toBe('0.0.0.0/5,\n8.0.0.0/7,\n::/0'));
		expect(api.getManagedPeerPresets).toHaveBeenCalledWith('srv', '');
		await fireEvent.click(addBtn());
		expect(api.addManagedPeer).toHaveBeenCalledWith(
			'srv',
			expect.objectContaining({ clientAllowedIPs: '0.0.0.0/5, 8.0.0.0/7, ::/0', remoteSubnets: [], dns: undefined }),
		);
		await waitFor(() => expect(onclose).toHaveBeenCalled());
	});

	it('сервер с LAN-сегментами: «Сети за клиентом» доступно', () => {
		managedAdd(managedServer({ lanSegments: ['Home'] }));
		expect(area(SUBNETS).disabled).toBe(false);
		expect(screen.queryByText(/LAN-сегментам/)).toBeNull();
	});

	it('без сигнатуры: у нового клиента её нет', () => {
		managedAdd();
		expect(screen.queryByText('Сгенерировать')).toBeNull();
	});

	it('ошибка добавления — окно открыто, сообщение в окне', async () => {
		api.addManagedPeer.mockRejectedValue(new Error('address in use'));
		const { onclose } = managedAdd();
		await fireEvent.click(addBtn());
		expect(await screen.findByRole('alert')).toBeTruthy();
		expect(screen.getByRole('alert').textContent).toContain('address in use');
		expect(onclose).not.toHaveBeenCalled();
	});
});

describe('WgPeerEditor: правка клиента нашего сервера', () => {
	it('переключатель DNS роутера вровень с полями: без места под спиннер', () => {
		managedEdit(managedPeer(), '192.168.1.1');
		expect(screen.getByLabelText(m.servers_peer_router_dns({ ip: '192.168.1.1' }))).toBeTruthy();
		expect(document.querySelector('.toggle-spinner-slot')).toBeNull();
	});

	it('сигнатура сверх лимита — «Сохранить» недоступна, в пределах — доступна', async () => {
		managedEdit(managedPeer({ i1: 'x'.repeat(3501) }));
		expect(saveBtn().disabled).toBe(true);
		cleanup();
		managedEdit(managedPeer({ i1: '<r 10>' }));
		expect(saveBtn().disabled).toBe(false);
	});

	it('адрес без префикса — «Сохранить» недоступна, исправили — доступна', async () => {
		managedEdit(managedPeer({ tunnelIP: '10.0.0.2' }));
		expect(saveBtn().disabled).toBe(true);
		expect(screen.getByText(/префикс/)).toBeTruthy();
		await fireEvent.input(field(IP), { target: { value: '10.0.0.2/32' } });
		expect(saveBtn().disabled).toBe(false);
	});

	it('сети предзаполняются из клиента и уходят обе всегда', async () => {
		api.updateManagedPeer.mockResolvedValue(fresh);
		managedEdit(managedPeer({ clientAllowedIPs: '10.8.0.0/24', remoteSubnets: ['192.168.77.0/24'] }));
		expect(area(ALLOWED).value).toBe('10.8.0.0/24');
		await fireEvent.input(area(SUBNETS), { target: { value: '' } });
		expect(area(SUBNETS).disabled).toBe(false);
		await fireEvent.click(saveBtn());
		expect(api.updateManagedPeer).toHaveBeenCalledWith(
			'srv',
			'pk',
			expect.objectContaining({ clientAllowedIPs: '10.8.0.0/24', remoteSubnets: [] }),
		);
		await waitFor(() => expect(servers.applyMutationResponse).toHaveBeenCalledWith(fresh));
	});

	it('AllowedIPs — по строке на CIDR, в запрос уходит «, »-список', async () => {
		api.updateManagedPeer.mockResolvedValue(fresh);
		managedEdit(managedPeer({ clientAllowedIPs: '10.8.0.0/24, 10.9.0.0/24' }));
		expect(area(ALLOWED).value).toBe('10.8.0.0/24,\n10.9.0.0/24');
		await fireEvent.input(area(ALLOWED), { target: { value: '10.8.0.0/24,\n10.9.0.0/24,\n' } });
		await fireEvent.click(saveBtn());
		expect(api.updateManagedPeer).toHaveBeenCalledWith(
			'srv',
			'pk',
			expect.objectContaining({ clientAllowedIPs: '10.8.0.0/24, 10.9.0.0/24' }),
		);
	});

	it('«DNS роутера» подставляет LAN-адрес роутера', async () => {
		api.updateManagedPeer.mockResolvedValue(fresh);
		managedEdit(managedPeer(), '192.168.1.1');
		await fireEvent.click(screen.getByRole('checkbox', { name: new RegExp('192\\.168\\.1\\.1') }));
		expect(field(m.servers_peer_label_dns()).value).toBe('192.168.1.1');
		await fireEvent.click(saveBtn());
		expect(api.updateManagedPeer).toHaveBeenCalledWith('srv', 'pk', expect.objectContaining({ dns: '192.168.1.1' }));
	});

	// Решение «изменено» — от клиента на момент открытия: обновление списка
	// (SSE) не превращает нетронутую сигнатуру в правку и не трогает поля.
	it('обновление клиента под открытым окном не перетирает поля и не шлёт сигнатуру', async () => {
		api.updateManagedPeer.mockResolvedValue(fresh);
		const { rerender } = managedEdit(managedPeer({ i1: '<b 0x01>', signatureProfile: 'dns' }));
		await fireEvent.input(field(m.servers_peer_label_desc()), { target: { value: 'laptop' } });
		await rerender({ peer: managedPeer({ description: 'чужая правка', i1: '<b 0x02>', signatureProfile: 'dns' }) });
		expect(field(m.servers_peer_label_desc()).value).toBe('laptop');
		await fireEvent.click(saveBtn());
		expect(api.updateManagedPeer).toHaveBeenCalledWith(
			'srv',
			'pk',
			expect.objectContaining({ description: 'laptop', signature: undefined }),
		);
	});

	it('правка и закрытие — вопрос «Отменить изменения?»', async () => {
		const { onclose } = managedEdit(managedPeer());
		await fireEvent.input(field(m.servers_peer_label_desc()), { target: { value: 'laptop' } });
		await fireEvent.click(button(m.common_cancel()));
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		expect(onclose).not.toHaveBeenCalled();
	});
});

describe('WgPeerEditor: новый клиент системного сервера', () => {
	it('пресет: строка в поле, DNS формы уходит в запрос пресета', async () => {
		api.getSystemServerPeerPresets.mockResolvedValue({ routerOnly: '10.9.0.0/24, 192.168.1.0/24', exceptRouter: '0.0.0.0/1, ::/0' });
		systemAdd();
		await fireEvent.input(field(m.servers_peer_label_dns()), { target: { value: '9.9.9.9' } });
		await fireEvent.click(screen.getByText('Только сети роутера'));
		await waitFor(() => expect(area(ALLOWED).value).toBe('10.9.0.0/24,\n192.168.1.0/24'));
		expect(api.getSystemServerPeerPresets).toHaveBeenCalledWith('Wireguard0', '9.9.9.9');
	});

	it('сети за клиентом — массивом; невалидный ввод блокирует кнопку', async () => {
		api.addSystemServerPeer.mockResolvedValue(fresh);
		systemAdd();
		await fireEvent.input(area(SUBNETS), { target: { value: '10.0.0.0/8\n10.1.0.0/16' } });
		expect(addBtn().disabled).toBe(true);
		await fireEvent.input(area(SUBNETS), { target: { value: '192.168.77.0/24\n192.168.78.0/24' } });
		expect(addBtn().disabled).toBe(false);
		await fireEvent.click(addBtn());
		expect(api.addSystemServerPeer).toHaveBeenCalledWith(
			'Wireguard0',
			expect.objectContaining({ tunnelIP: '10.9.0.2/32', dns: '', clientAllowedIPs: '', remoteSubnets: ['192.168.77.0/24', '192.168.78.0/24'] }),
		);
		await waitFor(() => expect(servers.applyMutationResponse).toHaveBeenCalledWith(fresh));
	});

	it('новый клиент узнаётся в ответе по адресу', async () => {
		const list = [systemPeer({ publicKey: 'old', allowedIPs: ['10.9.0.7/32'] }), systemPeer({ publicKey: 'new', allowedIPs: ['10.9.0.2/32'] })];
		api.addSystemServerPeer.mockResolvedValue({ ...fresh, servers: [{ ...systemServer, peers: list }] });
		const oncreated = vi.fn();
		mount({ kind: 'system', server: systemServer, peer: null, oncreated });
		await fireEvent.click(addBtn());
		await waitFor(() => expect(oncreated).toHaveBeenCalledWith('new', ''));
	});
});

describe('WgPeerEditor: правка клиента системного сервера', () => {
	it('сгенерированная сигнатура уходит вместе с описанием', async () => {
		api.generateSignature.mockResolvedValue({
			ok: true,
			source: 'builtin',
			protocol: 'quic_initial',
			byteSize: 1200,
			packets: { i1: '<b 0xc0ffee>', i2: '', i3: '', i4: '', i5: '' },
		});
		api.updateSystemServerPeer.mockResolvedValue(fresh);
		systemEdit(systemPeer());
		await fireEvent.click(screen.getByText('Сгенерировать'));
		await fireEvent.click(saveBtn());
		expect(api.updateSystemServerPeer).toHaveBeenCalledWith('Wireguard0', 'pk', {
			description: 'client',
			tunnelIP: '10.9.0.2/32',
			dns: '',
			clientAllowedIPs: '',
			remoteSubnets: [],
			signature: { profile: 'quic_initial', i1: '<b 0xc0ffee>', i2: '', i3: '', i4: '', i5: '' },
		});
	});

	it('без правки сигнатуры поля signature в теле нет', async () => {
		api.updateSystemServerPeer.mockResolvedValue(fresh);
		systemEdit(systemPeer({ i1: '<b 0x01>', signatureProfile: 'dns' }));
		await fireEvent.input(field(m.servers_peer_label_desc()), { target: { value: 'laptop' } });
		await fireEvent.click(saveBtn());
		expect(api.updateSystemServerPeer).toHaveBeenCalledWith('Wireguard0', 'pk', {
			description: 'laptop',
			tunnelIP: '10.9.0.2/32',
			dns: '',
			clientAllowedIPs: '',
			remoteSubnets: [],
			signature: undefined,
		});
	});

	// Q30: сигнатуре негде жить без локального секрета — редактор не показываем.
	it('без локального ключа клиента — нет сигнатуры, сети недоступны, уходят пустыми', async () => {
		api.updateSystemServerPeer.mockResolvedValue(fresh);
		systemEdit(systemPeer({ confAvailable: false }));
		expect(screen.queryByText('Сгенерировать')).toBeNull();
		expect(area(ALLOWED).disabled).toBe(true);
		expect(area(SUBNETS).disabled).toBe(true);
		expect(saveBtn().disabled).toBe(false);
		await fireEvent.click(saveBtn());
		expect(api.updateSystemServerPeer).toHaveBeenCalledWith(
			'Wireguard0',
			'pk',
			expect.objectContaining({ clientAllowedIPs: '', remoteSubnets: [] }),
		);
	});

	it('сигнатура сверх лимита блокирует сохранение', () => {
		systemEdit(systemPeer({ i1: 'x'.repeat(3501) }));
		expect(saveBtn().disabled).toBe(true);
	});

	// Резолвер пира (#933): значение доезжает в тело правки.
	it('DNS предзаполняется из клиента и уходит в запрос', async () => {
		api.updateSystemServerPeer.mockResolvedValue(fresh);
		systemEdit(systemPeer({ dns: '9.9.9.9' }), '192.168.1.1');
		expect(field(m.servers_peer_label_dns()).value).toBe('9.9.9.9');
		await fireEvent.input(field(m.servers_peer_label_dns()), { target: { value: '1.0.0.1' } });
		await fireEvent.click(saveBtn());
		expect(api.updateSystemServerPeer).toHaveBeenCalledWith('Wireguard0', 'pk', expect.objectContaining({ dns: '1.0.0.1' }));
	});

	it('адрес — из записи, а не первый /32; сети предзаполнены и уходят массивом', async () => {
		api.updateSystemServerPeer.mockResolvedValue(fresh);
		systemEdit(
			systemPeer({
				tunnelIP: '10.9.0.2/32',
				// Чужой /32 первым: эвристика «первый /32» выбрала бы его, запись — нет.
				allowedIPs: ['192.168.77.1/32', '10.9.0.2/32'],
				clientAllowedIPs: '0.0.0.0/1',
				remoteSubnets: ['192.168.77.1/32'],
			}),
		);
		expect(field(IP).value).toBe('10.9.0.2/32');
		expect(area(SUBNETS).value).toBe('192.168.77.1/32');
		await fireEvent.click(saveBtn());
		expect(api.updateSystemServerPeer).toHaveBeenCalledWith(
			'Wireguard0',
			'pk',
			expect.objectContaining({ tunnelIP: '10.9.0.2/32', clientAllowedIPs: '0.0.0.0/1', remoteSubnets: ['192.168.77.1/32'] }),
		);
	});

	// Окно монтируется на каждое открытие: поздний отказ пресета закрытого окна
	// не должен показывать ошибку поверх уже другой работы.
	it('отказ пресета после закрытия окна не показывает ошибку', async () => {
		let reject!: (e: Error) => void;
		api.getSystemServerPeerPresets.mockReturnValue(new Promise((_, r) => (reject = r)));
		systemEdit(systemPeer({ clientAllowedIPs: '10.0.0.0/8' }));
		await fireEvent.click(screen.getByText('Только сети роутера'));
		cleanup();
		reject(new Error('presets 500'));
		await tick();
		await tick();
		expect(notifications.error).not.toHaveBeenCalled();
	});

	it('адрес проверяется, только если его меняли', async () => {
		systemEdit(systemPeer({ allowedIPs: [], tunnelIP: '' }));
		expect(saveBtn().disabled).toBe(false);
		await fireEvent.input(field(IP), { target: { value: '10.9.0.5' } });
		expect(saveBtn().disabled).toBe(true);
		expect(screen.getByText(/префикс/)).toBeTruthy();
	});

	it('правка поля снимает сообщение об ошибке сохранения', async () => {
		api.updateSystemServerPeer.mockRejectedValue(new Error('ndms busy'));
		systemEdit(systemPeer());
		await fireEvent.click(saveBtn());
		expect(await screen.findByRole('alert')).toBeTruthy();
		await fireEvent.input(field(m.servers_peer_label_desc()), { target: { value: 'laptop' } });
		expect(screen.queryByRole('alert')).toBeNull();
	});
});
