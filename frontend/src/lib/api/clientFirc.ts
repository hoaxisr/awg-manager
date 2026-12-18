import { m } from '$lib/i18n';
import { WarpScoutClient } from './clientWarpScout';
import type {
	FircControlAction,
	FircGroup,
	FircRouteState,
	FircRouteTunnel,
	FircRuleType,
	FircStatus,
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

	async fircControl(action: FircControlAction): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/control', {
			method: 'POST',
			body: JSON.stringify({ action }),
		});
	}

	/** Операция пакета асинхронная: ход и итог — в status.op. */
	async fircPackageOp(action: 'install' | 'upgrade' | 'uninstall', keepChoiceId?: string): Promise<void> {
		const query = keepChoiceId ? '?keepChoiceId=' + encodeURIComponent(keepChoiceId) : '';
		await this.request(`/firc/${action}${query}`, { method: 'POST' });
	}

	/** Версия firc в репозитории — та же проверка, что у обновления панели. */
	async fircCheckUpdate(): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/check', { method: 'POST' });
	}

	async fircSetWebUi(enabled: boolean): Promise<FircStatus> {
		return this.request<FircStatus>('/firc/webui', {
			method: 'PUT',
			body: JSON.stringify({ enabled }),
		});
	}

	// ── Демон пакета firc через прозрачный прокси /api/firc/v1 (только в ready) ──

	async fircGetGroups(): Promise<FircGroup[]> {
		const res = await this.requestV1<{ groups?: FircGroup[] }>('/groups?with_rules=true');
		return res?.groups ?? [];
	}

	async fircAddGroupRule(groupId: string, rule: { type: FircRuleType; rule: string; enable: boolean }): Promise<void> {
		await this.requestV1(`/groups/${encodeURIComponent(groupId)}/rules?save=true`, {
			method: 'POST',
			body: JSON.stringify(rule),
		});
	}

	async fircGetRouteTunnels(): Promise<FircRouteTunnel[]> {
		const res = await this.requestV1<{ tunnels?: FircRouteTunnel[] }>('/tunnels');
		return res?.tunnels ?? [];
	}

	async fircGetRouteStates(): Promise<FircRouteState[]> {
		const res = await this.requestV1<{ tunnels?: FircRouteState[] }>('/tunnels/state');
		return res?.tunnels ?? [];
	}

	async fircPutRouteTunnels(list: FircRouteTunnel[]): Promise<void> {
		await this.requestV1('/tunnels', {
			method: 'PUT',
			body: JSON.stringify({ tunnels: list }),
		});
	}

	async fircRestartRouteTunnel(id: string): Promise<void> {
		await this.requestV1(`/tunnels/${encodeURIComponent(id)}/restart`, { method: 'POST' });
	}
}
