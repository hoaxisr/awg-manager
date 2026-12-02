import { m } from '$lib/i18n';
import { WarpScoutClient } from './clientWarpScout';
import {
	stripFircEmojis,
	type FircEnginePurgeResult,
	type FircGroup,
	type FircMigrationOverview,
	type FircSnapshotMeta,
	type FircStatus,
	type FircTunnel,
	type FircTunnelState,
	type FircExtConfig,
	type FircAutolistStatus,
	type FircAutolistProbes,
	type FircInstallStatus,
} from '$lib/types/firc';

export class FircClient extends WarpScoutClient {
	protected async requestV1<T>(subPath: string, options: RequestInit = {}): Promise<T> {
		const url = `${this.baseUrl}/firc/v1${subPath}`;
		let response: Response;
		try {
			response = await fetch(url, {
				...options,
				credentials: 'same-origin',
				headers: {
					'Content-Type': 'application/json',
					...options.headers,
				},
			});
		} catch (e) {
			if (e instanceof DOMException && e.name === 'AbortError') throw e;
			throw new Error(m.firc_api_network_error());
		}

		if (response.status === 401) {
			this.onUnauthorized?.();
			throw new Error(m.api_session_expired());
		}

		if (response.status === 204) {
			return undefined as T;
		}

		const text = await response.text();
		let parsed: unknown = null;
		if (text) {
			try {
				parsed = JSON.parse(text);
			} catch {
				parsed = null;
			}
		}

		if (!response.ok) {
			const obj = (parsed && typeof parsed === 'object' ? parsed : {}) as {
				// fircd кладёт сюда текст, обёртка панели — true (текст в message).
				error?: string | boolean;
				message?: string;
				field?: string;
				group?: string;
				tunnel?: string;
			};
			const errorText = typeof obj.error === 'string' ? obj.error : '';
			const msg = errorText || obj.message || text || m.firc_api_error({ status: response.status });
			const err: Error & {
				status?: number;
				field?: string;
				group?: string;
				tunnel?: string;
			} = new Error(msg);
			err.status = response.status;
			err.field = obj.field;
			err.group = obj.group;
			err.tunnel = obj.tunnel;
			throw err;
		}

		return parsed as T;
	}

