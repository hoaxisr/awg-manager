import type {
	BypassSetStatus,
	CatalogPreset,
	PolicyTunNATSegmentInfo,
	PolicyTunNATPreview,
	RouterPolicy,
	RouterStagingStatusResponse,
	SingboxGeositesData,
	SingboxProxiesListResponse,
	SingboxProxiesSelectRequest,
	SingboxProxiesTestRequest,
	SingboxProxiesTestResponse,
	SingboxRouterDNSChainPreset,
	SingboxRouterDNSGlobals,
	SingboxRouterCoverageSnapshot,
	SingboxRouterDNSLookupResult,
	SingboxRouterDNSRewrite,
	SingboxRouterDNSRule,
	SingboxRouterDNSServer,
	SingboxRouterInspectDNSRequest,
	SingboxRouterInspectDNSResult,
	SingboxRouterInspectProgress,
	SingboxRouterInspectRequest,
	SingboxRouterInspectResult,
	SingboxRouterOutbound,
	SingboxDesyncProbeResult,
	SingboxDesyncDiagnostics,
	SingboxDesync2Profile,
	SingboxDesyncProfile,
	SingboxDesyncScanSet,
	SingboxDesyncScanState,
	SingboxRouterPreset,
	SingboxRouterRule,
	SingboxRouterRuleSet,
	SingboxRouterSettings,
	SingboxRouterStatus,
	SingboxRouterWANInterface
} from '$lib/types';
import { sanitizeDnsServerForApi } from '$lib/utils/dnsServerDetour';
import { ApiEntryChangedError, apiErrorCode, type IndexedList } from './clientCore';
import { SingboxClient } from './clientSingbox';

export class SbRouterClient extends SingboxClient {
	/**
	 * Правка строки по номеру. expected — запись, какой её видит панель: сервер
	 * сверяет её с текущей под этим номером и при несовпадении не меняет ничего.
	 */
	private async editEntry<T>(endpoint: string, body: { expected: unknown; [field: string]: unknown }): Promise<T> {
		try {
			return await this.request<T>(endpoint, { method: 'POST', body: JSON.stringify(body) });
		} catch (e) {
			if (apiErrorCode(e) !== 'ENTRY_CHANGED') throw e;
			this.onEntryChanged?.(endpoint.startsWith('/singbox/fakeip/') ? 'fakeip' : 'router');
			throw new ApiEntryChangedError();
		}
	}

	// ─────────────────────────────────────────────
	// #region Sing-box Router (TProxy routing engine)
	// ─────────────────────────────────────────────

	// singboxRouterStatus() already returns the full status (see
	// SingboxRouterStatus) — no separate getFakeipStatus is needed.
	async singboxRouterStatus(): Promise<SingboxRouterStatus> {
		return this.request('/singbox/router/status');
	}

	async singboxRouterSwitchMode(mode: 'off' | 'tproxy' | 'fakeip-tun' | 'policy-tun'): Promise<void> {
		await this.request('/singbox/router/mode', { method: 'POST', body: JSON.stringify({ mode }) });
	}

	/**
	 * Сегменты роутера с текущим режимом NAT — предпоказ «что изменится» за
	 * тумблером source-preserve в policy-tun.
	 */
	async getPolicyTunNATPreview(): Promise<PolicyTunNATPreview> {
		return this.request('/singbox/router/policy-tun/nat-preview');
	}

	async singboxRouterGetSettings(): Promise<SingboxRouterSettings> {
		return this.request('/singbox/router/settings');
	}

	async singboxRouterPutSettings(settings: SingboxRouterSettings): Promise<void> {
		await this.request('/singbox/router/settings', {
			method: 'PUT',
			body: JSON.stringify(settings),
		});
	}

	async singboxRouterListRules(): Promise<SingboxRouterRule[]> {
		return this.request('/singbox/router/rules/list');
	}

	async singboxRouterAddRule(rule: SingboxRouterRule): Promise<void> {
		await this.request('/singbox/router/rules/add', {
			method: 'POST',
			body: JSON.stringify(rule),
		});
	}

	async singboxRouterUpdateRule(index: number, rule: SingboxRouterRule, expected: SingboxRouterRule): Promise<void> {
		await this.editEntry('/singbox/router/rules/update', { index, rule, expected });
	}

	async singboxRouterDeleteRule(index: number, expected: SingboxRouterRule): Promise<void> {
		await this.editEntry('/singbox/router/rules/delete', { index, expected });
	}

