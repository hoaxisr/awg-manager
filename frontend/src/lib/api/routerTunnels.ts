// Туннели роутера: подключения WireGuard из интерфейса Keenetic — rust/crates/awgm-core/src/tunnel/router.rs.
import { coreFetch } from '$lib/api/core';
import type { AwgParams, TunnelState } from '$lib/api/tunnels';

/** Маскировка целиком: все 16 полей, пусто — `0` или `''`. */
export type RouterAsc = Required<
	Pick<AwgParams, 'jc' | 'jmin' | 'jmax' | 's1' | 's2' | 's3' | 's4' | 'h1' | 'h2' | 'h3' | 'h4' | 'i1' | 'i2' | 'i3' | 'i4' | 'i5'>
>;

/** `handshake` (секунды Unix) и счётчиков нет, пока их не прочитать. */
export interface RouterTunnel {
	id: string;
	name: string;
	awg: boolean;
	endpoint: string;
	state: Extract<TunnelState, 'stopped' | 'starting' | 'running'>;
	handshake?: number;
	rx?: number;
	tx?: number;
}

export interface RouterTunnelCard extends RouterTunnel {
	asc: RouterAsc;
	/** Есть параметры 3.x: правка их сохраняет, «убрать маскировку» снимает. */
	awg3: boolean;
}

const one = (id: string) => `/api/router-tunnels/${encodeURIComponent(id)}`;

export const listRouterTunnels = () => coreFetch<RouterTunnel[]>('/api/router-tunnels');
export const getRouterTunnel = (id: string) => coreFetch<RouterTunnelCard>(one(id));
export const putAsc = (id: string, asc: RouterAsc) => coreFetch<void>(`${one(id)}/asc`, { method: 'PUT', body: asc });
