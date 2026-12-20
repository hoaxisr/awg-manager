import { m } from '$lib/i18n';
import type {
	AuthStatus,
	BootStatus,
	ChangelogEntry,
	ConnectionsResponse,
	ConnectivityResult,
	DiagEvent,
	DiagnosticsStatus,
	DnsCheckStartResponse,
	DnsProxyInfo,
	DownloadOutbound,
	DownloadRoute,
	ForeignIfaceCandidate,
	GeoFileEntry,
	GeoTag,
	IPCheckService,
	IPResult,
	IpInspectResult,
	LoginMethod,
	LoginResult,
	LogsResponse,
	McpKey,
	McpKeyCreated,
	MonitoringSnapshot,
	ObfuscatorInstallStatus,
	ObfuscatorSubsystem,
	RouterInterface,
	ServerListenChangeResult,
	ServerListenState,
	Settings,
	SettingsPatch,
	SignatureCaptureResult,
	SignatureGenerateResult,
	SpeedTestInfo,
	SpeedTestResult,
	SystemInfo,
	TerminalStatus,
	UpdateInfo,
	UpdateSnapshotsData,
	WANInterface,
	WANStatus,
	SystemFileRoot,
	SystemFileEntry,
	FileSystemScriptStatus,
	SystemServiceItem,
	SystemOpkgPackage,
	SystemPortBinding,
	SystemCpuCore,
	SystemMemoryInfo,
	SystemProcessItem,
	SystemProcSummary,
	SystemProcSnapshot,
} from '$lib/types';
import { readDiagnosticsSanitizedPreference } from './clientCore';
import { TunnelsClient } from './clientTunnels';

// Типы объявлены в $lib/types/systemTools; здесь — реэкспорт для кода,
// который импортирует их из клиента.
export type {
	SystemFileRoot,
	SystemFileEntry,
	FileSystemScriptStatus,
	SystemServiceItem,
	SystemOpkgPackage,
	SystemPortBinding,
	SystemCpuCore,
	SystemMemoryInfo,
	SystemProcessItem,
	SystemProcSummary,
	SystemProcSnapshot,
} from '$lib/types';

export class SystemClient extends TunnelsClient {
	// ─────────────────────────────────────────────
	// #region Testing — IP check, connectivity, speed
	// ─────────────────────────────────────────────

	async checkIP(id: string, serviceURL?: string): Promise<IPResult> {
		let url = `/test/ip?id=${encodeURIComponent(id)}`;
		if (serviceURL) url += `&service=${encodeURIComponent(serviceURL)}`;
		return this.request(url);
	}

	async getIPCheckServices(): Promise<IPCheckService[]> {
		return this.request('/test/ip/services');
	}

	async checkConnectivity(id: string): Promise<ConnectivityResult> {
		return this.request(`/test/connectivity?id=${encodeURIComponent(id)}`);
	}

	async getSpeedTestInfo(): Promise<SpeedTestInfo> {
		return this.request('/test/speed/servers');
	}

