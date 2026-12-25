// Чистые функции вида: что показать по снимку модуля и ядра. Без Svelte и запросов.
import { formatLocale, m } from '$lib/i18n';
import { formatDate } from '$lib/utils/format';
import type {
	AutoswapRow,
	AwgParams,
	CoreTunnel,
	FreevpnState,
	GetWarpStage,
	GetWarpStart,
	GetWarpStatus,
	Hit,
	PublicWarpAccount,
	TargetMode,
	TunnelCheck,
	TunnelMasking,
	TunnelState,
	TunnelTarget,
} from './api';
import { errorText, warningText } from './errors';

export type PageView = 'loading' | 'down' | 'loadError' | 'empty' | 'one' | 'many';
/** `noLink` — сервер не проходит проверку, `swapping` — роутер сам ищет ему замену, `paused` — проверять не через что. */
export type TunnelStatus = 'working' | 'connecting' | 'checking' | 'noLink' | 'swapping' | 'paused' | 'off' | 'error';

export interface WarpRow {
	id: string;
	name: string;
	mode: TargetMode;
	endpoint: string;
	colo: string;
	addressV4: string;
	enabled: boolean;
	status: TunnelStatus;
	reason: string;
	stale: boolean;
	/** Секунды Unix; `null` — рукопожатия не было. */
	handshake: number | null;
	rx: number;
	tx: number;
	account: PublicWarpAccount | null;
	/** Аккаунт свой, а не основной: действия страницы над аккаунтом его не касаются. */
	ownAccount: boolean;
	/** У подключения своя маскировка, а не подобранная и не та, что в настройках: смена сервера её сотрёт. */
	ownMasking: boolean;
	/** Нет — ядро о туннеле ещё не ответило. */
	check: TunnelCheck | null;
	/** Нет — модуль свои туннели ещё не прочитал. */
	auto: AutoswapRow | null;
}

const SIGNATURE = ['i1', 'i2', 'i3', 'i4', 'i5', 'contentPadding'] as const;

function sameMasking(a: AwgParams, b: AwgParams): boolean {
	return (
		a.signatureProfile === b.signatureProfile &&
		a.jc === b.jc &&
		// При jc = 0 размеры не действуют: модуль пишет в туннель нули.
		(a.jc === 0 || (a.jmin === b.jmin && a.jmax === b.jmax)) &&
		a.timingJitter === b.timingJitter &&
		a.randomTrailers === b.randomTrailers &&
		a.disableCookies === b.disableCookies &&
		SIGNATURE.every((k) => (a[k] ?? '') === (b[k] ?? ''))
	);
}

/** Строка — свой туннель WARP. Нет его в ответе ядра — строка остаётся, без рукопожатия и счётчиков. */
export function warpRows(
	targets: TunnelTarget[],
	core: CoreTunnel[],
	state: FreevpnState,
	masking: TunnelMasking[],
): WarpRow[] {
	const main = state.account;
	return targets
		.filter((t) => t.owned && t.isWarp)
		.map((t) => {
			const c = core.find((x) => x.id === t.id);
			const { state: tunnelState, reason, stale } = c ?? t;
			const enabled = c?.enabled ?? (t.state !== 'stopped' && t.state !== 'external');
			// Запись есть у каждого туннеля модуля; основной аккаунт узнаётся по ключу.
			const recorded = state.tunnelAccounts.find((a) => a.tunnelId === t.id)?.account;
			const ownAccount = recorded !== undefined && recorded.publicKey !== main?.publicKey;
			const mask = masking.find((x) => x.id === t.id);
			const check = c?.check ?? null;
			const auto = state.autoswap.find((a) => a.tunnelId === t.id) ?? null;
			return {
				id: t.id,
				name: t.name,
				mode: t.mode,
				endpoint: t.endpoint,
				colo: t.colo ?? '',
				addressV4: t.addressV4 ?? '',
				enabled,
				status: tunnelStatus(enabled, tunnelState, check, auto?.phase === 'running'),
				reason: reason ?? '',
				stale,
				handshake: c?.handshake ?? null,
				rx: c?.rx ?? 0,
				tx: c?.tx ?? 0,
				account: ownAccount ? recorded : main,
				ownAccount,
				ownMasking: mask !== undefined && !mask.generated && !sameMasking(mask.awg, state.config.awg),
				check,
				auto,
			};
		});
}

/** Проверка выключена вместе с подключением или сама: её прежние итоги — не о нынешнем. */
export function unchecked(row: WarpRow): boolean {
	return !row.enabled || row.check?.state === 'off';
}

