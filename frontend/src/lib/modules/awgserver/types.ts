// Формы ответов модуля awgserver (rust/crates/awgm-mod-awgserver/BEHAVIOR.md). Секретных полей нет (B7).

export type ServerState = 'running' | 'stopped' | 'missing' | 'mismatch';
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
	endpoint?: string;
	foreignAcl: string[];
	peers: PeerView[];
}

/** Строка списка `GET /servers`; состояния и «на связи» модуль пока не отдаёт. */
export interface ServerRow {
	id: string;
	name: string;
	port: number;
	address: string;
	prefix: number;
	peers: number;
	state?: ServerState;
	online?: number;
}

export interface ServerOptions {
	subnet: string;
	port: number;
	segments: { id: string; name: string; subnet: string }[];
	policies: { id: string; name: string }[];
	endpointHost?: string;
	modes: ServerMode[];
}
