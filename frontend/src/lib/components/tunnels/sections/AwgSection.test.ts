import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { checkSystemTunnelConnectivity: vi.fn(() => new Promise(() => {})) } }));

import { goto } from '$app/navigation';
import AwgSection from './AwgSection.svelte';
import SystemSection from './SystemSection.svelte';
import ExternalSection from './ExternalSection.svelte';
import type { AwgSectionHandlers, AwgRowView } from './awgRows';
import type { TunnelListItem, SystemTunnel, ExternalTunnel } from '$lib/types';

function tunnel(over: Partial<TunnelListItem> = {}): TunnelListItem {
	return {
		id: 'awg0',
		name: 'NL',
		type: 'awg',
		status: 'running',
		enabled: true,
		endpoint: 'nl.example:51820',
		address: '10.0.0.2/32',
		lastHandshake: new Date().toISOString(),
		pingCheck: { status: 'alive', restartCount: 0, failCount: 0, failThreshold: 3 },
		...over,
	};
}

function handlers(): AwgSectionHandlers {
	return {
		openDetail: vi.fn(),
		handleToggleOnOff: vi.fn(),
		toggleEndpointVisible: vi.fn(),
		checkPing: vi.fn(),
		openAwgDiagnostics: vi.fn(),
		openConnectivitySettings: vi.fn(),
		handleLockClick: vi.fn(),
		requestDelete: vi.fn(),
		handleAwgSortChange: vi.fn(),
		handleDrop: vi.fn(),
		handleDragOver: vi.fn(),
		handleDragLeave: vi.fn(),
		handleFileSelect: vi.fn(),
		handleExportAll: vi.fn(),
		handleAdoptClick: vi.fn(),
	};
}

const view: AwgRowView = {
	endpointVisible: () => false,
	connectivity: new Map([['awg0', { connected: true, latency: 10 }]]),
	pingChecking: {},
	toggleLoading: {},
	deleteLoading: {},
	latestRate: () => ({ rx: 0, tx: 0 }),
};

function mountAwg(list: TunnelListItem[], h = handlers(), extra: Record<string, unknown> = {}) {
	render(AwgSection, {
		props: {
			list,
			handlers: h,
			view,
			externals: [],
			sysInfo: null,
			nativewgHint: '',
			selectedBackend: 'nativewg',
			dragOver: false,
			importing: false,
			exporting: false,
			...extra,
		},
	});
	return h;
}

async function openMenu() {
	await fireEvent.click(screen.getByRole('button', { name: 'Действия' }));
	return screen.getAllByRole('menuitem').map((el) => el.textContent?.trim());
}

describe('AwgSection', () => {
	it('меню ⋮: все действия строки', async () => {
		mountAwg([tunnel()]);
		const items = await openMenu();
		expect(items).toEqual([
			'Открыть',
			'Изменить',
			'Проверить связь',
			'Диагностика',
			'Настройки проверки связи',
			'Защитить от изменений',
			'Удалить',
		]);
	});

	it('locked: «Удалить» и «Изменить» неактивны, есть «Снять защиту»', async () => {
		mountAwg([tunnel({ locked: true })]);
		await openMenu();
		expect(screen.getByRole('menuitem', { name: 'Удалить' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('menuitem', { name: 'Изменить' })).toHaveProperty('disabled', true);
		expect(screen.getByRole('menuitem', { name: 'Снять защиту' })).toBeTruthy();
	});

	it('клик «Удалить» вызывает requestDelete(id), «Изменить» — переход в редактор', async () => {
		const h = mountAwg([tunnel()]);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		expect(h.requestDelete).toHaveBeenCalledWith('awg0');
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Изменить' }));
		expect(goto).toHaveBeenCalledWith('/tunnels/awg0');
	});

	it('пункты меню зовут свои обработчики', async () => {
		const h = mountAwg([tunnel()]);
		for (const [label, fn] of [
			['Открыть', h.openDetail],
			['Проверить связь', h.checkPing],
			['Защитить от изменений', h.handleLockClick],
		] as const) {
			await openMenu();
			await fireEvent.click(screen.getByRole('menuitem', { name: label }));
			expect(fn).toHaveBeenCalledWith('awg0');
		}
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Диагностика' }));
		expect(h.openAwgDiagnostics).toHaveBeenCalledWith('awg0', 'NL');
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Настройки проверки связи' }));
		expect(h.openConnectivitySettings).toHaveBeenCalledWith(expect.objectContaining({ id: 'awg0' }));
	});

	it('кнопки над таблицей: добавить, импорт, экспорт', async () => {
		const h = mountAwg([tunnel()]);
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить туннель' }));
		expect(goto).toHaveBeenCalledWith('/tunnels/new');
		await fireEvent.click(screen.getByRole('button', { name: 'Экспорт всех' }));
		expect(h.handleExportAll).toHaveBeenCalled();
		expect(screen.queryByRole('button', { name: 'NativeWG' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Импорт из файла' }));
		expect(screen.getByRole('button', { name: 'NativeWG' })).toBeTruthy();
	});

	it('?import=file открывает панель импорта и убирает параметр из адреса', () => {
		history.replaceState(null, '', '/tunnels?tab=awg&import=file');
		vi.mocked(goto).mockClear();
		mountAwg([tunnel()]);
		expect(screen.getByRole('button', { name: 'NativeWG' })).toBeTruthy();
		expect(goto).toHaveBeenCalledWith('/tunnels?tab=awg', expect.objectContaining({ replaceState: true }));
		history.replaceState(null, '', '/');
	});

	it('без ?import=file панель закрыта, адрес не трогаем', () => {
		history.replaceState(null, '', '/tunnels');
		vi.mocked(goto).mockClear();
		mountAwg([tunnel()]);
		expect(screen.queryByRole('button', { name: 'NativeWG' })).toBeNull();
		expect(goto).not.toHaveBeenCalled();
	});

	it('пустой: серый блок с кнопками, выбор бэкенда, drop файла', async () => {
		const h = mountAwg([], handlers(), {
			externals: [{ interfaceName: 'opkgtun9', tunnelNumber: 9, isAWG: true, rxBytes: 0, txBytes: 0 }],
		});
		expect(screen.getByText('Туннелей нет')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Добавить туннель' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Импорт из файла' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'NativeWG' })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Kernel' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Экспорт всех' })).toBeNull();

		await fireEvent.drop(screen.getByTestId('awg-import-drop'));
		expect(h.handleDrop).toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: /Подхватить найденные/ }));
		expect(h.handleAdoptClick).toHaveBeenCalledWith('opkgtun9');
		await fireEvent.click(screen.getByRole('button', { name: 'Импорт по ссылке' }));
		expect(goto).toHaveBeenCalledWith('/tunnels/new?tab=vpn');
	});
});

