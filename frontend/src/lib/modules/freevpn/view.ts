// Чистые функции вида: что показать по снимку модуля и ядра. Без Svelte и запросов.
import type { SystemInfo } from '$lib/api/tunnels';
import { m } from '$lib/i18n';
import type { TunnelBackend } from '$lib/utils/backendAvailability';
import type {
	FreevpnState,
	GetWarpStage,
	GetWarpStart,
	GetWarpStatus,
	TargetMode,
} from './api';
import { errorText, warningText } from './errors';
import type { VpnRow } from './rows';
import type { Hit } from './scanApi';

export type PageView = 'loading' | 'loadError' | 'empty' | 'one' | 'many';

/** `tunnelsLoaded: false` — списка ещё не было: «нет подключений» сказать нельзя. */
export function pageView(
	s: { data: FreevpnState | null; tunnelsLoaded: boolean; loadError: unknown },
	rows: VpnRow[],
): PageView {
	// Прочитанное раньше остаётся на экране: неудачное перечитывание его не прячет.
	if (!s.data || !s.tunnelsLoaded) return s.loadError ? 'loadError' : 'loading';
	// Последнее чтение не удалось — подключение могло появиться: «нет WARP» и его кнопку не показываем.
	if (rows.length === 0) return s.loadError ? 'loadError' : 'empty';
	return rows.length === 1 ? 'one' : 'many';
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

/** Создать подключение на этом роутере нечем: и прошивка не умеет, и модуля ядра нет. */
function noBackend(info: SystemInfo | null): boolean {
	return info !== null && !info.backends.nativewg && !info.backends.kernel.available;
}

/** `dismissed` — `runKey` запуска, чей блок закрыли. */
export function failure(gw: GetWarpStatus, dismissed: string, info: SystemInfo | null): Failure | null {
	if (gw.running || runKey(gw) === dismissed) return null;
	if (gw.stage !== 'failed' && gw.stage !== 'unknown') return null;
	const code = gw.errorCode ?? '';
	const targetId = gw.targetId ?? '';
	const written = gw.result?.tunnelId ?? '';
	let text = errorText(code);
	if (gw.stage === 'unknown') text = targetId || written ? m.m_freevpn_unknown_swap() : m.m_freevpn_unknown_create();
	// Отказ назван в заголовке.
	else if (code === 'freevpn.router_refused') text = !targetId && !written && noBackend(info) ? m.m_freevpn_fail_firmware() : '';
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
export function targetGone(f: Failure, rows: VpnRow[], tunnelsLoaded: boolean): boolean {
	if (f.code === 'freevpn.tunnel_gone') return true;
	// Удалили после отказа по другой причине.
	return tunnelsLoaded && f.outcome === 'failed' && f.targetId !== '' && !rows.some((r) => r.id === f.targetId);
}

/** Туннель подключился уже после отказа: блок о неудаче над работающим подключением неверен. */
export function connectedSince(f: Failure, rows: VpnRow[]): boolean {
	return (
		f.outcome === 'failed' &&
		rows.some((r) => r.id === f.written && (r.status.code === 'working' || (r.status.code === 'paused' && r.handshake !== null)))
	);
}

/** Чем повторить: туннель, который операция уже создала, повтор меняет, а не создаёт второй. */
export function retryTarget(f: Failure, rows: VpnRow[]): string {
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
export function fallbackStart(f: Failure): GetWarpStart {
	const server: GetWarpStart = f.fallback ? { endpoints: [f.fallback.endpoint], excludeColos: [] } : {};
	return f.targetId ? { ...server, targetId: f.targetId } : server;
}

/** Почему получить WARP сейчас нечем; пусто — можно. */
export function blockedReason(state: FreevpnState): string {
	if (!state.scannerAvailable) return m.m_freevpn_err_scanner_unavailable();
	return state.account || state.fetchAvailable ? '' : m.m_freevpn_no_registration();
}

/** Вид туннеля в запросах модуля. */
export function targetMode(backend: TunnelBackend): TargetMode {
	return backend === 'kernel' ? 'kernel' : 'native';
}