	async singboxRouterMoveRule(from: number, to: number, expected: SingboxRouterRule): Promise<void> {
		await this.editEntry('/singbox/router/rules/move', { from, to, expected });
	}

	async singboxRouterBulkOutbound(indices: number[], outbound: string, expected: SingboxRouterRule[]): Promise<{ updated: number }> {
		return this.editEntry('/singbox/router/rules/bulk-outbound', { indices, outbound, expected });
	}

	async singboxRouterBulkDetour(tags: string[], downloadDetour: string): Promise<{ updated: number }> {
		return this.request('/singbox/router/rulesets/bulk-detour', {
			method: 'POST',
			body: JSON.stringify({ tags, downloadDetour }),
		});
	}

	async singboxRouterListRuleSets(): Promise<SingboxRouterRuleSet[]> {
		return this.request('/singbox/router/rulesets/list');
	}

	/**
	 * Снимок индекса покрытия по наборам: в ответе есть skipped_rule_sets —
	 * наборы, не влезшие в потолок памяти (в покрытии они не учитываются).
	 */
	async singboxRouterIndexedSnapshot(tags: string[]): Promise<SingboxRouterCoverageSnapshot> {
		return this.request('/singbox/router/rulesets/indexed-snapshot', {
			method: 'POST',
			body: JSON.stringify({ tags }),
		});
	}

	async singboxRouterDatRuleSetURL(kind: 'geosite' | 'geoip', tags: string[]): Promise<{ url: string }> {
		const q = new URLSearchParams({ kind });
		for (const t of tags) {
			q.append('tag', t);
		}
		return this.request(`/singbox/router/rulesets/dat-url?${q.toString()}`);
	}

	async singboxRouterAddRuleSet(rs: SingboxRouterRuleSet): Promise<void> {
		await this.request('/singbox/router/rulesets/add', {
			method: 'POST',
			body: JSON.stringify(rs),
		});
	}

	async singboxRouterUpdateRuleSet(tag: string, rs: SingboxRouterRuleSet): Promise<void> {
		await this.request('/singbox/router/rulesets/update', {
			method: 'POST',
			body: JSON.stringify({ tag, ruleSet: rs }),
		});
	}

	async singboxRouterDeleteRuleSet(tag: string, force = false): Promise<void> {
		await this.request('/singbox/router/rulesets/delete', {
			method: 'POST',
			body: JSON.stringify({ tag, force }),
		});
	}

	async singboxRouterListOutbounds(): Promise<SingboxRouterOutbound[]> {
		return this.request('/singbox/router/outbounds/list');
	}

	async singboxRouterAddOutbound(o: SingboxRouterOutbound): Promise<void> {
		await this.request('/singbox/router/outbounds/add', {
			method: 'POST',
			body: JSON.stringify(o),
		});
	}

	async singboxRouterUpdateOutbound(tag: string, o: SingboxRouterOutbound): Promise<void> {
		await this.request('/singbox/router/outbounds/update', {
			method: 'POST',
			body: JSON.stringify({ tag, outbound: o }),
		});
	}

	async singboxRouterDeleteOutbound(tag: string, force = false): Promise<void> {
		await this.request('/singbox/router/outbounds/delete', {
			method: 'POST',
			body: JSON.stringify({ tag, force }),
		}).catch((e) => this.rethrowReferenced(e, tag));
	}

	async singboxRouterDesyncProbe(
		outbound: SingboxRouterOutbound,
		target: string,
		protocol: 'tls' | 'http',
	): Promise<SingboxDesyncProbeResult> {
		return this.request('/singbox/router/desync/probe', {
			method: 'POST',
			body: JSON.stringify({ outbound, target, protocol }),
		});
	}

	async singboxRouterDesyncProfiles(): Promise<SingboxDesyncProfile[]> {
		return this.request('/singbox/router/desync/profiles');
	}

	/** 412 DESYNC2_UNSUPPORTED — ядро без desync2. */
	async singboxRouterDesync2Profiles(): Promise<SingboxDesync2Profile[]> {
		return this.request('/singbox/router/desync2/profiles');
	}

	async singboxRouterDesyncScanState(): Promise<SingboxDesyncScanState> {
		return this.request('/singbox/router/desync/scan');
	}

	async singboxRouterDesyncScanStart(
		outbound: SingboxRouterOutbound,
		target: string,
		protocol: 'tls' | 'http',
		set: SingboxDesyncScanSet,
	): Promise<SingboxDesyncScanState> {
		return this.request('/singbox/router/desync/scan', {
			method: 'POST',
			body: JSON.stringify({ outbound, target, protocol, set }),
		});
	}