/** Время последней связи; год — только если он не текущий. */
export function contactText(handshake: number | null): string {
	if (handshake === null) return m.m_freevpn_no_contact();
	const at = new Date(handshake * 1000);
	if (at.getFullYear() === new Date().getFullYear()) return formatDate(at.toISOString());
	return at.toLocaleString(formatLocale(), {
		year: 'numeric',
		month: '2-digit',
		day: '2-digit',
		hour: '2-digit',
		minute: '2-digit',
		second: '2-digit',
	});
}

/** `tunnelsLoaded: false` — списка ещё не было: «нет подключений» сказать нельзя. */
export function pageView(
	s: { data: FreevpnState | null; tunnelsLoaded: boolean; down: unknown; loadError: unknown },
	rows: WarpRow[],
): PageView {
	if (s.down) return 'down';
	// Прочитанное раньше остаётся на экране: неудачное перечитывание его не прячет.
	if (!s.data || !s.tunnelsLoaded) return s.loadError ? 'loadError' : 'loading';
	// Последнее чтение не удалось — подключение могло появиться: «нет WARP» и его кнопку не показываем.
	if (rows.length === 0) return s.loadError ? 'loadError' : 'empty';
	return rows.length === 1 ? 'one' : 'many';
}

/** `searching` — автоматическая смена сервера идёт. */
export function tunnelStatus(
	enabled: boolean,
	state: TunnelState,
	check: TunnelCheck | null = null,
	searching = false,
): TunnelStatus {
	if (!enabled) return 'off';
	if (state === 'error') return 'error';
	const byState = state === 'running' ? 'working' : 'connecting';
	switch (check?.state) {
		case 'ok':
		case 'failing':
			return 'working';
		case 'waiting':
			return searching ? 'swapping' : 'checking';
		case 'down':
			if (searching) return 'swapping';
			// Сервер снова ответил, но обрыв ядро закрывает второй удачей подряд.
			return check.last?.ok ? 'checking' : 'noLink';
		case 'paused':
			// Без неудачной пробы это не обрыв: интерфейс ещё поднимается или проверка начинается заново.
			return check.last?.cause === 'no_link' ? 'paused' : byState;
		default:
			// Проверки нет: о сервере она ничего не говорит.
			return byState;
	}
}

export type StepId = 'account' | 'search' | 'masking' | 'create' | 'swap';

/** Шаг, на котором операция стоит или кончилась; `null` — ни на каком. */
function stepOf(gw: GetWarpStatus): StepId | null {
	const stage: GetWarpStage = gw.failedStage ?? gw.stage;
	switch (stage) {
		case 'account':
			// У смены сервера своего шага «аккаунт» нет: регистрация там — часть поиска.
			return gw.targetId ? 'search' : 'account';
		case 'search':
		case 'masking':
		case 'create':
		case 'swap':
			return stage;
		default:
			return null;
	}
}

export function steps(gw: GetWarpStatus): { id: StepId; state: 'done' | 'now' | 'todo' }[] {
	const current = stepOf(gw);
	const ids: StepId[] = [
		...(gw.targetId ? [] : (['account'] as const)),
		'search',
		...(current === 'masking' || gw.maskTotal > 0 ? (['masking'] as const) : []),
		gw.targetId ? 'swap' : 'create',
	];
	const at = gw.stage === 'done' ? ids.length : current ? ids.indexOf(current) : -1;
	return ids.map((id, i) => ({ id, state: i < at ? 'done' : i === at ? 'now' : 'todo' }));
}

export interface Failure {
	/** `unknown` — не отказ: подключение могло появиться, а сервер — смениться. */
	outcome: 'failed' | 'unknown';
	/** `runKey` запуска. */
	run: string;
	stage: StepId;
	code: string;
	text: string;
	/** Дословный отказ роутера или модуля: прячется под «Подробности». */
	reason: string;
	/** Повтор без перемен кончится тем же. */
	final: boolean;
	targetId: string;
	/** Туннель, который операция успела записать: он есть и уже на новом сервере. */
	written: string;
	fallback: Hit | null;
}

/** Отличает запуск от прежних: одного `runId` мало — после перезапуска модуля он снова с 1. */
export function runKey(gw: GetWarpStatus): string {
	return `${gw.runId}:${gw.startedAtUnix}`;
}

