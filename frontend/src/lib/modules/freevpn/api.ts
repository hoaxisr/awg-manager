// Запросы страницы «Бесплатные VPN»: свои ручки — через общий транспорт ядра, туннели и модуль
// ядра AmneziaWG — у самого ядра (MODULES.md §6). Поля — по rust/crates/awgm-mod-freevpn; пустые
// строки модуль не отдаёт, поэтому такие поля необязательны.
import { apiFor, coreFetch } from '$lib/api/core';
import type { CardTone } from '$lib/api/card';
import type { L10n } from '$lib/api/coreModules';
import type { CheckCause, CheckSettings, Tunnel, TunnelState } from '$lib/api/tunnels';
import type { ProtonAccount } from './protonApi';
import type { FindJunkStatus } from './maskingApi';
import type { Hit, ScanStatus } from './scanApi';

export { getCheckLog } from '$lib/api/tunnels';
export type { CheckCause, CheckEntry, CheckEvent, TunnelCheck, TunnelState } from '$lib/api/tunnels';

const api = apiFor('freevpn');

export type TargetMode = 'kernel' | 'native';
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
	/** Через что идут запросы к Proton; нет — основное подключение. */
	protonApiRoute?: FetchRoute;
	scanInterface?: string;
	excludeColos: string[];
	awg: AwgParams;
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
	/** Последний ручной поиск сервера. */
	scanner: ScanStatus;
	/** Последний подбор маскировки. */
	findJunk: FindJunkStatus;
	/** Только операция пользователя; автоматическая смена — в `autoswap`. */
	getWarp: GetWarpStatus;
	/** По строке на каждый свой туннель WARP и ProtonVPN. */
	autoswap: AutoswapRow[];
	proton: ProtonAccount | null;
	/** Чем кончилось последнее обновление ключа и списка серверов; нет — удачей. */
	protonErrorCode?: string;
	/** Из-за чего: код, каким ответил бы сам запрос к Proton. */
	protonErrorCause?: string;
	/** Почему подключения остались на прежнем ключе. */
	protonMoveErrorCode?: string;
}

/** Одна смена сервера; `at` — секунды Unix. */
export interface SwapRecord {
	at: number;
	auto: boolean;
	cause?: CheckCause;
	/** Сменила автоподмена из-за задержки, мс: связь была. */
	slowMs?: number;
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
	/** Cloudflare не принял прежний ключ: вместе с сервером подключение получило новый. */
	newKey?: boolean;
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
	/** Три попытки за этот обрыв вышли: сам роутер сервер больше не меняет. Только у ProtonVPN. */
	exhausted?: boolean;
	lastAttempt?: {
		at: number;
		cause?: CheckCause;
		/** Искали сервер быстрее: нынешний отвечал за столько, мс. */
		slowMs?: number;
		/** `notFaster` — остался нынешний: быстрее нет либо его задержка не измерилась. */
		result: 'empty' | 'notFaster' | 'cancelled' | 'failed';
		errorCode: string;
	};
}

/**
 * `no_link`, `moved`, `not_warp` — сервер не проходит проверку, `swapping` — роутер сам ищет ему замену,
 * `paused` — проверять не через что.
 */
export type StatusCode =
	| 'working'
	| 'connecting'
	| 'checking'
	| 'swapping'
	| 'no_link'
	| 'moved'
	| 'not_warp'
	| 'paused'
	| 'off'
	| 'error';

/** Состояние выбирает и называет модуль (`tunnel_status.rs`): так же оно подписано на карточке «Обзора». */
export interface TunnelStatus {
	code: StatusCode;
	tone: CardTone;
	text: L10n;
}

export interface TunnelTarget {
	mode: TargetMode;
	id: string;
	name: string;
	endpoint: string;
	addressV4?: string;
	colo?: string;
	isWarp: boolean;
	isProton: boolean;
	owned: boolean;
	/** Туннель пользователя, принятый для автоматической смены сервера. */
	adopted?: boolean;
	state: TunnelState;
	status: TunnelStatus;
	reason?: string;
	stale: boolean;
}

/** Нынешняя маскировка туннеля: смена сервера заменяет её. */
export interface TunnelMasking {
	id: string;
	name: string;
	/** Её подобрал модуль, и с тех пор она не менялась: у пользователя своего в ней нет. */
	generated: boolean;
	awg: AwgParams;
}

/** Подключение, через которое можно искать сервер. `name` — имя в ядре, на экран идёт `label`. */
export interface ScanRoute {
	name: string;
	label: string;
	kind: 'wan' | 'warp' | 'tunnel';
	up: boolean;
	/** Туннель ядра; у подключения роутера его нет. */
	tunnelId?: string;
}

/** Туннель панели (`tunnelId`) либо подключение роутера (`interface` — id в NDMS). */
export interface AddressHolder {
	address: string;
	name: string;
	tunnelId?: string;
	interface?: string;
}

export interface FreevpnTargets {
	targets: TunnelTarget[];
	routes: ScanRoute[];
	obfuscationSources: TunnelMasking[];
	/** Адреса, занятые на роутере, — и не туннелями тоже. */
	usedIpv4: string[];
	/** Кем заняты; адреса, о которых это неизвестно, здесь нет. */
	usedIpv4By: AddressHolder[];
}

/** Туннель ядра — поля, нужные странице. */
export type CoreTunnel = Pick<Tunnel, 'id' | 'name' | 'wan' | 'enabled' | 'state' | 'reason' | 'handshake' | 'rx' | 'tx' | 'stale' | 'check'>;

export interface GetWarpStart {
	mode?: TargetMode;
	targetId?: string;
	excludeColos?: string[];
	endpoints?: string[];
}

export function getState(): Promise<FreevpnState> {
	return api.get('/state');
}

export function getTargets(fresh = false): Promise<FreevpnTargets> {
	return api.get(fresh ? '/targets?fresh=true' : '/targets');
}

/** Без `excludeColos` действуют пропускаемые серверы из настроек; `[]` — не пропускать ни одного. */
export function startGetWarp(req: GetWarpStart = {}): Promise<GetWarpStatus> {
	return api.post('/get-warp/start', req);
}

export async function stopGetWarp(runId: number): Promise<void> {
	await api.post('/get-warp/stop', { runId });
}

/** `protonApiRoute: null` — снова основное подключение. */
export type ConfigPatch = Partial<Pick<FreeVpnConfig, 'excludeColos' | 'scanInterface'>> & { protonApiRoute?: FetchRoute | null };

export function saveConfig(patch: ConfigPatch): Promise<FreeVpnConfig> {
	return api.post('/config', patch);
}

/** Ответ — новая строка `autoswap` этого туннеля. Выключение отменяет и идущий поиск. */
export function setAutoswap(tunnelId: string, enabled: boolean): Promise<AutoswapRow> {
	return api.post('/autoswap', { tunnelId, enabled });
}

export function listCoreTunnels(): Promise<CoreTunnel[]> {
	return coreFetch('/api/tunnels');
}

export function setTunnelEnabled(id: string, on: boolean): Promise<void> {
	return coreFetch(`/api/tunnels/${encodeURIComponent(id)}/${on ? 'start' : 'stop'}`, { method: 'POST' });
}

export type CheckPatch = Partial<Pick<CheckSettings, 'enabled' | 'intervalSec' | 'failThreshold'>> & {
	/** `null` — снять предел. */
	maxLatencyMs?: number | null;
};

/** Правит только названные поля проверки. */
export async function saveCheck(id: string, patch: CheckPatch): Promise<void> {
	await coreFetch(`/api/tunnels/${encodeURIComponent(id)}`, { method: 'PUT', body: { check: patch } });
}
