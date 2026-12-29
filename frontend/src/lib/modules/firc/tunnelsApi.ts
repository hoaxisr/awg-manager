// Прокси FIRC через прокси модуля. Набор пишется только целиком (`PUT /tunnels`), в файл его кладёт сам `fircd`.
import { v1 } from './api';
import type { DesyncRow, TunnelConfig, TunnelLive } from './tunnelTypes';

export const readTunnels = () => v1.get<{ tunnels: TunnelConfig[] }>('/tunnels').then((r) => r.tunnels);
export const writeTunnels = (tunnels: TunnelConfig[]) => v1.put<unknown>('/tunnels', { tunnels });
export const readStates = () => v1.get<{ tunnels: TunnelLive[] }>('/tunnels/state').then((r) => r.tunnels);
export const restartTunnel = (id: string) => v1.post<unknown>(`/tunnels/${id}/restart`);
/** `all=1` — все имена, а не первые 32; отвечает только работающий туннель. */
export const desyncRows = (id: string) => v1.get<{ keys: DesyncRow[] }>(`/tunnels/${id}/desync?all=1`).then((r) => r.keys);
