import { SubscriptionsClient } from './clientSubscriptions';
import type {
	ProtonAccount,
	WarpAccount,
	WarpApplyRequest,
	WarpApplyResult,
	WarpAWGParams,
	WarpConfig,
	WarpExportRequest,
	WarpExportResult,
	WarpFindJunkApplyRequest,
	WarpFindJunkRequest,
	WarpFindJunkStatus,
	WarpRegisterOptions,
	WarpScanRequest,
	WarpScanStatus,
	WarpScoutState,
	WarpTunnelRef,
} from '$lib/types/warpscout';

// «WARP Сканер» (вкладка страницы диагностики): учётная запись Cloudflare
// WARP, ручной скан узлов, применение узла и профили автопилота.
export class WarpScoutClient extends SubscriptionsClient {
	async warpscoutState(): Promise<WarpScoutState> {
		return this.request<WarpScoutState>('/warpscout/state');
	}

	async warpscoutTargets(): Promise<WarpTunnelRef[]> {
		const list = await this.request<WarpTunnelRef[] | null>('/warpscout/targets');
		return list ?? [];
	}

	async warpscoutRegister(opts?: WarpRegisterOptions): Promise<WarpAccount> {
		return this.request<WarpAccount>('/warpscout/account/register', {
			method: 'POST',
			body: JSON.stringify(opts ?? {}),
		});
	}

	async warpscoutImportAccount(raw: string): Promise<WarpAccount> {
		return this.request<WarpAccount>('/warpscout/account/import', {
			method: 'POST',
			body: JSON.stringify({ raw }),
		});
	}

	async warpscoutLicense(license: string): Promise<WarpAccount> {
		return this.request<WarpAccount>('/warpscout/account/license', {
			method: 'POST',
			body: JSON.stringify({ license }),
		});
	}

	async warpscoutSetAddress(addressV4: string): Promise<WarpAccount> {
		return this.request<WarpAccount>('/warpscout/account/address', {
			method: 'POST',
			body: JSON.stringify({ addressV4 }),
		});
	}

	async warpscoutDeleteAccount(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/account/delete', {
			method: 'POST',
			body: JSON.stringify({}),
		});
	}

	async warpscoutScanStart(req: WarpScanRequest): Promise<WarpScanStatus> {
		return this.request<WarpScanStatus>('/warpscout/scan/start', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutScanStop(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/scan/stop', {
			method: 'POST',
			body: JSON.stringify({}),
		});
	}

	async warpscoutFindJunkStart(req: WarpFindJunkRequest): Promise<WarpFindJunkStatus> {
		return this.request<WarpFindJunkStatus>('/warpscout/find-junk/start', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutFindJunkStop(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/find-junk/stop', {
			method: 'POST',
			body: JSON.stringify({}),
		});
	}

	async warpscoutFindJunkApply(req: WarpFindJunkApplyRequest = {}): Promise<WarpAWGParams> {
		return this.request<WarpAWGParams>('/warpscout/find-junk/apply', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutApply(req: WarpApplyRequest): Promise<WarpApplyResult> {
		return this.request<WarpApplyResult>('/warpscout/apply', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutSaveConfig(cfg: WarpConfig): Promise<WarpConfig> {
		return this.request<WarpConfig>('/warpscout/config', {
			method: 'POST',
			body: JSON.stringify(cfg),
		});
	}

	async warpscoutResetStats(profileId = ''): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/stats/reset', {
			method: 'POST',
			body: JSON.stringify({ profileId }),
		});
	}

	async warpscoutClearHistory(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/history/clear', {
			method: 'POST',
		});
	}

	async warpscoutExport(req: WarpExportRequest): Promise<WarpExportResult> {
		return this.request<WarpExportResult>('/warpscout/export', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async protonConnect(acceptThirdParty: boolean): Promise<ProtonAccount> {
		return this.request<ProtonAccount>('/warpscout/proton/connect', {
			method: 'POST',
			body: JSON.stringify({ acceptThirdParty }),
		});
	}

	async protonImport(confs: string[]): Promise<ProtonAccount> {
		return this.request<ProtonAccount>('/warpscout/proton/import', {
			method: 'POST',
			body: JSON.stringify({ confs }),
		});
	}

	async protonRefresh(): Promise<ProtonAccount> {
		return this.request<ProtonAccount>('/warpscout/proton/refresh', { method: 'POST', body: '{}' });
	}

	async protonPing(): Promise<ProtonAccount> {
		return this.request<ProtonAccount>('/warpscout/proton/ping', { method: 'POST', body: '{}' });
	}

	async protonDelete(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/proton/delete', { method: 'POST', body: '{}' });
	}
}