	async fircGetStatus(): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/status');
	}

	async fircStart(): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/control', {
			method: 'POST',
			body: JSON.stringify({ action: 'start' }),
		});
	}

	async fircStop(): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/control', {
			method: 'POST',
			body: JSON.stringify({ action: 'stop' }),
		});
	}

	async fircRestart(): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/control', {
			method: 'POST',
			body: JSON.stringify({ action: 'reload' }),
		});
	}

	async fircGetInstallStatus(): Promise<FircInstallStatus> {
		return this.request<FircInstallStatus>('/firc/install-status');
	}

	async fircInstall(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/firc/install', {
			method: 'POST',
			body: JSON.stringify({}),
		});
	}

	async fircUpgrade(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/firc/upgrade', {
			method: 'POST',
			body: JSON.stringify({}),
		});
	}

	async fircUninstall(purgeConfigs: boolean = false): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/firc/uninstall', {
			method: 'POST',
			body: JSON.stringify({ purgeConfigs }),
		});
	}

	async fircReconcileRecovery(engine: string = 'firc'): Promise<unknown> {
		return this.request('/firc/recovery/reconcile', {
			method: 'POST',
			body: JSON.stringify({ engine }),
		});
	}

	async fircClearRecovery(): Promise<unknown> {
		return this.request('/firc/control', {
			method: 'POST',
			body: JSON.stringify({ action: 'reconcile_recovery', engine: 'firc' }),
		});
	}

	// ── Tunnels (v1 native daemon + fallback) ──

	async fircGetTunnels(): Promise<FircTunnel[]> {
		try {
			const res = await this.requestV1<{ tunnels?: FircTunnel[] }>('/tunnels');
			return (res?.tunnels ?? []).map((t) => ({
				...t,
				filter: t.filter ?? '',
				filterExclude: t.filterExclude ?? '',
				description: stripFircEmojis(t.description),
				sources: (t.sources ?? []).map((s) => ({
					...s,
					name: s.name ? stripFircEmojis(s.name) : s.name,
				})),
			}));
		} catch {
			const res = await this.request<{ tunnels?: FircTunnel[] } | FircTunnel[]>('/firc/tunnels');
			const list = Array.isArray(res) ? res : (res?.tunnels ?? []);
			return list.map((t) => ({
				...t,
				filter: t.filter ?? '',
				filterExclude: t.filterExclude ?? '',
			}));
		}
	}

	async fircGetTunnelsState(): Promise<FircTunnelState[]> {
		const res = await this.requestV1<{ tunnels?: FircTunnelState[] }>('/tunnels/state');
		return (res?.tunnels ?? []).map((st) => ({
			...st,
			active: (st.active ?? []).map(stripFircEmojis),
			nodes: (st.nodes ?? []).map((n) => ({
				...n,
				name: stripFircEmojis(n.name),
				source: stripFircEmojis(n.source),
			})),
			filteredNodes: (st.filteredNodes ?? []).map((n) => ({
				...n,
				name: stripFircEmojis(n.name),
				source: stripFircEmojis(n.source),
			})),
			subscriptions: (st.subscriptions ?? []).map((sub) => ({
				...sub,
				name: stripFircEmojis(sub.name),
			})),
		}));
	}

	// ── Groups & Rules (v1 native daemon) ──

	async fircGetGroups(): Promise<FircGroup[]> {
		try {
			const res = await this.requestV1<{ groups?: FircGroup[] }>('/groups?with_rules=true');
			return res?.groups ?? [];
		} catch {
			const res = await this.request<{ groups?: FircGroup[] } | FircGroup[]>('/firc/groups');
			if (Array.isArray(res)) return res;
			return res?.groups ?? [];
		}
	}

	async fircSaveGroups(
		groups: FircGroup[],
		save = true,
		/** Связи с прокси-группами; без них сервер оставит те, у чьих групп цепочка прежняя. */
		groupLinks?: Record<string, string>,
	): Promise<{ groups: FircGroup[] }> {
		return this.requestV1<{ groups: FircGroup[] }>(`/groups?save=${save ? 'true' : 'false'}`, {
			method: 'PUT',
			body: JSON.stringify({ groups, groupLinks }),
		});
	}

	async fircMoveUpGroup(groupId: string): Promise<void> {
		await this.requestV1(`/groups/${encodeURIComponent(groupId)}/move-up`, {
			method: 'POST',
			body: '{}',
		});
	}

	// ── System Metadata (interfaces, hosts, policies, resolvers) ──

	// ── AWG Manager FIRC Engine & Migration ──

	async fircGetMigrationState(): Promise<FircMigrationOverview> {
		return this.request<FircMigrationOverview>('/firc/migrate/state');
	}

	async fircPurgeEngine(engine: 'sing-box' | 'firc'): Promise<FircEnginePurgeResult> {
		return this.request<FircEnginePurgeResult>('/firc/engine/purge', {
			method: 'POST',
			body: JSON.stringify({ engine }),
		});
	}

	async fircListSnapshots(): Promise<FircSnapshotMeta[]> {
		const res = await this.request<{ snapshots?: FircSnapshotMeta[] }>('/firc/snapshots');
		return res?.snapshots ?? [];
	}

	async fircCreateSnapshot(label?: string): Promise<FircSnapshotMeta> {
		return this.request<FircSnapshotMeta>('/firc/snapshots', {
			method: 'POST',
			body: JSON.stringify({ label: label ?? '' }),
		});
	}

	async fircRestoreSnapshot(id: string): Promise<FircSnapshotMeta> {
		return this.request<FircSnapshotMeta>('/firc/snapshots/restore', {
			method: 'POST',
			body: JSON.stringify({ id }),
		});
	}

	async fircDeleteSnapshot(id: string): Promise<{ deleted: boolean }> {
		return this.request<{ deleted: boolean }>(`/firc/snapshots?id=${encodeURIComponent(id)}`, {
			method: 'DELETE',
		});
	}

	async fircGetExt(): Promise<FircExtConfig> {
		return this.request<FircExtConfig>('/firc/ext');
	}

	async fircSaveExt(ext: FircExtConfig): Promise<FircExtConfig> {
		return this.request<FircExtConfig>('/firc/ext', {
			method: 'PUT',
			body: JSON.stringify(ext),
		});
	}

	async fircGetAutolist(): Promise<FircAutolistStatus> {
		try {
			return await this.request<FircAutolistStatus>('/firc/autolist');
		} catch {
			return this.requestV1<FircAutolistStatus>('/system/autolist');
		}
	}

	async fircConfigureAutolist(payload: {
		enabled: boolean;
		groupId?: string;
	}): Promise<FircAutolistStatus> {
		return this.request<FircAutolistStatus>('/firc/autolist/config', {
			method: 'PUT',
			body: JSON.stringify(payload),
		});
	}

	async fircRecheckAutolist(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/firc/autolist/check', {
			method: 'POST',
			body: '{}',
		});
	}

	async fircProbeAutolistHost(host: string): Promise<FircAutolistProbes> {
		return this.request<FircAutolistProbes>('/firc/autolist/probe', {
			method: 'POST',
			body: JSON.stringify({ host: host.trim() }),
		});
	}

	async fircAutolistCandidateAction(payload: {
		domain: string;
		action: 'add' | 'dismiss';
		groupId?: string;
		confirmed?: boolean;
	}): Promise<{ ok: boolean; domain: string; groupId?: string; groups?: FircGroup[] }> {
		return this.request<{ ok: boolean; domain: string; groupId?: string; groups?: FircGroup[] }>(
			'/firc/autolist/candidate',
			{
				method: 'POST',
				body: JSON.stringify(payload),
			},
		);
	}

	async fircDismissAutolistAddress(payload: {
		address: string;
		proto: string;
		port: number;
	}): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/firc/autolist/address/dismiss', {
			method: 'POST',
			body: JSON.stringify(payload),
		});
	}
}
