// Формы ответов модуля awgserver (rust/crates/awgm-mod-awgserver/BEHAVIOR.md). Секретных полей нет (B7).

export type ServerState = 'running' | 'stopped' | 'missing' | 'mismatch' | 'unknown';
/** Отказ роутера или ядра: почему `unknown`, почему нет политик. */
export interface Reason {
	code: string;
	message: string;
	details?: Record<string, unknown>;
}
export type AwgMode = '2.0' | '3.1';
/** `wireguard` — только у принятого из Keenetic: в форме создания его нет. */
export type ServerMode = AwgMode | 'wireguard';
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
	/** Из домашних сетей открыты клиенты и сети за ними, а клиенты — друг другу (B46). */
	clientsAccess: boolean;
	policy?: string;
	link?: { ndms: string; kernel: string };
	state: ServerState;
	/** Только при `unknown`. */
	reason?: Reason;
	endpoint?: string;
	foreignAcl?: string[];
	/** Только когда восстановить нечем: ключа сервера в записи нет. */
	restorable?: false;
	/** Принят из Keenetic: его можно вернуть. */
	adopted?: true;
	/** Чем принятый в Keenetic разошёлся с записью, словами; пусто — совпадает, нет — не принят или не прочитан. */
	drift?: string[];
	peers: PeerView[];
}

/** Строка `GET /foreign`: сервер WireGuard, заведённый в самом Keenetic. */
export interface ForeignServer {
	ndms: string;
	name: string;
	/** «10.20.0.1/24»; нет — адрес не задан. */
	subnet?: string;
	port?: number;
	peers: number;
	awg: boolean;
	state: 'running' | 'stopped';
	builtin: boolean;
}

/** Строка списка `GET /servers`. `online` нет — прочитать не удалось. */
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
	restorable?: false;
	mode?: ServerMode;
	endpoint?: string;
}

/** Сигнатура I1–I5 клиента; создаёт браузер, на экране полей нет. */
export interface PeerSignature {
	profile: string;
	i1: string;
	i2: string;
	i3: string;
	i4: string;
	i5: string;
}

/** `GET …/peer-options`. */
export interface PeerOptions {
	/** Нет — свободных не осталось. */
	address?: string;
	homeOnly: string[];
	allButHome: string[];
}

/** `POST …/peers` (B17). `address` нет — модуль берёт первый свободный. */
export interface NewPeer {
	name: string;
	address?: string;
	dns: string[];
	/** Пустой — весь трафик. */
	allowedIps: string[];
	remoteSubnets: string[];
	signature?: PeerSignature;
}

/** `PUT …/peers/{pid}`: меняется только присланное. */
export type PeerPatch = Partial<Omit<NewPeer, 'signature'>> & { enabled?: boolean };

/** Живые данные пира: в `GET /servers/{id}` и в потоке `awgserver.peers` (B29). */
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
	/** LAN-адрес роутера; нет — не определён. */
	routerDns?: string;
	modes: ServerMode[];
}

/** `POST /servers` (B8). Доступа здесь нет: модуль создаёт с «интернет и без сегментов», прочее — `PUT`. */
export interface NewServer {
	name: string;
	mode: AwgMode;
	address: string;
	prefix: number;
	port: number;
	endpointHost?: string;
}

/** Строка итога «Применить заново»; `message` — слова модуля, для незнакомого `what`. */
export interface ApplyNote {
	what: string;
	name: string;
	peer?: string;
	message?: string;
}

/** `dropped` — из записи не поставлено, `left` — стоит сверх записи и не тронуто (B26). */
export interface Applied {
	dropped: ApplyNote[];
	left: ApplyNote[];
}

/** `PUT /servers/{id}` (B14): раздел целиком — не присланное необязательное снимается. */
export interface ServerSettings {
	name: string;
	address: string;
	prefix: number;
	port: number;
	mtu: number;
	/** Пустой ключ защиты заголовков — прежний. */
	asc: ServerView['asc'];
	endpointHost?: string;
	dns: string[];
	nat: ServerNat;
	lanSegments: string[];
	clientsAccess: boolean;
	policy?: string;
	/** Согласие, что выданные файлы перестанут работать (B15). */
	reissue?: boolean;
}
