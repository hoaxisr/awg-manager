// Фасад API-клиента. Доменные методы разнесены по слоям client*.ts
// (цепочка наследования от CoreClient); публичная поверхность не менялась:
// `api` и сопутствующие экспорты доступны по прежнему пути $lib/api/client.
import { FircClient } from './clientFirc';
import type { RoutesMigrationReport, RoutesMigrationState } from '$lib/types/routesmigrate';

export { ApiGatewayError } from './clientCore';
export type { TrafficPeriod } from './clientCore';
// Реэкспорт для существующих импортов из '$lib/api/client'; сами типы
// объявлены в $lib/types/systemTools.
export type {
	SystemFileRoot,
	SystemFileEntry,
	FileSystemScriptStatus,
	SystemServiceItem,
	SystemOpkgPackage,
	SystemPortBinding,
	SystemProcSnapshot,
	SystemProcessItem,
} from '$lib/types';

export interface KeenDnsCloudData {
	enabled: boolean;
	interface: string;
	status: { enabled: boolean; active: boolean; addresses: number; updatedAt?: number; error?: string };
	candidates: { iface: string; label: string; up: boolean }[];
}

class ApiClient extends FircClient {
	async routesMigrationGet(): Promise<RoutesMigrationState> {
		return this.request<RoutesMigrationState>('/routes-migration');
	}
	async routesMigrationRun(): Promise<RoutesMigrationReport> {
		return this.request<RoutesMigrationReport>('/routes-migration/run', { method: 'POST' });
	}
	async routesMigrationDecline(): Promise<RoutesMigrationReport> {
		return this.request<RoutesMigrationReport>('/routes-migration/decline', { method: 'POST' });
	}
	async keenDnsCloud(): Promise<KeenDnsCloudData> {
		return this.request<KeenDnsCloudData>('/keendns-cloud');
	}
	async keenDnsCloudSave(enabled: boolean, iface: string): Promise<KeenDnsCloudData> {
		return this.request<KeenDnsCloudData>('/keendns-cloud', { method: 'PUT', body: JSON.stringify({ enabled, interface: iface }) });
	}
}

export const api = new ApiClient();