/** Отказы, у которых есть дословная причина. */
const WITH_REASON = ['freevpn.router_refused', 'freevpn.invalid_input', 'freevpn.tunnel_error'];
const FINAL = ['freevpn.router_refused', 'freevpn.invalid_input', 'freevpn.not_owned'];

/** `dismissed` — `runKey` запуска, чей блок закрыли. */
export function failure(gw: GetWarpStatus, dismissed: string, kmodAvailable: boolean | null): Failure | null {
	if (gw.running || runKey(gw) === dismissed) return null;
	if (gw.stage !== 'failed' && gw.stage !== 'unknown') return null;
	const code = gw.errorCode ?? '';
	const targetId = gw.targetId ?? '';
	const written = gw.result?.tunnelId ?? '';
	let text = errorText(code);
	if (gw.stage === 'unknown') text = targetId || written ? m.m_freevpn_unknown_swap() : m.m_freevpn_unknown_create();
	// Отказ назван в заголовке. Ядро создаёт подключение без своего модуля только на новой прошивке.
	else if (code === 'freevpn.router_refused') text = !targetId && !written && kmodAvailable === false ? m.m_freevpn_fail_firmware() : '';
	// Общий текст зовёт проверить введённое, а здесь негодно сохранённое.
	else if (code === 'freevpn.invalid_input') text = m.m_freevpn_fail_saved_data();
	return {
		outcome: gw.stage,
		run: runKey(gw),
		stage: stepOf(gw) ?? 'search',
		code,
		text,
		reason: WITH_REASON.includes(code) ? (gw.error ?? '') : '',
		final: FINAL.includes(code),
		targetId,
		written,
		fallback: gw.fallbackHit ?? null,
	};
}

/** Подключения, чей сервер меняли, уже нет: повторять нечего, а блок занял бы место «Получить WARP». */
export function targetGone(f: Failure, rows: WarpRow[], tunnelsLoaded: boolean): boolean {
	if (f.code === 'freevpn.tunnel_gone') return true;
	// Удалили после отказа по другой причине.
	return tunnelsLoaded && f.outcome === 'failed' && f.targetId !== '' && !rows.some((r) => r.id === f.targetId);
}

/** Туннель подключился уже после отказа: блок о неудаче над работающим подключением неверен. */
export function connectedSince(f: Failure, rows: WarpRow[]): boolean {
	return (
		f.outcome === 'failed' &&
		rows.some((r) => r.id === f.written && (r.status === 'working' || (r.status === 'paused' && r.handshake !== null)))
	);
}

/** Чем повторить: туннель, который операция уже создала, повтор меняет, а не создаёт второй. */
export function retryTarget(f: Failure, rows: WarpRow[]): string {
	return f.targetId || (rows.some((r) => r.id === f.written) ? f.written : '');
}

/** Итог, о котором говорит уведомление, а не блок: один раз на запуск, видели его ход или нет. */
export function runNews(gw: GetWarpStatus): string {
	if (gw.running) return '';
	if (gw.errorCode === 'freevpn.tunnel_gone') return gw.targetId ? m.m_freevpn_swap_gone() : errorText(gw.errorCode);
	return (gw.result?.warnings ?? []).map(warningText).join(' ');
}

/** Ход операции был на странице и пропал без итога: её отменили в другом месте или модуль перезапустился. */
export function quietEnd(gw: GetWarpStatus): string {
	if (gw.stage === 'idle') return m.m_freevpn_interrupted();
	if (gw.stage !== 'cancelled') return '';
	return gw.targetId ? m.m_freevpn_cancelled_swap() : m.m_freevpn_cancelled_get();
}

/** Подключиться через запасной сервер; запасного нет — обычный повтор, и пропускаемые остаются в силе. */
export function fallbackStart(f: Failure, mode: TargetMode | undefined): GetWarpStart {
	const server: GetWarpStart = f.fallback ? { endpoints: [f.fallback.endpoint], excludeColos: [] } : {};
	return f.targetId ? { ...server, targetId: f.targetId } : { ...server, mode };
}

/** Почему получить WARP сейчас нечем; пусто — можно. */
export function blockedReason(state: FreevpnState): string {
	if (!state.scannerAvailable) return m.m_freevpn_err_scanner_unavailable();
	return state.account || state.fetchAvailable ? '' : m.m_freevpn_no_registration();
}

/** Без ответа ядра вид выбирает модуль. */
export function pickMode(kmodAvailable: boolean | null): TargetMode | undefined {
	if (kmodAvailable === null) return undefined;
	return kmodAvailable ? 'kernel' : 'native';
}
