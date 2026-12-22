// Раздел «KeenDNS»: сведения из разведки мастера и «Облако Keenetic через
// туннель» (бывшая вкладка «Инструментов»): запись и состояние — как раньше.
import '@testing-library/jest-dom/vitest';
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { KeenDnsCloudData } from '$lib/api/client';
import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
import { notifications } from '$lib/stores/notifications';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { ruleFor } from '$lib/test-utils/cssRules';

const api = vi.hoisted(() => ({
	keenDnsCloud: vi.fn<() => Promise<KeenDnsCloudData>>(),
	keenDnsCloudSave: vi.fn<(enabled: boolean, iface: string) => Promise<KeenDnsCloudData>>(),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

import KeenDnsSection from './KeenDnsSection.svelte';
import source from './KeenDnsSection.svelte?raw';

// CSS-импорт vitest подменяет пустым модулем, поэтому app.css читается с диска.
const appCss = readFileSync(`${process.cwd()}/src/app.css`, 'utf8');

function disc(over: Partial<KeenDNSDiscovery> = {}): KeenDNSDiscovery {
	return {
		state: 'ready',
		enabled: true,
		domain: 'impod.netcraze.pro',
		mode: 'direct',
		cert_ok: true,
		publications: [],
		wan_ip_private: false,
		...over,
	};
}

function cloud(over: Partial<KeenDnsCloudData> = {}): KeenDnsCloudData {
	return {
		enabled: false,
		interface: '',
		status: { enabled: false, active: false, addresses: 0 },
		candidates: [{ iface: 'nwg0', label: 'WARP HEL', up: true }],
		...over,
	};
}

const onretry = vi.fn();

function mount(props: { discovery: KeenDNSDiscovery | null; error?: string }) {
	render(KeenDnsSection, { props: { error: null, onretry, ...props } });
}

const row = (label: string) => screen.getByText(label).closest('.kv-row')!;
const cloudToggle = () => screen.getByRole<HTMLInputElement>('checkbox', { name: m.keendns_cloud_title() });

beforeEach(() => {
	vi.clearAllMocks();
	api.keenDnsCloud.mockResolvedValue(cloud());
});
afterEach(() => cleanup());

describe('KeenDnsSection: сведения KeenDNS', () => {
	it('доменное имя с признаком сертификата и режим', async () => {
		mount({ discovery: disc() });
		expect(row(m.servers_ext_keendns_domain())).toHaveTextContent('impod.netcraze.pro');
		expect(row(m.servers_ext_keendns_domain())).toHaveTextContent(m.servers_ext_keendns_cert_ok());
		expect(row(m.servers_ext_keendns_mode())).toHaveTextContent(m.servers_ext_keendns_mode_direct());
	});

	it('без сертификата признака нет; облачный режим', () => {
		mount({ discovery: disc({ cert_ok: false, mode: 'cloud' }) });
		expect(row(m.servers_ext_keendns_domain())).not.toHaveTextContent(m.servers_ext_keendns_cert_ok());
		expect(row(m.servers_ext_keendns_mode())).toHaveTextContent(m.servers_ext_keendns_mode_cloud());
	});

	it('KeenDNS не настроен — так и сказано, с причиной', () => {
		mount({ discovery: disc({ state: 'unconfigured', domain: '', error_detail: 'no ndns' }) });
		expect(row(m.servers_ext_keendns_domain())).toHaveTextContent(m.servers_ext_keendns_unconfigured());
		expect(screen.getByText('no ndns')).toBeTruthy();
	});

	it('разведка не удалась — плашка с причиной, облако через туннель на месте', async () => {
		mount({ discovery: null, error: 'ndm timeout' });
		expect(screen.getByText(new RegExp(`^${m.servers_ext_keendns_load_error()}`))).toBeTruthy();
		expect(screen.getByText('ndm timeout')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(onretry).toHaveBeenCalledOnce();
		await waitFor(() => expect(cloudToggle().disabled).toBe(false));
	});
});

describe('KeenDnsSection: телефон', () => {
	it('доменное имя переносится, а не вылезает из колонки', () => {
		mount({ discovery: disc() });
		const el = row(m.servers_ext_keendns_domain()).querySelector('.kv-mono');
		expect(ruleFor(appCss, '.kv-mono', el)).toMatch(/overflow-wrap:\s*anywhere/);
	});

	it('переключатель облака и состояние — одной строкой; колонка подписи не шире 40% строки', async () => {
		mount({ discovery: disc() });
		expect(await screen.findByText(m.keendns_cloud_state_off())).toBeTruthy();
		const value = cloudToggle().closest('.kv-value');
		expect(ruleFor(source, '.kd-cloud', value)).toMatch(/flex-wrap:\s*nowrap/);
		expect(ruleFor(appCss, '.kv-row', value!.closest('.kv-row'))).toMatch(
			/grid-template-columns:\s*minmax\(7rem,\s*min\(200px,\s*40%\)\)\s+1fr/,
		);
	});
});

describe('KeenDnsSection: облако через туннель', () => {
	it('включить без туннеля нельзя — просьба выбрать, запроса нет', async () => {
		mount({ discovery: disc() });
		await waitFor(() => expect(cloudToggle().disabled).toBe(false));
		await fireEvent.click(cloudToggle());
		expect(notifications.warning).toHaveBeenCalledWith(m.keendns_cloud_pick_first());
		expect(api.keenDnsCloudSave).not.toHaveBeenCalled();
	});

	it('выбор туннеля при включённом облаке записывается сразу; включение — с подсказкой о переподключении', async () => {
		api.keenDnsCloud.mockResolvedValue(cloud({ enabled: true, interface: '', status: { enabled: true, active: false, addresses: 0 } }));
		api.keenDnsCloudSave.mockResolvedValue(
			cloud({ enabled: true, interface: 'nwg0', status: { enabled: true, active: true, addresses: 3 } }),
		);
		mount({ discovery: disc() });
		await waitFor(() => expect(cloudToggle().disabled).toBe(false));
		await fireEvent.click(screen.getByText(m.keendns_cloud_iface_placeholder()));
		await fireEvent.click(screen.getByRole('option', { name: /WARP HEL/ }));
		await waitFor(() => expect(api.keenDnsCloudSave).toHaveBeenCalledWith(true, 'nwg0'));
		expect(notifications.info).toHaveBeenCalledWith(m.keendns_cloud_reconnect_hint());
		expect(await screen.findByText(m.keendns_cloud_state_active())).toBeTruthy();
		expect(row(m.keendns_cloud_addresses())).toHaveTextContent('3');
	});

	it('выключение записывается; сбой — ошибка и перечитывание', async () => {
		api.keenDnsCloud.mockResolvedValue(cloud({ enabled: true, interface: 'nwg0', status: { enabled: true, active: true, addresses: 1 } }));
		api.keenDnsCloudSave.mockRejectedValue(new Error('ndm busy'));
		mount({ discovery: disc() });
		await waitFor(() => expect(cloudToggle().checked).toBe(true));
		await fireEvent.click(cloudToggle());
		await waitFor(() => expect(api.keenDnsCloudSave).toHaveBeenCalledWith(false, 'nwg0'));
		await waitFor(() =>
			expect(notifications.error).toHaveBeenCalledWith(
				m.failure_action({ action: m.keendns_cloud_save_failed(), reason: m.failure_technical() }),
				{ details: 'ndm busy' },
			),
		);
		expect(api.keenDnsCloud).toHaveBeenCalledTimes(2);
	});

	it('выбор не записался и перечитать не вышло — показан прежний туннель', async () => {
		api.keenDnsCloud.mockResolvedValueOnce(
			cloud({
				enabled: true,
				interface: 'nwg0',
				candidates: [
					{ iface: 'nwg0', label: 'WARP HEL', up: true },
					{ iface: 'nwg1', label: 'NL', up: true },
				],
			}),
		);
		api.keenDnsCloud.mockRejectedValue(new Error('cloud 500'));
		api.keenDnsCloudSave.mockRejectedValue(new Error('ndm busy'));
		mount({ discovery: disc() });
		const picker = () => row(m.keendns_cloud_iface_label()).querySelector('button')!;
		await waitFor(() => expect(picker()).toHaveTextContent('WARP HEL'));
		await fireEvent.click(picker());
		await fireEvent.click(screen.getByRole('option', { name: /NL/ }));
		expect(api.keenDnsCloudSave).toHaveBeenCalledWith(true, 'nwg1');
		await waitFor(() => expect(notifications.error).toHaveBeenCalled());
		await waitFor(() => expect(picker().disabled).toBe(false));
		expect(picker()).toHaveTextContent('WARP HEL');
	});

	it('туннель не подключён — «напрямую»; ошибка облака видна', async () => {
		api.keenDnsCloud.mockResolvedValue(
			cloud({ enabled: true, interface: 'nwg0', status: { enabled: true, active: false, addresses: 0, error: 'no route' } }),
		);
		mount({ discovery: disc() });
		expect(await screen.findByText(m.keendns_cloud_state_fallback())).toBeTruthy();
		expect(screen.getByText('no route')).toBeTruthy();
	});

	it('чтение не удалось — плашка с причиной, не пустое место', async () => {
		api.keenDnsCloud.mockRejectedValue(new Error('cloud 500'));
		mount({ discovery: disc() });
		expect(await screen.findByText('cloud 500')).toBeTruthy();
	});

	it('подсказка keendnsCloud перечитывает состояние', async () => {
		mount({ discovery: disc() });
		await waitFor(() => expect(api.keenDnsCloud).toHaveBeenCalledTimes(1));
		invalidateResource('keendnsCloud');
		await waitFor(() => expect(api.keenDnsCloud).toHaveBeenCalledTimes(2));
	});
});