	async singboxRouterDesyncScanStop(): Promise<SingboxDesyncScanState> {
		return this.request('/singbox/router/desync/scan', { method: 'DELETE' });
	}

	// Clash API awgm-box через ClashProxy — ответ без конверта. null — outbound
	// в работающем sing-box не найден (404: не сохранён или слот не применён;
	// 502: sing-box не запущен, ClashProxy не достучался).
	async singboxDesyncDiagnostics(tag: string, clear = false): Promise<SingboxDesyncDiagnostics | null> {
		const r = await fetch(`${this.baseUrl}/singbox/clash/desync?outbound=${encodeURIComponent(tag)}`, {
			method: clear ? 'DELETE' : 'GET',
			credentials: 'same-origin',
			signal: this.abortController.signal,
		});
		if (r.status === 404 || r.status === 502) return null;
		if (!r.ok) throw new Error(`clash /desync: HTTP ${r.status}`);
		const body = (await r.json()) as { outbounds?: Record<string, SingboxDesyncDiagnostics> };
		return body.outbounds?.[tag] ?? null;
	}

	async singboxRouterListProxies(): Promise<SingboxProxiesListResponse> {
		return this.request<SingboxProxiesListResponse>('/singbox/router/proxies/list');
	}

	async singboxRouterListGeosites(refresh = false): Promise<SingboxGeositesData> {
		return this.request<SingboxGeositesData>(
			`/singbox/router/geosites/list${refresh ? '?refresh=1' : ''}`,
		);
	}

