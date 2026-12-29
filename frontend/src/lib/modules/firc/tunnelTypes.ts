// Прокси FIRC (swagger, types.Tunnel*): только то, что читают страницы. Правка пишет прочитанный объект целиком, поэтому
// незнакомые поля не теряются.
import type { Tunnel, TunnelState } from './groupTypes';

export interface TunnelSource {
	id?: string;
	kind: 'link' | 'subscription';
	link?: string;
	/** Только у подписки: латиница, цифры, пробел и `._-`. */
	name?: string;
	/** Секрет: на экран попадает только `hostOf`. */
	url?: string;
}

export interface TunnelConfig extends Tunnel {
	enable: boolean;
	sources?: TunnelSource[];
	/** Только у обхода без сервера: туннель FIRC или `iface:<имя>`. */
	desyncFallback?: string;
	advanced?: { kernelTcp?: boolean };
}

export interface TunnelNode {
	key: string;
	name: string;
	state: 'active' | 'down' | 'reserve' | 'excluded' | 'skipped';
	check?: { handshakeMs?: number | null; firstByteMs?: number | null } | null;
	speed?: { mbps: number };
}

export interface TunnelLive extends Omit<TunnelState, 'nodes'> {
	status: 'off' | 'starting' | 'up' | 'no_node' | 'backoff' | 'bad_config' | 'waiting' | 'uplink_down' | 'router';
	nodes?: TunnelNode[];
	subscriptions?: { name: string; error?: string }[];
	/** Только у обхода: для скольких имён способ найден. */
	desyncKeys?: number;
	/** `up` — запасной путь сейчас несёт соединения. */
	fallback?: { target: string; up: boolean };
	router?: { state: string };
}

/** Строка памяти обхода: имя и протокол. */
export interface DesyncRow {
	key: string;
	wins: number;
	closed?: boolean;
}
