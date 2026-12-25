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
	/** Только операция пользователя; автоматическая смена — в `autoswap`. */
	getWarp: GetWarpStatus;
	/** По строке на каждый свой туннель WARP. */
	autoswap: AutoswapRow[];
}

/** Почему проверка не прошла; `skipped_place` и `not_warp` — связь есть, но не та. */
export type CheckCause = 'no_link' | 'skipped_place' | 'not_warp';

/** Одна смена сервера; `at` — секунды Unix. */
export interface SwapRecord {
	at: number;
	auto: boolean;
	cause?: CheckCause;
	oldEndpoint: string;
	newEndpoint: string;
	oldColo?: string;
	colo?: string;
	/** Пропускаемый город, куда переехал прежний сервер; только при `skipped_place`. */
	movedTo?: string;
	/** Из поиска; нет — сервер поставлен без него. */
	pingMs?: number;
	/** Только у автоматической: нет — итога ещё нет. */
	verdict?: 'works' | 'not_working';
	/** Сервер сменили раньше, чем проверка о нём сказала: итога не будет. */
	closed?: boolean;
}

export interface AutoswapRow {
	tunnelId: string;
	enabled: boolean;
	phase: 'idle' | 'queued' | 'running';
	/** Через сколько серий неудач следующий поиск; нет — искать нечего либо поиск уже идёт. */
	nextIn?: number;
	/** Когда поставлен нынешний сервер, секунды Unix. */
	since?: number;
	/** Смен за всё время; `swaps` — последние, новые первыми. */
	total: number;
	swaps: SwapRecord[];
	/** Последняя попытка, не давшая сервера; до удачной смены. */
	lastAttempt?: { at: number; cause?: CheckCause; result: 'empty' | 'cancelled' | 'failed'; errorCode: string };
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

export interface CheckSettings {
	enabled: boolean;
	intervalSec: number;
	/** Неудач подряд до `down`. */
	failThreshold: number;
	/** Города, выход в которых — неудача: пропускаемые без того, с которым сервер поставили. */
	excludeColos: string[];
}

export interface TunnelCheck {
	settings: CheckSettings;
	/** `paused` — туннель не поднят или у роутера нет интернета; `waiting` — удачи после старта или смены сервера ещё не было. */
	state: 'off' | 'paused' | 'waiting' | 'ok' | 'failing' | 'down';
	/** Неудач подряд. */
	fails: number;
	/** Первая неудача серии, секунды Unix. */
	failingSince?: number;
	last?: { at: number; ok: boolean; latencyMs?: number; colo?: string; cause?: CheckCause };
}

/** Запись журнала проверок: проба или пауза. */
export interface CheckEntry {
	/** Номер один на весь журнал; начало — своё у каждого запуска ядра. */
	n: number;
	id: string;
	at: number;
	ok: boolean;
	latencyMs?: number;
	colo?: string;
	cause?: CheckCause;
	/** 0 — пробы не было. */
	threshold: number;
	transition?: 'failed' | 'recovered' | 'paused' | 'resumed';
	/** Первая проба нового сервера. */
	serverChanged?: boolean;
}

/** Кадр потока `pingcheck`. */
export interface CheckStreamEvent {
	entry: CheckEntry;
	check: TunnelCheck;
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
	check: TunnelCheck;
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

/** Ответ — новая строка `autoswap` этого туннеля. Выключение отменяет и идущий поиск. */
export function setAutoswap(tunnelId: string, enabled: boolean): Promise<AutoswapRow> {
	return api.post('/autoswap', { tunnelId, enabled });
}

export function listCoreTunnels(): Promise<CoreTunnel[]> {
	return coreFetch(corePath('/api/tunnels'));
}

export function setTunnelEnabled(id: string, on: boolean): Promise<void> {
	return coreFetch(corePath(`/api/tunnels/${encodeURIComponent(id)}/${on ? 'start' : 'stop'}`), { method: 'POST' });
}

export type CheckPatch = Partial<Pick<CheckSettings, 'enabled' | 'intervalSec' | 'failThreshold'>>;

/** Правит только названные поля проверки. */
export async function saveCheck(id: string, patch: CheckPatch): Promise<void> {
	await coreFetch(corePath(`/api/tunnels/${encodeURIComponent(id)}`), { method: 'PUT', body: { check: patch } });
}

/** Записи с номером больше `after`, старые — первыми; `next` — последний выданный номер. */
export function getCheckLog(id: string, after = 0): Promise<{ entries: CheckEntry[]; next: number }> {
	return coreFetch(corePath(`/api/pingcheck/log?id=${encodeURIComponent(id)}&after=${after}`));
}

/** Загружен или готов загрузиться: на чистом роутере ядро грузит его с первым туннелем. */
export async function getKmodAvailable(): Promise<boolean> {
	return (await coreFetch<{ available: boolean }>(corePath('/api/kmod'))).available;
}
