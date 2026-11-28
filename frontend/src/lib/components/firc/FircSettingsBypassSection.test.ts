import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { FircExtConfig, FircStatus } from '$lib/types/firc';

const { api } = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return {
		api: new Proxy(fns, {
			get: (t, key: string) => (t[key] ??= vi.fn(async () => ({}))),
		}),
	};
});
vi.mock('$lib/api/client', () => ({ api }));

import FircSettingsBypassSection from './FircSettingsBypassSection.svelte';
import FircSettingsPanel from './FircSettingsPanel.svelte';

const baseStatus: FircStatus = {
	fircdInstalled: true,
	tunvlessInstalled: true,
	running: true,
	selected: true,
	socketPath: '/tmp/firc.sock',
	dnsProxyEndpoint: '[::]:3553',
	inboundPort: 1080,
	tunnelsCount: 0,
	groupsCount: 0,
};

const baseExt = (over: Partial<FircExtConfig> = {}): FircExtConfig => ({
	proxyGroups: [],
	globalTarget: '',
	keenDnsCloud: { enabled: false, cloudHealthCheck: false, proxyGroupId: '', interfaces: [] },
	serverRouting: {
		enabledServers: ['awg_server'],
		awgServer: true,
		wdttServer: false,
		freeTurnServer: false,
		vlessXhttpServer: false,
	},
	...over,
});

describe('FircSettingsBypassSection & Panel integration', () => {
	beforeEach(() => {
		api.fircGetStatus.mockReset();
		api.fircGetDaemonSettings.mockReset();
		api.fircGetExt.mockReset();
		api.fircGetInterfaces.mockReset();
		api.fircGetTunnelsState.mockReset();
		api.fircSaveDaemonSettings.mockReset();
		api.fircSaveExt.mockReset();

		api.fircGetStatus.mockResolvedValue(baseStatus);
		api.fircGetDaemonSettings.mockResolvedValue({ settings: {}, pendingRestart: [] });
		api.fircGetInterfaces.mockResolvedValue([{ id: 'eth3', role: 'wan' }]);
		api.fircGetTunnelsState.mockResolvedValue([]);
	});
	afterEach(() => cleanup());

	it('updates bypass presets, extra ports, subnets, and domains on user input', async () => {
		let cfg = baseExt({ bypassConfigured: true, bypassPresets: ['vowifi'] });
		render(FircSettingsBypassSection, { props: { extConfig: cfg } });

		const vowifi = screen.getByLabelText<HTMLInputElement>(m.firc_settings_bypass_vowifi());
		const l2tp = screen.getByLabelText<HTMLInputElement>(m.firc_settings_bypass_l2tp());
		expect(vowifi.checked).toBe(true);
		expect(l2tp.checked).toBe(false);

		await fireEvent.click(l2tp);
		await fireEvent.input(document.getElementById('firc-bypass-ports') as HTMLInputElement, {
			target: { value: '51820 UDP, 8000-9000 TCP' },
		});
		await fireEvent.input(document.getElementById('firc-bypass-subnets') as HTMLInputElement, {
			target: { value: '192.168.50.0/24, 1.2.3.4' },
		});
		const domainsInp = document.getElementById('firc-bypass-domains') as HTMLInputElement;
		await fireEvent.input(domainsInp, {
			target: { value: '.EPDG.Example.com, operator.net, ' },
		});

		expect(domainsInp.value).toBe('.EPDG.Example.com, operator.net, ');
		expect(cfg.bypassConfigured).toBe(true);
		expect(cfg.bypassPresets).toEqual(['vowifi', 'l2tp']);
		expect(cfg.bypassExtraPorts).toEqual(['51820 UDP', '8000-9000 TCP']);
		expect(cfg.bypassExtraSubnets).toEqual(['192.168.50.0/24', '1.2.3.4']);
		expect(cfg.bypassDomains).toEqual(['epdg.example.com', 'operator.net']);
	});

	it('omits unconfigured bypass fields when saving server routing, and saves explicit bypass config', async () => {
		api.fircGetExt.mockResolvedValue(baseExt());
		api.fircSaveExt.mockImplementation(async (ext: FircExtConfig) => ext);

		render(FircSettingsPanel);
		const portsInp = await screen.findByLabelText<HTMLInputElement>(m.firc_settings_bypass_ports_label());
		expect(portsInp.value).toBe('');

		// Save an unrelated setting (toggle off awg_server in FircSettingsPanel) -> API payload omits bypass*.
		await fireEvent.click(screen.getByTitle(m.firc_settings_srv_remove()));
		await fireEvent.click(screen.getByRole('button', { name: m.firc_settings_save() }));

		await waitFor(() => expect(api.fircSaveExt).toHaveBeenCalledTimes(1));
		const unrelatedPayload = api.fircSaveExt.mock.calls[0][0] as Record<string, unknown>;
		expect('bypassConfigured' in unrelatedPayload).toBe(false);
		expect(unrelatedPayload.bypassPresets).toBeUndefined();
		expect(unrelatedPayload.bypassExtraPorts).toBeUndefined();
		expect(unrelatedPayload.bypassExtraSubnets).toBeUndefined();
		expect(unrelatedPayload.bypassDomains).toBeUndefined();

		// Explicitly toggle VoWiFi + enter domain -> raw text stays un-clobbered while typing, normalized payload saved.
		await fireEvent.click(screen.getByLabelText(m.firc_settings_bypass_vowifi()));
		const domainsInp = screen.getByLabelText<HTMLInputElement>(m.firc_settings_bypass_domains_label());
		await fireEvent.input(domainsInp, {
			target: { value: '.IMS.MNC001.Example.com' },
		});
		expect(domainsInp.value).toBe('.IMS.MNC001.Example.com');
		await fireEvent.click(screen.getByRole('button', { name: m.firc_settings_save() }));

		await waitFor(() => expect(api.fircSaveExt).toHaveBeenCalledTimes(2));
		const savedPayload = api.fircSaveExt.mock.calls[1][0] as FircExtConfig;
		expect(savedPayload.bypassConfigured).toBe(true);
		expect(savedPayload.bypassPresets).toEqual(['vowifi']);
		expect(savedPayload.bypassDomains).toEqual(['ims.mnc001.example.com']);
		expect(domainsInp.value).toBe('ims.mnc001.example.com');
	});
});
