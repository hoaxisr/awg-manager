import { Awg3Client } from './clientAwg3';
import type {
	ProtonApplyRequest,
	ProtonConnectRequest,
	ProtonCustomDeleteRequest,
	ProtonCustomImportRequest,
	ProtonCustomUpdateRequest,
	ProtonExportRequest,
	ProtonState,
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
export class WarpScoutClient extends Awg3Client {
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

	async warpscoutProtonConnect(req: ProtonConnectRequest = {}): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/connect', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonServers(req: ProtonConnectRequest = {}): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/servers', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonPing(req: ProtonConnectRequest = {}): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/ping', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonReissue(req: ProtonConnectRequest = {}): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/reissue', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonDelete(): Promise<{ ok: boolean }> {
		return this.request<{ ok: boolean }>('/warpscout/proton/delete', {
			method: 'POST',
			body: JSON.stringify({}),
		});
	}

	async warpscoutProtonApply(req: ProtonApplyRequest): Promise<WarpApplyResult> {
		return this.request<WarpApplyResult>('/warpscout/proton/apply', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonExport(req: ProtonExportRequest): Promise<WarpExportResult> {
		return this.request<WarpExportResult>('/warpscout/proton/export', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonCustomImport(req: ProtonCustomImportRequest): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/custom/import', {
			method: 'POST',
			body: JSON.stringify(req),
			signal: AbortSignal.timeout(60000),
		});
	}

	async warpscoutProtonCustomUpdate(req: ProtonCustomUpdateRequest): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/custom/update', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}

	async warpscoutProtonCustomDelete(req: ProtonCustomDeleteRequest): Promise<ProtonState> {
		return this.request<ProtonState>('/warpscout/proton/custom/delete', {
			method: 'POST',
			body: JSON.stringify(req),
		});
	}
}