function sys(over: Partial<SystemTunnel> = {}): SystemTunnel {
	return {
		id: 'Wireguard0',
		interfaceName: 'Wireguard0',
		description: 'Office',
		status: 'down',
		connected: false,
		mtu: 1420,
		...over,
	};
}

describe('SystemSection', () => {
	it('меню: открыть, изменить, диагностика, сделать сервером', async () => {
		const h = { openDetail: vi.fn(), toggleEndpointVisible: vi.fn(), openAwgDiagnostics: vi.fn(), markAsServer: vi.fn(), handleAwgSortChange: vi.fn() };
		render(SystemSection, { props: { list: [sys()], pollList: [sys()], handlers: h, view } });
		expect(screen.queryByRole('checkbox')).toBeNull();
		const items = await openMenu();
		expect(items).toEqual(['Открыть', 'Изменить', 'Диагностика', 'Сделать сервером']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Сделать сервером' }));
		expect(h.markAsServer).toHaveBeenCalledWith('Wireguard0');
	});

	it('автопилот WARP — значок у имени', () => {
		const h = { openDetail: vi.fn(), toggleEndpointVisible: vi.fn(), openAwgDiagnostics: vi.fn(), markAsServer: vi.fn(), handleAwgSortChange: vi.fn() };
		const t = sys({ warpAutopilot: { state: 'backoff' } as SystemTunnel['warpAutopilot'] });
		render(SystemSection, { props: { list: [t], pollList: [t], handlers: h, view } });
		expect(document.querySelector('a.warp-autopilot-badge')).toBeTruthy();
	});

	it('поднятый: пункты проверки связи', async () => {
		const h = { openDetail: vi.fn(), toggleEndpointVisible: vi.fn(), openAwgDiagnostics: vi.fn(), markAsServer: vi.fn(), handleAwgSortChange: vi.fn() };
		render(SystemSection, { props: { list: [sys({ status: 'up' })], pollList: [], handlers: h, view } });
		const items = await openMenu();
		expect(items).toContain('Проверить связь');
		expect(items).toContain('Выключить проверку связи');
	});
});

function ext(over: Partial<ExternalTunnel> = {}): ExternalTunnel {
	return { interfaceName: 'opkgtun9', tunnelNumber: 9, isAWG: true, rxBytes: 0, txBytes: 0, ...over };
}

describe('ExternalSection', () => {
	function mountExt(list: ExternalTunnel[]) {
		const h = { toggleEndpointVisible: vi.fn(), handleAdoptClick: vi.fn(), handleForeignUnmark: vi.fn(), handleExternalDelete: vi.fn(), handleAwgSortChange: vi.fn() };
		render(ExternalSection, { props: { list, handlers: h, view } });
		return h;
	}

	it('AWG, удаляемый: взять под управление и удалить', async () => {
		const h = mountExt([ext({ removable: true })]);
		expect(await openMenu()).toEqual(['Взять под управление', 'Удалить']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Взять под управление' }));
		expect(h.handleAdoptClick).toHaveBeenCalledWith('opkgtun9');
	});

	it('помеченный «чужой»: только снять отметку', async () => {
		const h = mountExt([ext({ foreign: true, removable: true })]);
		expect(await openMenu()).toEqual(['Снять отметку']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Снять отметку' }));
		expect(h.handleForeignUnmark).toHaveBeenCalledWith('opkgtun9');
	});

	it('удалить зовёт handleExternalDelete', async () => {
		const h = mountExt([ext({ isAWG: false, removable: true })]);
		expect(await openMenu()).toEqual(['Удалить']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		expect(h.handleExternalDelete).toHaveBeenCalledWith('opkgtun9');
	});
});