	speedTestStream(
		id: string, server: string, port: number, direction: 'download' | 'upload',
		onInterval: (data: { second: number; bandwidth: number }) => void,
		onResult: (result: SpeedTestResult) => void,
		onError: (error: string) => void
	): EventSource {
		const url = `${this.baseUrl}/test/speed/stream?id=${encodeURIComponent(id)}&server=${encodeURIComponent(server)}&port=${port}&direction=${direction}`;
		const es = new EventSource(url);
		es.addEventListener('interval', (e) => { onInterval(JSON.parse(e.data)); });
		es.addEventListener('result', (e) => { onResult(JSON.parse(e.data)); es.close(); });
		es.addEventListener('error', (e) => {
			if (e instanceof MessageEvent) {
				onError(e.data);
			} else {
				onError(m.api_connection_lost());
			}
			es.close();
		});
		return es;
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region System — info, WAN, interfaces
	// ─────────────────────────────────────────────

	async getSystemInfo(): Promise<SystemInfo> {
		return this.request('/system/info');
	}

	async restartDaemon(): Promise<void> {
		await this.request('/system/restart', { method: 'POST' });
	}

	async getGeoFiles(): Promise<GeoFileEntry[]> {
		return this.request('/geo/files');
	}

	async listDownloadOutbounds(): Promise<DownloadOutbound[]> {
		return this.request('/download/outbounds');
	}

	async addGeoFile(type: 'geosite' | 'geoip', url: string, route?: DownloadRoute): Promise<GeoFileEntry> {
		return this.request('/geo/files/add', {
			method: 'POST',
			body: JSON.stringify({ type, url, route }),
		});
	}

	async deleteGeoFile(path: string): Promise<void> {
		await this.request(`/geo/files/delete?path=${encodeURIComponent(path)}`, { method: 'DELETE' });
	}

	async updateGeoFile(path?: string, route?: DownloadRoute): Promise<{ updated: number; partial?: boolean; error?: string }> {
		return this.request('/geo/files/update', {
			method: 'POST',
			body: JSON.stringify({ path: path || '', route }),
		});
	}

	async getGeoTags(path: string): Promise<GeoTag[]> {
		return this.request(`/geo/tags?path=${encodeURIComponent(path)}`);
	}

	async expandGeoTag(
		kind: 'geosite' | 'geoip',
		tag: string,
	): Promise<{ lines: string[]; path: string; count: number }> {
		const q = new URLSearchParams({ kind, tag });
		return this.request(`/geo/expand?${q.toString()}`);
	}

	async getWANInterfaces(): Promise<WANInterface[]> {
		return this.request('/system/wan-interfaces');
	}

	async getAllInterfaces(): Promise<RouterInterface[]> {
		return this.request('/system/all-interfaces');
	}

	// ── HTTP-listen (живая смена порта/интерфейсов веб-интерфейса) ──

	async serverListenState(): Promise<ServerListenState> {
		return this.request('/server/listen');
	}

	async serverListenChange(port: number, interfaces: string[]): Promise<ServerListenChangeResult> {
		return this.request('/server/listen/change', {
			method: 'POST',
			body: JSON.stringify({ port, interfaces }),
		});
	}

	async serverListenConfirm(token: string): Promise<void> {
		await this.request('/server/listen/confirm', {
			method: 'POST',
			body: JSON.stringify({ token }),
		});
	}

	async getWANStatus(): Promise<WANStatus> {
		return this.request('/wan/status');
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Updates
	// ─────────────────────────────────────────────

	async checkUpdate(force = false): Promise<UpdateInfo> {
		const query = force ? '?force=true' : '';
		return this.request(`/system/update/check${query}`);
	}

	async applyUpdate(): Promise<{ status: string }> {
		return this.request('/system/update/apply', { method: 'POST' });
	}

	async getUpdateChangelog(from: string, to: string): Promise<{ entries: ChangelogEntry[] }> {
		const parts = [`to=${encodeURIComponent(to)}`];
		// Omit `from` for the current minor line up to `to` (2.11.0…2.11.2 on 2.11.2+r70).
		if (from) parts.push(`from=${encodeURIComponent(from)}`);
		return this.request(`/system/update/changelog?${parts.join('&')}`);
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Settings
	// ─────────────────────────────────────────────

	async getSettings(): Promise<Settings> {
		return this.request('/settings/get');
	}

	async updateSettings(patch: SettingsPatch): Promise<Settings> {
		const updated = await this.request<Settings>('/settings/update', {
			method: 'POST',
			body: JSON.stringify(patch)
		});
		// Prism mock is stateless: it often returns schema examples instead of
		// echoing persisted values. In mock-dev mode keep UI controls usable by
		// merging the patch into current settings snapshot — by field at every
		// level, as the backend does (pingCheck.defaults included).
		if (this.isMockDevMode()) {
			const current = await this.getSettings().catch(() => ({} as Settings));
			const isObj = (x: unknown): x is Record<string, unknown> =>
				!!x && typeof x === 'object' && !Array.isArray(x);
			const merge = (base: unknown, p: unknown): unknown =>
				isObj(base) && isObj(p)
					? Object.fromEntries([...new Set([...Object.keys(base), ...Object.keys(p)])].map((k) =>
						[k, k in p ? merge(base[k], p[k]) : base[k]]))
					: p;
			return merge(current, patch) as Settings;
		}
		return updated;
	}

	async regenerateApiKey(): Promise<Settings> {
		return this.request('/settings/regenerate-api-key', { method: 'POST' });
	}

	// Выключатель ядро/процесс Phobos-релея — отдельной ручкой: общий
	// /settings/update поле не пишет (устаревшее тело с другой вкладки
	// снимало бы срабатывание сторожа).
	async setObfuscatorRelay(process: boolean): Promise<Settings> {
		return this.request('/settings/obfuscator-relay', { method: 'POST', body: JSON.stringify({ process }) });
	}

	async obfuscatorInstallStatus(subsystem: ObfuscatorSubsystem): Promise<ObfuscatorInstallStatus> {
		return this.request<ObfuscatorInstallStatus>(`/obfuscator/install/status?subsystem=${subsystem}`);
	}

	async obfuscatorInstall(subsystem: ObfuscatorSubsystem): Promise<void> {
		await this.request('/obfuscator/install', { method: 'POST', body: JSON.stringify({ subsystem }) });
	}

	/** Снять бинарь. Отклоняется, пока есть туннели с этим обфускатором. */
	async obfuscatorUninstall(subsystem: ObfuscatorSubsystem): Promise<void> {
		await this.request('/obfuscator/install/uninstall', { method: 'POST', body: JSON.stringify({ subsystem }) });
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region MCP keys
	// ─────────────────────────────────────────────

	async getMcpKeys(): Promise<McpKey[]> {
		const data = await this.request<{ keys: McpKey[] }>('/mcp/keys');
		return data.keys ?? [];
	}

	async createMcpKey(name: string, readOnly = false): Promise<McpKeyCreated> {
		return this.request('/mcp/keys/create', { method: 'POST', body: JSON.stringify({ name, readOnly }) });
	}

	async revokeMcpKey(id: string): Promise<void> {
		await this.request('/mcp/keys/revoke', { method: 'POST', body: JSON.stringify({ id }) });
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Auth — login, logout, status
	// ─────────────────────────────────────────────

	async login(login: string, password: string, method: LoginMethod): Promise<LoginResult> {
		const url = `${this.baseUrl}/auth/login`;
		const response = await fetch(url, {
			method: 'POST',
			credentials: 'same-origin',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ login, password, method })
		});

		let data: (LoginResult & { error?: unknown; message?: string }) | null = null;
		try {
			data = await response.json();
		} catch {
			// Non-JSON body (gateway page etc.) — fall through to status-based message.
		}
		if (!response.ok || !data || data.error) {
			// Показываем сообщение бэкенда как есть (401 «неверный логин…»,
			// 429 «слишком много попыток…»), не подменяя его generic-текстом.
			const fallback =
				response.status === 429
					? m.api_too_many_login_attempts()
					: m.api_auth_error();
			throw new Error(data?.message || fallback);
		}
		return data;
	}

	async logout(): Promise<void> {
		await fetch(`${this.baseUrl}/auth/logout`, {
			method: 'POST',
			credentials: 'same-origin'
		});
	}

	async getAuthStatus(): Promise<AuthStatus> {
		const response = await fetch(`${this.baseUrl}/auth/status`, {
			credentials: 'same-origin'
		});
		if (!response.ok) {
			return { authenticated: false };
		}
		return response.json();
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Boot status (public, direct JSON)
	// ─────────────────────────────────────────────

	async getBootStatus(): Promise<BootStatus> {
		const response = await fetch(`${this.baseUrl}/boot-status`);
		if (!response.ok) {
			throw new Error('Boot status unavailable');
		}
		return response.json();
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Logging
	// ─────────────────────────────────────────────

	async getLogs(params?: {
		bucket?: 'app' | 'singbox';
		group?: string;
		subgroup?: string;
		groups?: string[];
		subgroups?: string[];
		level?: string;
		since?: number;
		limit?: number;
		sanitize?: boolean;
		offset?: number;
	}): Promise<LogsResponse> {
		const query = new URLSearchParams();
		if (params?.bucket) query.set('bucket', params.bucket);
		if (params?.group) query.append('group', params.group);
		for (const g of params?.groups ?? []) {
			if (g) query.append('group', g);
		}
		if (params?.subgroup) query.append('subgroup', params.subgroup);
		for (const s of params?.subgroups ?? []) {
			if (s) query.append('subgroup', s);
		}
		if (params?.level) query.set('level', params.level);
		if (params?.since != null && params.since > 0) query.set('since', String(params.since));
		if (params?.limit) query.set('limit', String(params.limit));
		const sanitize = params?.sanitize ?? readDiagnosticsSanitizedPreference();
		query.set('sanitize', String(sanitize));
		if (params?.offset != null && params.offset >= 0) query.set('offset', String(params.offset));
		const qs = query.toString();
		return this.request(`/logs${qs ? '?' + qs : ''}`);
	}

	async clearLogs(bucket: 'app' | 'singbox' = 'app'): Promise<void> {
		await this.request(`/logs/clear?bucket=${bucket}`, { method: 'POST' });
	}

	async getLogsSubgroups(group: string): Promise<{ group: string; subgroups: string[] }> {
		return this.request(`/logs/subgroups?group=${encodeURIComponent(group)}`);
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Terminal
	// ─────────────────────────────────────────────

	async terminalStatus(): Promise<TerminalStatus> {
		return this.request('/terminal/status');
	}

	async terminalInstall(): Promise<void> {
		return this.request('/terminal/install', { method: 'POST' });
	}

	async terminalStart(): Promise<{ port: number }> {
		return this.request('/terminal/start', { method: 'POST' });
	}

	async terminalStop(): Promise<void> {
		return this.request('/terminal/stop', { method: 'POST' });
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Signature capture
	// ─────────────────────────────────────────────

	async captureSignature(domain: string): Promise<SignatureCaptureResult> {
		return this.request(`/signature/capture?domain=${encodeURIComponent(domain)}`);
	}

	async generateSignature(
		protocol: string,
		opts?: {
			domain?: string;
			hostPreset?: 'default' | 'ru_whitelist' | 'cdn' | 'custom';
			domains?: string[];
		},
	): Promise<SignatureGenerateResult> {
		return this.request('/signature/generate', {
			method: 'POST',
			body: JSON.stringify({ protocol, ...(opts ?? {}) }),
		});
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Connections — conntrack viewer
	// ─────────────────────────────────────────────

	async explainConnection(id: string, signal: AbortSignal){
		return this.request<import('$lib/types').RouteExplanation>('/connections/explain?id=' + encodeURIComponent(id), { signal });
	}

	async flowGroups(){return this.request<{id:string;name:string;interface:string[];enable:boolean;limited:boolean;revision:string}[]>('/connections/groups')}
 async addFlowGroup(body:{flowId:string;group:string;revision:string;kind:string;value:string;confirmed:boolean}){return this.request<boolean>('/connections/groups',{method:'POST',body:JSON.stringify(body)})}
 async connectionOptions(){
 return this.request<{mode:string;revision:string;first:number;end:number;outbounds:string[];rules:{index:number;sample:string;kind:string;outbound:string}[]}>('/singbox/router/connection-rule');
}
async saveConnectionRule(body:{flowId:string;mode:string;confirmed:boolean;revision:string;index:number;insert:boolean;kind:string;value:string;outbound:string}){
 return this.request<boolean>('/singbox/router/connection-rule',{method:'POST',body:JSON.stringify(body)});
}
async getConnections(params: {
		hideSystem?: boolean;
		hideTransport?: boolean;
 presentation?:'monitor'|'analytics';dimension?:string;metric?:string;rankOffset?:number;routeKey?:string;destinationKey?:string;
		engine?: string;
		mode?: string;
		groupId?: string;ruleKey?:string;selectionKey?:string;outboundKey?:string;exitType?:string;
		onlyFake?: boolean;
		onlyDirect?: boolean;
		monitor?: boolean;
		clients?: boolean;
		clientKey?: string;
		clientOffset?: number;
		clientSearch?: string;
		dstIP?: string;
		vpn?: boolean;
		hideWait?: boolean;
		hidePanel?: boolean;
		active?: boolean;
		tunnel?: string;
		protocol?: string;
		state?: string;
		search?: string;
		offset?: number;
		limit?: number;
		sortBy?: 'proto' | 'src' | 'dst' | 'iface' | 'state' | 'bytes' | 'bytesIn' | 'bytesOut' | 'packets' | 'rate'|'inRate'|'outRate'|'engine'|'domain'|'fakeIp'|'realIp'|'fircGroup'|'rule'|'selection'|'outbound';
		sortDir?: 'asc' | 'desc';
	} = {}, signal?: AbortSignal): Promise<ConnectionsResponse> {
		const sp = new URLSearchParams();
		for (const key of [
			'hideSystem','hideTransport','presentation','dimension','metric','rankOffset','routeKey','destinationKey',
 'engine','mode','groupId','ruleKey','outboundKey','selectionKey','exitType','onlyFake','onlyDirect','monitor', 'clients', 'clientKey', 'clientSearch', 'clientOffset',
			'dstIP', 'vpn', 'hidePanel', 'hideWait', 'active',
		] as const) {
			if (params[key]) sp.set(key, String(params[key]));
		}
		if (params.tunnel && params.tunnel !== 'all') sp.set('tunnel', params.tunnel);
		if (params.protocol && params.protocol !== 'all') sp.set('protocol', params.protocol);
		if (params.state && params.state !== 'all') sp.set('state', params.state);
		if (params.search) sp.set('search', params.search);
		if (params.offset) sp.set('offset', String(params.offset));
		if (params.limit) sp.set('limit', String(params.limit));
		if (params.sortBy) sp.set('sortBy', params.sortBy);
		if (params.sortDir) sp.set('sortDir', params.sortDir);
		const qs = sp.toString();
		return this.request<ConnectionsResponse>(`/connections${qs ? '?' + qs : ''}`, { signal });
	}

	/** Сброс conntrack-записи. true = удалено (или уже истекло), false = ошибка. */
	async killConnection(c: {
 flowId?:string;
		src: string;
		dst: string;
		srcPort: number;
		dstPort: number;
		protocol: string;
	}): Promise<boolean> {
		const sp = new URLSearchParams({
			src: c.src,
			dst: c.dst,
			srcPort: String(c.srcPort),
			dstPort: String(c.dstPort),
			protocol: c.protocol,
		});
		try {
			if(c.flowId) sp.set('flowId',c.flowId);await this.request(`/connections?${sp}`, { method: 'DELETE' });
			return true;
		} catch {
			return false;
		}
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region DNS Check
	// ─────────────────────────────────────────────

	async startDnsCheck(): Promise<DnsCheckStartResponse> {
		return this.request('/dns-check/start', { method: 'POST' });
	}

	/** Client IP, hostname, and policy only — no full DNS diagnostic suite. */
	async getDnsCheckClient(): Promise<DnsCheckStartResponse> {
		return this.request('/dns-check/client');
	}

	async getDnsProxyInfo(): Promise<DnsProxyInfo> {
		return this.request('/diagnostics/dns-proxy');
	}

	async inspectIp(ip: string): Promise<IpInspectResult> {
		return this.request<IpInspectResult>(`/diagnostics/ip-inspect?ip=${encodeURIComponent(ip)}`);
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Diagnostics — run, status, stream
	// ─────────────────────────────────────────────

	async runDiagnostics(): Promise<{ status: string }> {
		return this.request('/diagnostics/run', { method: 'POST' });
	}

	async getDiagnosticsStatus(): Promise<DiagnosticsStatus> {
		return this.request('/diagnostics/status');
	}

	/**
	 * Удаляет осиротевший интерфейс OpkgTun (проверка orphan_iface_check).
	 * Сиротство перепроверяется на сервере: отчёт мог устареть, и номер к
	 * этому моменту мог достаться новому туннелю.
	 */
	async deleteOrphanIface(iface: string): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/tunnels/orphans/delete', {
			method: 'POST',
			body: JSON.stringify({ iface })
		});
	}

	/** Кандидаты в сторонние интерфейсы (issue #935). */
	async listForeignIfaceCandidates(): Promise<ForeignIfaceCandidate[]> {
		return this.request<ForeignIfaceCandidate[]>('/interfaces/foreign/candidates');
	}

	/** Отметить интерфейс другой программы как сторонний. Граница — на сервере;
	 * name в ответе — записанное (каноническое) имя. */
	async markForeignIface(name: string): Promise<{ ok: boolean; name: string }> {
		return this.request<{ ok: boolean; name: string }>('/interfaces/foreign/mark', { method: 'POST', body: JSON.stringify({ name }) });
	}

	async unmarkForeignIface(name: string): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/interfaces/foreign/unmark', { method: 'POST', body: JSON.stringify({ name }) });
	}

	async downloadDiagnosticsReport(environment?: unknown): Promise<void> {
		const response = await fetch('/api/diagnostics/result', { credentials: 'same-origin' });
		if (!response.ok) throw new Error('Report not available');
		const filename = response.headers.get('Content-Disposition')
			?.match(/filename="(.+)"/)?.[1] || 'diagnostics.json';
		const text = await response.text();
		let payloadText = text;
		try {
			const report = JSON.parse(text);
			const merged = environment ? { ...report, environment } : report;
			payloadText = JSON.stringify(merged, null, 2);
		} catch {
			// keep original payload text if parsing fails
		}
		const blob = new Blob([payloadText], {
			type: 'application/json;charset=utf-8'
		});
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = filename;
		a.click();
		URL.revokeObjectURL(url);
	}

	streamDiagnostics(
		restart: boolean,
		onEvent: (event: DiagEvent) => void,
		onError: (error: Event) => void,
		tunnelId?: string,
	): EventSource {
		const params = new URLSearchParams({ restart: String(restart) });
		if (tunnelId) params.set('tunnelId', tunnelId);
		const es = new EventSource(`/api/diagnostics/stream?${params}`);

		const handleEvent = (e: MessageEvent) => {
			try {
				const data = JSON.parse(e.data) as DiagEvent;
				data.type = e.type as DiagEvent['type'];
				onEvent(data);
			} catch { /* ignore parse errors */ }
		};

		es.addEventListener('phase', handleEvent);
		es.addEventListener('test', handleEvent);
		es.addEventListener('done', handleEvent);
		es.addEventListener('error', (e: Event) => {
			// Named SSE event `error` carries JSON in MessageEvent.data; connection faults do not.
			if (e instanceof MessageEvent && typeof e.data === 'string' && e.data.length > 0) {
				handleEvent(e);
				return;
			}
			if (es.readyState === EventSource.CLOSED) return;
			onError(e);
		});

		return es;
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region Monitoring (Phase 3)
	// ─────────────────────────────────────────────

	async getMonitoringMatrix(opts?: { force?: boolean }): Promise<MonitoringSnapshot> {
		const path = opts?.force ? '/monitoring/matrix?force=1' : '/monitoring/matrix';
		return this.request<MonitoringSnapshot>(path);
	}

	async exportFullBackup(): Promise<Blob> {
		return this.downloadArchive('/system/backup/export', (status) => m.api_export_error({ status }));
	}

	/** GET архива .tar.gz: ошибка сервера — его текстом, иначе errorText(status). */
	protected async downloadArchive(endpoint: string, errorText: (status: number) => string): Promise<Blob> {
		const res = await fetch(`${this.baseUrl}${endpoint}`, {
			credentials: 'same-origin',
			signal: this.abortController.signal
		});
		if (res.status === 401) {
			this.onUnauthorized?.();
			throw new Error(m.api_session_expired());
		}
		if (!res.ok) {
			const contentType = res.headers.get('content-type') || '';
			if (contentType.includes('application/json')) {
				const body = (await res.json()) as { message?: string };
				throw new Error(body.message || errorText(res.status));
			}
			throw new Error(errorText(res.status));
		}
		return res.blob();
	}

	async importFullBackup(file: File): Promise<{ message: string }> {
		const form = new FormData();
		form.append('file', file);
		const res = await fetch(`${this.baseUrl}/system/backup/import`, {
			method: 'POST',
			credentials: 'same-origin',
			body: form,
			signal: this.abortController.signal
		});
		if (res.status === 401) {
			this.onUnauthorized?.();
			throw new Error(m.api_session_expired());
		}
		const contentType = res.headers.get('content-type') || '';
		if (!contentType.includes('application/json')) {
			throw new Error(m.api_unexpected_response({ status: res.status }));
		}
		const body = (await res.json()) as { success?: boolean; message?: string; data?: { message?: string } };
		if (!res.ok || body.success === false) {
			throw new Error(body.message || m.api_restore_failed());
		}
		return { message: body.data?.message || body.message || 'OK' };
	}

	/** Снимки настроек, снятые перед обновлениями, новые первыми. */
	async listUpdateSnapshots(): Promise<UpdateSnapshotsData> {
		return this.request<UpdateSnapshotsData>('/system/backup/snapshots');
	}

	async downloadUpdateSnapshot(id: string): Promise<Blob> {
		return this.downloadArchive(
			`/system/backup/snapshots/download?id=${encodeURIComponent(id)}`,
			(status) => m.api_snapshot_download_error({ status })
		);
	}

	/** Восстанавливает данные из снимка; после ответа демон перезапускается. */
	async restoreUpdateSnapshot(id: string): Promise<{ message: string }> {
		return this.request<{ message: string }>(
			`/system/backup/snapshots/restore?id=${encodeURIComponent(id)}`,
			{ method: 'POST' }
		);
	}

	async deleteUpdateSnapshot(id: string): Promise<UpdateSnapshotsData> {
		return this.request<UpdateSnapshotsData>(
			`/system/backup/snapshots/delete?id=${encodeURIComponent(id)}`,
			{ method: 'POST' }
		);
	}

	// #endregion


	// ─────────────────────────────────────────────
	// #region System tools (expert)
	// ─────────────────────────────────────────────

	async systemFilesRoots(): Promise<SystemFileRoot[]> {
		return this.request('/system/files/roots');
	}

	async systemFilesList(path = ''): Promise<{ path: string; entries: SystemFileEntry[] }> {
		const qs = path ? `?path=${encodeURIComponent(path)}` : '';
		return this.request(`/system/files/list${qs}`);
	}

	async systemFilesRead(path: string): Promise<{ path: string; content: string; info: SystemFileEntry }> {
		return this.request(`/system/files/read?path=${encodeURIComponent(path)}`);
	}

	async systemFilesWrite(path: string, content: string): Promise<void> {
		await this.request('/system/files/write', {
			method: 'POST',
			body: JSON.stringify({ path, content }),
		});
	}

	async systemFilesMkdir(path: string): Promise<void> {
		await this.request('/system/files/mkdir', {
			method: 'POST',
			body: JSON.stringify({ path }),
		});
	}

	async systemFilesRemove(path: string): Promise<void> {
		await this.request('/system/files/remove', {
			method: 'POST',
			body: JSON.stringify({ path }),
		});
	}

	async systemFilesRename(from: string, to: string): Promise<void> {
		await this.request('/system/files/rename', {
			method: 'POST',
			body: JSON.stringify({ from, to }),
		});
	}

	async systemFilesCopy(from: string, to: string): Promise<void> {
		await this.request('/system/files/copy', {
			method: 'POST',
			body: JSON.stringify({ from, to }),
		});
	}

	async systemFilesChmod(path: string, mode: string): Promise<void> {
		await this.request('/system/files/chmod', {
			method: 'POST',
			body: JSON.stringify({ path, mode }),
		});
	}

	async systemFilesChecksum(path: string, algo: 'md5' | 'sha256' = 'md5'): Promise<{
		path: string;
		checksum: string;
		algo: string;
		info: SystemFileEntry;
	}> {
		return this.request(
			`/system/files/checksum?path=${encodeURIComponent(path)}&algo=${encodeURIComponent(algo)}`,
		);
	}

	async systemFilesScriptStatus(path: string): Promise<FileSystemScriptStatus> {
		return this.request(`/system/files/script-status?path=${encodeURIComponent(path)}`);
	}

	async systemFilesScriptAction(params: {
		path: string;
		action: 'start' | 'stop' | 'restart' | 'run';
		args?: string[];
	}): Promise<{
		ok: boolean;
		output: string;
		running: boolean;
		pids?: number[];
		error?: string;
	}> {
		return this.request('/system/files/script-action', {
			method: 'POST',
			body: JSON.stringify(params),
		});
	}

	async systemServicesList(): Promise<SystemServiceItem[]> {
		return this.request('/system/services/list');
	}

	async systemServicesAction(script: string, action: 'start' | 'stop' | 'restart' | 'status'): Promise<{
		output: string;
		ok: boolean;
		error?: string;
	}> {
		return this.request('/system/services/action', {
			method: 'POST',
			body: JSON.stringify({ script, action }),
		});
	}

	async systemServicesGet(script: string): Promise<{ script: string; content: string }> {
		return this.request(`/system/services/get?script=${encodeURIComponent(script)}`);
	}

	async systemServicesSave(payload: { scriptName: string; content: string }): Promise<{ ok: boolean; script: string }> {
		return this.request('/system/services/save', {
			method: 'POST',
			body: JSON.stringify(payload),
		});
	}

	async systemServicesDelete(script: string): Promise<{ ok: boolean }> {
		return this.request('/system/services/delete', {
			method: 'POST',
			body: JSON.stringify({ script }),
		});
	}

	async systemServicesToggleEnable(script: string, enabled: boolean): Promise<{ ok: boolean; newScript: string; enabled: boolean }> {
		return this.request('/system/services/toggle-enable', {
			method: 'POST',
			body: JSON.stringify({ script, enabled }),
		});
	}

	async systemOpkgInstalled(): Promise<SystemOpkgPackage[]> {
		return this.request('/system/opkg/installed');
	}

	async systemOpkgUpgradable(): Promise<SystemOpkgPackage[]> {
		return this.request('/system/opkg/upgradable');
	}

	async systemOpkgSearch(q: string): Promise<SystemOpkgPackage[]> {
		return this.request(`/system/opkg/search?q=${encodeURIComponent(q)}`);
	}

	async systemOpkgUpdate(): Promise<{ output: string }> {
		return this.request('/system/opkg/update', { method: 'POST', body: '{}' });
	}

	async systemOpkgUpgrade(packages?: string[]): Promise<{ output: string }> {
		return this.request('/system/opkg/upgrade', {
			method: 'POST',
			body: JSON.stringify({ packages: packages ?? [] }),
		});
	}

	async systemOpkgInstall(packages: string[]): Promise<{ output: string }> {
		return this.request('/system/opkg/install', {
			method: 'POST',
			body: JSON.stringify({ packages }),
		});
	}

	async systemOpkgRemove(packages: string[]): Promise<{ output: string }> {
		return this.request('/system/opkg/remove', {
			method: 'POST',
			body: JSON.stringify({ packages }),
		});
	}

	async systemOpkgAvailable(params: {
		q?: string;
		offset?: number;
		limit?: number;
	} = {}): Promise<{ items: SystemOpkgPackage[]; total: number; offset: number; limit: number }> {
		const sp = new URLSearchParams();
		if (params.q) sp.set('q', params.q);
		if (params.offset != null) sp.set('offset', String(params.offset));
		if (params.limit != null) sp.set('limit', String(params.limit));
		const qs = sp.toString();
		return this.request(`/system/opkg/available${qs ? '?' + qs : ''}`);
	}

	async systemFilesUpload(path: string, file: File): Promise<{ path: string }> {
		const form = new FormData();
		form.append('path', path);
		form.append('file', file);
		const res = await fetch(`${this.baseUrl}/system/files/upload`, {
			method: 'POST',
			credentials: 'same-origin',
			body: form,
			signal: this.abortController.signal,
		});
		if (res.status === 401) {
			this.onUnauthorized?.();
			throw new Error(m.api_session_expired());
		}
		const body = (await res.json()) as { success?: boolean; data?: { path: string }; message?: string };
		if (!res.ok || body.success === false) {
			throw new Error(body.message || m.api_upload_failed());
		}
		return body.data ?? { path: '' };
	}

	systemFilesDownloadUrl(path: string): string {
		return `${this.baseUrl}/system/files/download?path=${encodeURIComponent(path)}`;
	}

	async systemPortsList(): Promise<SystemPortBinding[]> {
		return this.request('/system/ports/list');
	}

	async systemPortsInspect(port: number, proto?: string): Promise<{
		port: number;
		proto?: string;
		bindings: SystemPortBinding[];
		occupied: boolean;
	}> {
		const qs = proto ? `?port=${port}&proto=${encodeURIComponent(proto)}` : `?port=${port}`;
		return this.request(`/system/ports/inspect${qs}`);
	}

	async systemPortsKill(params: {
		pid: number;
		signal?: 'SIGTERM' | 'SIGKILL';
		port?: number;
		proto?: string;
	}): Promise<{ pid: number; signal: string; ok: boolean }> {
		return this.request('/system/ports/kill', {
			method: 'POST',
			body: JSON.stringify(params),
		});
	}

	async systemProcSnapshot(): Promise<SystemProcSnapshot> {
		return this.request('/system/proc/snapshot');
	}

	async systemProcKill(params: {
		pid: number;
		signal?: 'SIGTERM' | 'SIGKILL';
	}): Promise<{ pid: number; signal: string; ok: boolean }> {
		return this.request('/system/proc/kill', {
			method: 'POST',
			body: JSON.stringify(params),
		});
	}

	// #endregion

}
