// Прокси FIRC через прокси модуля. Набор пишется только целиком (`PUT /tunnels`), в файл его кладёт сам `fircd`.
import { v1 } from './api';
import { readMemory } from './desyncApi';
import type { DesyncRow, ProbeRow, SpeedState, TunnelConfig, TunnelLive, TunnelPreview } from './tunnelTypes';

export const readTunnels = () => v1.get<{ tunnels: TunnelConfig[] }>('/tunnels').then((r) => r.tunnels);
export const writeTunnels = (tunnels: TunnelConfig[]) => v1.put<unknown>('/tunnels', { tunnels });
export const readStates = () => v1.get<{ tunnels: TunnelLive[] }>('/tunnels/state').then((r) => r.tunnels);
export const clearDesync = (id: string) => v1.post<unknown>(`/tunnels/${id}/desync/clear`);
export const restartTunnel = (id: string) => v1.post<unknown>(`/tunnels/${id}/restart`);
/** `all=1` — все имена, а не первые 32; отвечает только работающий туннель. */
export const desyncRows = (id: string): Promise<DesyncRow[]> => readMemory(id, true).then((r) => r.keys);
export const previewTunnel = (tunnel: TunnelConfig) => v1.post<TunnelPreview>('/tunnels/preview', { tunnel });
/** Отвечает, когда проверка кончилась; без `keys` — все узлы. */
export const probeNodes = (id: string, keys?: string[]) => v1.post<{ nodes: ProbeRow[] }>('/tunnels/probe', { id, keys }).then((r) => r.nodes);
export const readSpeed = () => v1.get<SpeedState>('/tunnels/speedtest');
export const startSpeed = (id: string, key: string) => v1.post<SpeedState>('/tunnels/speedtest', { id, key });
export const stopSpeed = () => v1.del<SpeedState>('/tunnels/speedtest');
/** `queued: false` — обновлять некому: запрос не принят, хотя ответ 202. */
export const refreshSubscriptions = (id: string) => v1.post<{ queued?: boolean }>(`/tunnels/${id}/refresh`);
/** Штатные заголовки запроса подписки. */
export const defaultHeaders = () => v1.get<{ headers: { name: string; value: string }[] }>('/tunnels/headers').then((r) => r.headers);