	async singboxRouterSelectProxy(req: SingboxProxiesSelectRequest): Promise<void> {
		await this.request<unknown>('/singbox/router/proxies/select', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async singboxRouterTestProxy(req: SingboxProxiesTestRequest): Promise<SingboxProxiesTestResponse> {
		return this.request<SingboxProxiesTestResponse>('/singbox/router/proxies/test', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async singboxRouterListPresets(): Promise<SingboxRouterPreset[]> {
		return this.request('/singbox/router/presets/list');
	}

	async listPresets(): Promise<{ presets: CatalogPreset[] }> {
		const payload = await this.request<{ presets?: CatalogPreset[] } | undefined>('/presets');
		return {
			presets: Array.isArray(payload?.presets) ? payload.presets : [],
		};
	}

	async singboxRouterApplyPreset(id: string, outbound: string, label?: string): Promise<void> {
		await this.request('/singbox/router/presets/apply', {
			method: 'POST',
			body: JSON.stringify({ id, outbound, label }),
		});
	}

	async singboxRouterListPolicies(): Promise<RouterPolicy[]> {
		return this.request<RouterPolicy[]>('/singbox/router/policies');
	}

	async singboxRouterCreatePolicy(description?: string): Promise<RouterPolicy> {
		return this.request<RouterPolicy>('/singbox/router/policies', {
			method: 'POST',
			body: JSON.stringify({ description: description ?? 'awgm-router' }),
		});
	}

	async singboxRouterListWANInterfaces(): Promise<SingboxRouterWANInterface[]> {
		return this.request<SingboxRouterWANInterface[]>('/singbox/router/wan-interfaces');
	}

	// Включая уже занятые outbound'ами: какие прятать, решает пикер
	// (directBindChoices), подписки и туннели делят их свободно.
	async singboxRouterListBindableInterfaces(): Promise<SingboxRouterWANInterface[]> {
		return this.request<SingboxRouterWANInterface[]>('/singbox/router/bindable-interfaces');
	}

	async singboxRouterListDNSServers(): Promise<SingboxRouterDNSServer[]> {
		return this.request<SingboxRouterDNSServer[]>('/singbox/router/dns/servers/list');
	}

	async singboxRouterLookupDNSServer(server: string, port: number | '', serverName = ''): Promise<SingboxRouterDNSLookupResult> {
		const query = new URLSearchParams({ server });
		if (port !== '') query.set('server_port', String(port));
		if (serverName.trim()) query.set('server_name', serverName.trim());
		return this.request(`/singbox/router/dns/servers/lookup?${query}`);
	}

	async singboxRouterAddDNSServer(server: SingboxRouterDNSServer): Promise<void> {
		const payload = sanitizeDnsServerForApi(server);
		await this.request('/singbox/router/dns/servers/add', {
			method: 'POST',
			body: JSON.stringify(payload),
		});
	}

	async singboxRouterUpdateDNSServer(tag: string, server: SingboxRouterDNSServer): Promise<void> {
		const payload = sanitizeDnsServerForApi(server);
		await this.request('/singbox/router/dns/servers/update', {
			method: 'POST',
			body: JSON.stringify({ tag, server: payload }),
		});
	}

	async singboxRouterDeleteDNSServer(tag: string, force = false): Promise<void> {
		await this.request('/singbox/router/dns/servers/delete', {
			method: 'POST',
			body: JSON.stringify({ tag, force }),
		});
	}

	async singboxRouterListDNSRules(): Promise<SingboxRouterDNSRule[]> {
		return this.request('/singbox/router/dns/rules/list');
	}

	async singboxRouterAddDNSRule(rule: SingboxRouterDNSRule): Promise<void> {
		await this.request('/singbox/router/dns/rules/add', {
			method: 'POST',
			body: JSON.stringify(rule),
		});
	}

	async singboxRouterUpdateDNSRule(index: number, rule: SingboxRouterDNSRule, expected: SingboxRouterDNSRule): Promise<void> {
		await this.editEntry('/singbox/router/dns/rules/update', { index, rule, expected });
	}

	async singboxRouterDeleteDNSRule(index: number, expected: SingboxRouterDNSRule): Promise<void> {
		await this.editEntry('/singbox/router/dns/rules/delete', { index, expected });
	}

	async singboxRouterMoveDNSRule(from: number, to: number, expected: SingboxRouterDNSRule): Promise<void> {
		await this.editEntry('/singbox/router/dns/rules/move', { from, to, expected });
	}

	async singboxRouterMoveDNSServer(from: number, to: number, expected: SingboxRouterDNSServer): Promise<void> {
		await this.editEntry('/singbox/router/dns/servers/move', { from, to, expected });
	}

	async singboxRouterListDNSRewrites(): Promise<SingboxRouterDNSRewrite[]> {
		return this.request('/singbox/router/dns/rewrites/list');
	}

	async singboxRouterAddDNSRewrite(rewrite: SingboxRouterDNSRewrite): Promise<void> {
		await this.request('/singbox/router/dns/rewrites/add', {
			method: 'POST',
			body: JSON.stringify(rewrite),
		});
	}

	async singboxRouterUpdateDNSRewrite(index: number, rewrite: SingboxRouterDNSRewrite, expected: SingboxRouterDNSRewrite): Promise<void> {
		await this.editEntry('/singbox/router/dns/rewrites/update', { index, rewrite, expected });
	}

	async singboxRouterDeleteDNSRewrite(index: number, expected: SingboxRouterDNSRewrite): Promise<void> {
		await this.editEntry('/singbox/router/dns/rewrites/delete', { index, expected });
	}

	async singboxRouterMoveDNSRewrite(from: number, to: number, expected: SingboxRouterDNSRewrite): Promise<void> {
		await this.editEntry('/singbox/router/dns/rewrites/move', { from, to, expected });
	}

	async singboxRouterGetDNSGlobals(): Promise<SingboxRouterDNSGlobals> {
		return this.request('/singbox/router/dns/globals');
	}

	async singboxRouterPutDNSGlobals(globals: SingboxRouterDNSGlobals): Promise<void> {
		await this.request('/singbox/router/dns/globals', {
			method: 'PUT',
			body: JSON.stringify(globals),
		});
	}

	async singboxRouterGetDNSChainPreset(): Promise<SingboxRouterDNSChainPreset> {
		return this.request('/singbox/router/dns/chain-preset');
	}

	async singboxRouterSetDNSChainPreset(preset: SingboxRouterDNSChainPreset): Promise<void> {
		await this.request('/singbox/router/dns/chain-preset', {
			method: 'POST',
			body: JSON.stringify(preset),
		});
	}

	async singboxRouterPutRouteFinal(final: string): Promise<void> {
		await this.request('/singbox/router/route/final', {
			method: 'POST',
			body: JSON.stringify({ final }),
		});
	}

	async singboxRouterInspectRoute(
		req: SingboxRouterInspectRequest,
	): Promise<SingboxRouterInspectResult> {
		return this.request('/singbox/router/inspect', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async singboxRouterInspectDNS(
		req: SingboxRouterInspectDNSRequest,
	): Promise<SingboxRouterInspectDNSResult> {
		return this.request('/singbox/router/inspect-dns', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	singboxRouterInspectRouteStream(
		req: SingboxRouterInspectRequest,
		handlers: {
			onProgress: (progress: SingboxRouterInspectProgress) => void;
			onResult: (result: SingboxRouterInspectResult) => void;
			onInspectError: (message: string) => void;
			onError: (message: string) => void;
		},
	): EventSource {
		const qs = new URLSearchParams();
		qs.set('domain', req.domain);
		if (typeof req.port === 'number') qs.set('port', String(req.port));
		if (req.protocol) qs.set('protocol', req.protocol);
		const es = new EventSource(`${this.baseUrl}/singbox/router/inspect/stream?${qs.toString()}`);
		es.addEventListener('progress', (e) => {
			try {
				const payload = JSON.parse((e).data);
				if (payload?.progress) handlers.onProgress(payload.progress as SingboxRouterInspectProgress);
			} catch {}
		});
		es.addEventListener('result', (e) => {
			try {
				const payload = JSON.parse((e).data);
				if (payload?.result) handlers.onResult(payload.result as SingboxRouterInspectResult);
			} catch (err) {
				handlers.onError(err instanceof Error ? err.message : 'Invalid stream result');
			}
			es.close();
		});
		es.addEventListener('inspect-error', (e) => {
			try {
				const payload = JSON.parse((e).data);
				handlers.onInspectError(String(payload?.error ?? 'Inspect failed'));
			} catch {
				handlers.onInspectError('Inspect failed');
			}
			es.close();
		});
		es.addEventListener('error', () => {
			handlers.onError('Stream connection lost');
			es.close();
		});
		return es;
	}

	async singboxRouterStagingStatus(): Promise<RouterStagingStatusResponse> {
		return this.request('/singbox/router/staging');
	}

	async singboxRouterStagingApply(): Promise<void> {
		await this.request('/singbox/router/staging/apply', {
			method: 'POST',
		});
	}

	async singboxRouterStagingDiscard(): Promise<void> {
		await this.request('/singbox/router/staging/discard', {
			method: 'POST',
		});
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Geoip bypass set (AWGM-BYPASS)
	// ─────────────────────────────────────────────

	async singboxRouterBypassSetStatus(): Promise<BypassSetStatus> {
		return this.request('/singbox/router/bypass-set/status');
	}

	/** Ставит пакет ipset; отвечает свежим статусом набора. */
	async singboxRouterBypassSetInstallDeps(): Promise<BypassSetStatus> {
		return this.request('/singbox/router/bypass-set/install-deps', { method: 'POST' });
	}

	/** Ставит conntrack-tools; отвечает свежим статусом набора. */
	async singboxRouterBypassSetInstallConntrack(): Promise<BypassSetStatus> {
		return this.request('/singbox/router/bypass-set/install-conntrack', { method: 'POST' });
	}

	// #endregion


	// #region FakeIP config CRUD

	async singboxFakeIPListDNSServers(): Promise<SingboxRouterDNSServer[]> {
		return this.request<SingboxRouterDNSServer[]>('/singbox/fakeip/config/dns/servers/list');
	}

	async singboxFakeIPAddDNSServer(server: SingboxRouterDNSServer): Promise<void> {
		const payload = sanitizeDnsServerForApi(server);
		await this.request('/singbox/fakeip/config/dns/servers/add', {
			method: 'POST',
			body: JSON.stringify(payload),
		});
	}

	async singboxFakeIPUpdateDNSServer(tag: string, server: SingboxRouterDNSServer): Promise<void> {
		const payload = sanitizeDnsServerForApi(server);
		await this.request('/singbox/fakeip/config/dns/servers/update', {
			method: 'POST',
			body: JSON.stringify({ tag, server: payload }),
		});
	}

	async singboxFakeIPDeleteDNSServer(tag: string, force = false): Promise<void> {
		await this.request('/singbox/fakeip/config/dns/servers/delete', {
			method: 'POST',
			body: JSON.stringify({ tag, force }),
		});
	}

	async singboxFakeIPMoveDNSServer(from: number, to: number, expected: SingboxRouterDNSServer): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/dns/servers/move', { from, to, expected });
	}

	async singboxFakeIPListDNSRules(): Promise<SingboxRouterDNSRule[]> {
		return this.request('/singbox/fakeip/config/dns/rules/list');
	}

	async singboxFakeIPAddDNSRule(rule: SingboxRouterDNSRule): Promise<void> {
		await this.request('/singbox/fakeip/config/dns/rules/add', {
			method: 'POST',
			body: JSON.stringify(rule),
		});
	}

	async singboxFakeIPUpdateDNSRule(index: number, rule: SingboxRouterDNSRule, expected: SingboxRouterDNSRule): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/dns/rules/update', { index, rule, expected });
	}

	async singboxFakeIPDeleteDNSRule(index: number, expected: SingboxRouterDNSRule): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/dns/rules/delete', { index, expected });
	}

	async singboxFakeIPMoveDNSRule(from: number, to: number, expected: SingboxRouterDNSRule): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/dns/rules/move', { from, to, expected });
	}

	async singboxFakeIPGetDNSGlobals(): Promise<SingboxRouterDNSGlobals> {
		return this.request('/singbox/fakeip/config/dns/globals');
	}

	async singboxFakeIPSetDNSGlobals(globals: SingboxRouterDNSGlobals): Promise<void> {
		await this.request('/singbox/fakeip/config/dns/globals', {
			method: 'PUT',
			body: JSON.stringify(globals),
		});
	}

	async singboxFakeIPListRules(): Promise<SingboxRouterRule[]> {
		return this.request('/singbox/fakeip/config/rules/list');
	}

	async singboxFakeIPAddRule(rule: SingboxRouterRule): Promise<void> {
		await this.request('/singbox/fakeip/config/rules/add', {
			method: 'POST',
			body: JSON.stringify(rule),
		});
	}

	async singboxFakeIPUpdateRule(index: number, rule: SingboxRouterRule, expected: SingboxRouterRule): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/rules/update', { index, rule, expected });
	}

	async singboxFakeIPDeleteRule(index: number, expected: SingboxRouterRule): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/rules/delete', { index, expected });
	}

	async singboxFakeIPMoveRule(from: number, to: number, expected: SingboxRouterRule): Promise<void> {
		await this.editEntry('/singbox/fakeip/config/rules/move', { from, to, expected });
	}

	async singboxFakeIPBulkOutbound(indices: number[], outbound: string, expected: SingboxRouterRule[]): Promise<{ updated: number }> {
		return this.editEntry('/singbox/fakeip/config/rules/bulk-outbound', { indices, outbound, expected });
	}

	async singboxFakeIPBulkDetour(tags: string[], downloadDetour: string): Promise<{ updated: number }> {
		return this.request('/singbox/fakeip/config/rulesets/bulk-detour', {
			method: 'POST',
			body: JSON.stringify({ tags, downloadDetour }),
		});
	}

	async singboxFakeIPSetRouteFinal(final: string): Promise<void> {
		await this.request('/singbox/fakeip/config/route/final', {
			method: 'POST',
			body: JSON.stringify({ final }),
		});
	}

	async singboxFakeIPListRuleSets(): Promise<SingboxRouterRuleSet[]> {
		return this.request('/singbox/fakeip/config/rulesets/list');
	}

	async singboxFakeIPAddRuleSet(rs: SingboxRouterRuleSet): Promise<void> {
		await this.request('/singbox/fakeip/config/rulesets/add', {
			method: 'POST',
			body: JSON.stringify(rs),
		});
	}

	async singboxFakeIPUpdateRuleSet(tag: string, rs: SingboxRouterRuleSet): Promise<void> {
		await this.request('/singbox/fakeip/config/rulesets/update', {
			method: 'POST',
			body: JSON.stringify({ tag, ruleSet: rs }),
		});
	}

	async singboxFakeIPDeleteRuleSet(tag: string, force = false): Promise<void> {
		await this.request('/singbox/fakeip/config/rulesets/delete', {
			method: 'POST',
			body: JSON.stringify({ tag, force }),
		});
	}

	async singboxFakeIPListOutbounds(): Promise<SingboxRouterOutbound[]> {
		return this.request('/singbox/fakeip/config/outbounds/list');
	}

	async singboxFakeIPAddOutbound(o: SingboxRouterOutbound): Promise<void> {
		await this.request('/singbox/fakeip/config/outbounds/add', {
			method: 'POST',
			body: JSON.stringify(o),
		});
	}

	async singboxFakeIPUpdateOutbound(tag: string, o: SingboxRouterOutbound): Promise<void> {
		await this.request('/singbox/fakeip/config/outbounds/update', {
			method: 'POST',
			body: JSON.stringify({ tag, outbound: o }),
		});
	}

	async singboxFakeIPDeleteOutbound(tag: string, force = false): Promise<void> {
		await this.request('/singbox/fakeip/config/outbounds/delete', {
			method: 'POST',
			body: JSON.stringify({ tag, force }),
		}).catch((e) => this.rethrowReferenced(e, tag));
	}

	// #endregion

}
