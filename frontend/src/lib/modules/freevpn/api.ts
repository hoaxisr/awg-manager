// Запросы страницы «Бесплатные VPN»: свои ручки — через общий транспорт ядра, туннели и модуль
// ядра AmneziaWG — у самого ядра (MODULES.md §6). Поля — по rust/crates/awgm-mod-freevpn; пустые
// строки модуль не отдаёт, поэтому такие поля необязательны.
import { apiFor, coreFetch } from '$lib/api/core';
import { corePath } from '$lib/api/coreBridge';

const api = apiFor('freevpn');

export type TargetMode = 'kernel' | 'native';
/** `external` — выключен, но интерфейс поднят не ядром. */
export type TunnelState = 'stopped' | 'starting' | 'running' | 'external' | 'error';
/** Конец операции — `running: false`, а не стадия. `unknown` — исход записи туннеля не подтверждён. */
export type GetWarpStage =
	| 'idle'
	| 'account'
	| 'search'
	| 'masking'
	| 'create'
	| 'swap'
	| 'done'
	| 'cancelled'
	| 'failed'
	| 'unknown';
export type LicenseWarning = 'device_limit' | 'invalid_key' | 'not_applied' | 'unverified' | 'free_tier' | 'no_key';

export interface PublicWarpAccount {
	id: string;
	publicKey: string;
	peerPublicKey: string;
	addressV4: string;
	addressV6?: string;
	clientId?: string;
	accountType?: string;
	warpPlus: boolean;
	licenseUnverified: boolean;
	hasToken: boolean;
	imported: boolean;
	createdAtUnix: number;
	tokenOrigin: 'official' | 'relay' | 'unknown';
}

export interface TunnelAccountEntry {
	tunnelMode: TargetMode;
	tunnelId: string;
	account: PublicWarpAccount;
}

export interface AwgParams {
	/** Кроме `none` и `custom` — вид пакета, который модуль собирает сам; пустая `i1` — соберёт при запуске. */
	signatureProfile: 'none' | 'custom' | 'quic_initial' | 'dns' | 'dtls';
	jc: number;
	jmin: number;
	jmax: number;
	i1?: string;
	i2?: string;
	i3?: string;
	i4?: string;
	i5?: string;
	timingJitter: boolean;
	contentPadding?: string;
	randomTrailers: boolean;
	disableCookies: boolean;
}

export interface FetchRoute {
	ifname: string;
	dns: string[];
}

export interface FreeVpnConfig {
	autoRename: boolean;
	warpApiRoute?: FetchRoute;
	scanInterface?: string;
	excludeColos: string[];
	awg: AwgParams;
}

export interface Hit {
	endpoint: string;
	handshakeMs: number;
	pingMs: number;
	colo: string;
	warp: string;
	tgOk: boolean;
}

export interface ApplyResult {
	tunnelId: string;
	name: string;
	endpoint: string;
	accountReused: boolean;
	warnings?: LicenseWarning[];
}

export interface GetWarpStatus {
	/** После перезапуска модуля счёт начинается заново: запуск различают по паре с `startedAtUnix`. */
	runId: number;
	startedAtUnix: number;
	running: boolean;
	stage: GetWarpStage;
	failedStage?: GetWarpStage;
	maskTotal: number;
	targetId?: string;
	accountCreated: boolean;
	selectedHit?: Hit;
	/** Лучший из отвечающих серверов, отброшенных только за площадку; при удаче и находках его нет. */
	fallbackHit?: Hit;
	result?: ApplyResult;
	aborted: boolean;
	errorCode?: string;
	error?: string;
}

export interface FreevpnState {
	account: PublicWarpAccount | null;
	keyChangeUnconfirmed: boolean;
	/** Аккаунт каждого туннеля модуля — и тогда, когда это основной. */
	tunnelAccounts: TunnelAccountEntry[];
	config: FreeVpnConfig;
	owned: string[];
	fetchAvailable: boolean;
	scannerAvailable: boolean;
	getWarp: GetWarpStatus;
}

export interface TunnelTarget {
	mode: TargetMode;
	id: string;
	name: string;
	endpoint: string;
	addressV4?: string;
	colo?: string;
	isWarp: boolean;
	owned: boolean;
	state: TunnelState;
	reason?: string;
	stale: boolean;
}

/** Нынешняя маскировка туннеля: смена сервера заменяет её. */
export interface TunnelMasking {
	id: string;
	/** Её подобрал модуль, и с тех пор она не менялась: у пользователя своего в ней нет. */
	generated: boolean;
	awg: AwgParams;
}

export interface FreevpnTargets {
	targets: TunnelTarget[];
	obfuscationSources: TunnelMasking[];
}

/** Туннель в ответе ядра; `handshake` — секунды Unix. */
export interface CoreTunnel {
	id: string;
	enabled: boolean;
	state: TunnelState;
	reason?: string;
	handshake?: number;
	rx: number;
	tx: number;
	stale: boolean;
}

export interface GetWarpStart {
	mode?: TargetMode;
	targetId?: string;
	excludeColos?: string[];
	endpoints?: string[];
}

export function getState(): Promise<FreevpnState> {
	return api.get('/state');
}

export function getTargets(): Promise<FreevpnTargets> {
	return api.get('/targets');
}

/** Без `excludeColos` действуют пропускаемые серверы из настроек; `[]` — не пропускать ни одного. */
export function startGetWarp(req: GetWarpStart = {}): Promise<GetWarpStatus> {
	return api.post('/get-warp/start', req);
}

export async function stopGetWarp(runId: number): Promise<void> {
	await api.post('/get-warp/stop', { runId });
}

export function saveConfig(patch: Partial<Pick<FreeVpnConfig, 'excludeColos'>>): Promise<FreeVpnConfig> {
	return api.post('/config', patch);
}

export function listCoreTunnels(): Promise<CoreTunnel[]> {
	return coreFetch(corePath('/api/tunnels'));
}

export function setTunnelEnabled(id: string, on: boolean): Promise<void> {
	return coreFetch(corePath(`/api/tunnels/${encodeURIComponent(id)}/${on ? 'start' : 'stop'}`), { method: 'POST' });
}

/** Загружен или готов загрузиться: на чистом роутере ядро грузит его с первым туннелем. */
export async function getKmodAvailable(): Promise<boolean> {
	return (await coreFetch<{ available: boolean }>(corePath('/api/kmod'))).available;
}
