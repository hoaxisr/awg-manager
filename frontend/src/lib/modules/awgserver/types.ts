// Формы ответов модуля awgserver (rust/crates/awgm-mod-awgserver/BEHAVIOR.md). Секретных полей нет (B7).

export type ServerState = 'running' | 'stopped' | 'missing' | 'mismatch' | 'unknown';
/** Отказ роутера или ядра: почему `unknown`, почему нет политик. */
export interface Reason {
	code: string;
	message: string;
	details?: Record<string, unknown>;
}
export type ServerMode = '2.0' | '3.1';
export type ServerNat = 'full' | 'internet-only' | 'none';

export interface PeerView {
	id: string;
	name: string;
	publicKey: string;
	address: string;
	enabled: boolean;
	hasSecret: boolean;
	dns: string[];
	allowedIps: string[];
	remoteSubnets: string[];
	online?: boolean;
	handshake?: number;
	endpoint?: string;
	rx?: number;
	tx?: number;
}

export interface ServerView {
	id: string;
	name: string;
	mode: ServerMode;
	address: string;
	prefix: number;
	port: number;
	mtu: number;
	publicKey: string;
	asc: Record<string, string | number | boolean>;
	endpointHost?: string;
	dns: string[];
	nat: ServerNat;
	lanSegments: string[];
	policy?: string;
	link?: { ndms: string; kernel: string };
	state: ServerState;
	/** Только при `unknown`. */
	reason?: Reason;
	endpoint?: string;
	foreignAcl?: string[];
	peers: PeerView[];
}

/** Строка списка `GET /servers`. «На связи», версию и адрес для клиентов модуль пока не отдаёт. */
export interface ServerRow {
	id: string;
	name: string;
	port: number;
	address: string;
	prefix: number;
	peers: number;
	state: ServerState;
	reason?: Reason;
	online?: number;
	mode?: ServerMode;
	endpoint?: string;
}

/** Живые данные пира из потока `awgserver.peers` (B29). */
export type PeerLive = Pick<PeerView, 'id' | 'online' | 'handshake' | 'endpoint' | 'rx' | 'tx'>;

export interface PeersEvent {
	server: string;
	peers: PeerLive[];
}

export interface ServerOptions {
	/** Нет — свободных не осталось. */
	subnet?: string;
	port?: number;
	segments: { id: string; name: string; subnet: string }[];
	policies: { id: string; name: string }[];
	policiesReason?: Reason;
	endpointHost?: string;
	modes: ServerMode[];
}
