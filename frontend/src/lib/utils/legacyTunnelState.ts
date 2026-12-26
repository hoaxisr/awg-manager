// 2.x, до задачи 19.
// Состояние туннеля — единственное место, где оно превращается в текст и цвет.
// Берут «Обзор», список и карточка: один туннель не может быть там разным.
import { m } from '$lib/i18n';
import type { SystemTunnel, TunnelListItem } from '$lib/types';
import { formatRelativeTime } from '$lib/utils/format';
import { serverNow } from '$lib/utils/serverClock';
import { singboxDelayState, type SingboxDelayState } from '$lib/utils/singboxDelay';
import { isTunnelOn } from '$lib/utils/tunnelStatus';

export type TunnelStateKind = 'up' | 'idle' | 'no_link' | 'connecting' | 'off' | 'error';
export type TunnelStateTone = 'success' | 'danger' | 'warning' | 'muted';

/** Цвет состояния для плашки Badge. */
export const TONE_BADGE = { success: 'ok', danger: 'err', warning: 'warn', muted: 'off' } as const;

/** Итог проверки связи через туннель; undefined вместо него — ещё не проверяли. */
export interface Connectivity {
	connected: boolean;
	latency: number | null;
}

export interface TunnelState {
	kind: TunnelStateKind;
	label: string;
	tone: TunnelStateTone;
	/** Почему так — коротко, со строчной буквы. */
	reason?: string;
}

type StateInput = Pick<
	TunnelListItem,
	'status' | 'enabled' | 'backend' | 'hasAddressConflict' | 'statusDetails' | 'lastHandshake' | 'startedAt' | 'connectivityCheck'
> & { pingCheck?: Pick<TunnelListItem['pingCheck'], 'status' | 'restartCount'> };

/** Порядок состояний при сортировке списка: сначала живое, выключенное — в конце. */
const KIND_RANK: Record<TunnelStateKind, number> = { up: 0, idle: 1, connecting: 2, no_link: 3, error: 4, off: 5 };
export const stateRank = (s: TunnelState): number => KIND_RANK[s.kind];

// Сервер считает рукопожатие свежим до 3 минут (checkHandshake); ещё 30 с —
// шаг, с которым штамп приходит в панель.
const HANDSHAKE_FRESH_MS = 210_000;
/** Столько после запуска ждём первого рукопожатия, прежде чем говорить «Нет связи». */
const STARTUP_MS = 60_000;
/** Насколько рукопожатие этого запуска может оказаться раньше startedAt. */
const HANDSHAKE_SKEW_MS = 15_000;

function make(kind: TunnelStateKind, reason?: string): TunnelState {
	switch (kind) {
		case 'up':
			return { kind, label: m.tunnel_state_up(), tone: 'success', reason };
		case 'idle':
			return { kind, label: m.tunnel_state_idle(), tone: 'muted', reason };
		case 'no_link':
			return { kind, label: m.tunnel_state_no_link(), tone: 'danger', reason };
		case 'connecting':
			return { kind, label: m.tunnel_state_connecting(), tone: 'warning', reason };
		case 'error':
			return { kind, label: m.tunnel_state_error(), tone: 'danger', reason };
		case 'off':
			return { kind, label: m.tunnel_state_off(), tone: 'muted', reason };
	}
}

/**
 * Почему переключатель недоступен; undefined — доступен. Занятый адрес мешает
 * только включить: роутер не поднимет второй туннель с тем же адресом, а
 * выключить уже поднятый ничто не мешает.
 */
export function toggleBlock(t: Pick<TunnelListItem, 'locked' | 'hasAddressConflict' | 'status'>): string | undefined {
	if (t.locked) return m.tunnels_card_locked_title();
	return t.hasAddressConflict && !isTunnelOn(t.status) ? m.tunnels_card_conflict_title() : undefined;
}

export function linkCheckEnabled(t: Pick<TunnelListItem, 'connectivityCheck'>): boolean {
	return (t.connectivityCheck?.method ?? 'http') !== 'disabled';
}

/** Штамп рукопожатия этого запуска; NaN — рукопожатия ещё не было. */
function handshakeStamp(t: StateInput): number {
	const stamp = Date.parse(t.lastHandshake ?? '');
	// Штамп переживает выключение: старше запуска — от прошлого раза. startedAt —
	// время подъёма от NDMS; запасное, из хранилища, пишется на секунды позже
	// подъёма, и рукопожатие бывает раньше него — отсюда допуск.
	return stamp < Date.parse(t.startedAt ?? '') - HANDSHAKE_SKEW_MS ? NaN : stamp;
}

/** Первая минута после запуска. */
const starting = (t: StateInput, now: number): boolean => now - Date.parse(t.startedAt ?? '') < STARTUP_MS;

/** Ответа сервера нет: сразу после запуска это ещё не «Нет связи». */
function noReply(t: StateInput, now: number): TunnelState {
	if (starting(t, now)) return make('connecting');
	return make('no_link', m.tunnel_state_reason_no_reply());
}

function runningState(t: StateInput, conn: Connectivity | undefined, now: number): TunnelState {
	if (t.pingCheck?.status === 'recovering') {
		const count = t.pingCheck.restartCount;
		if (count <= 0) return make('connecting', m.tunnel_state_reason_lost());
		// Kernel-туннель мониторинг не перезапускает (#1474): это счётчик попыток.
		return make('connecting', t.backend === 'kernel' ? m.tunnel_state_reason_attempt({ count }) : m.tunnel_state_reason_restart({ count }));
	}
	const stamp = handshakeStamp(t);
	const fresh = now - stamp < HANDSHAKE_FRESH_MS;
	if (t.connectivityCheck?.method === 'handshake') {
		// Проверку по рукопожатию фоновый обход не повторяет: живой штамп новее её
		// итога. Штампа ещё нет — судит сервер, а до его ответа туннель подключается,
		// но не дольше первой минуты: ответа может не быть вовсе.
		if (!Number.isNaN(stamp)) return fresh ? make('up') : noReply(t, now);
		if (!conn && starting(t, now)) return make('connecting', m.tunnel_state_reason_checking());
		return conn?.connected ? make('up') : noReply(t, now);
	}
	const checked = linkCheckEnabled(t);
	if (checked && conn) return conn.connected ? make('up') : make('no_link', m.tunnel_state_reason_probe());
	if (fresh) return make('up');
	if (checked) return make('connecting', m.tunnel_state_reason_checking());
	// Проверка выключена, судить можно только по штампу. Старый — не отказ: без
	// трафика рукопожатия не обновляются.
	if (Number.isNaN(stamp)) return noReply(t, now);
	return make('idle', m.tunnel_state_reason_last_link({ ago: formatRelativeTime(new Date(stamp), now) }));
}

export function tunnelState(t: StateInput, conn?: Connectivity, now: number = serverNow()): TunnelState {
	if (t.hasAddressConflict) return make('error', m.tunnel_state_reason_conflict());
	switch (t.status) {
		case 'running':
			return runningState(t, conn, now);
		case 'starting':
			return make('connecting');
		case 'broken':
			// statusDetails приходит только у обфусцированных и написан для человека.
			if (t.statusDetails) return make('error', t.statusDetails);
			// NativeWG: интерфейс поднят, рукопожатия нет. Ядро: рассыпалась сама запись.
			return t.backend === 'nativewg'
				? noReply(t, now)
				: make('error', m.tunnel_state_reason_partial());
		case 'needs_start':
			return make('off', m.tunnel_state_reason_waiting());
		case 'needs_stop':
		case 'stopping':
			return make('off', m.tunnel_state_reason_stopping());
		default:
			// stopped, disabled, not_created и незнакомые: включённый туннель стоит, а
			// почему — сервер не говорит (сорвался запуск или опущен на роутере).
			return t.enabled ? make('error', m.tunnel_state_reason_not_running()) : make('off');
	}
}

export function systemTunnelState(t: SystemTunnel, conn?: Connectivity): TunnelState {
	if (t.status !== 'up') return make('off');
	if (conn) return conn.connected ? make('up') : make('no_link', m.tunnel_state_reason_probe());
	return t.peer?.online ? make('up') : make('no_link', m.tunnel_state_reason_no_reply());
}

export interface PingView {
	/** «45 мс» или прочерк. */
	label: string;
	state: SingboxDelayState;
	title: string;
}

/** Пинг через туннель. Шкала цвета — та же, что у выходов sing-box. */
export function pingView(conn: Connectivity | undefined): PingView {
	const title = m.tunnel_ping_recheck();
	if (conn && !conn.connected) return { label: '—', state: 'fail', title };
	if (conn?.latency == null) return { label: '—', state: 'unknown', title };
	return {
		label: m.tunnels_state_delay_ms({ ms: conn.latency }),
		// Меньше миллисекунды — тоже ответ, а не «нет ответа».
		state: singboxDelayState({ latest: Math.max(1, conn.latency) }),
		title,
	};
}

/** Пинг управляемого туннеля; undefined — туннель не работает или проверка выключена. */
export function tunnelPing(
	t: Pick<TunnelListItem, 'status' | 'connectivityCheck' | 'hasAddressConflict'>,
	conn: Connectivity | undefined,
): PingView | undefined {
	if ((t.status !== 'running' && t.status !== 'broken') || t.hasAddressConflict || !linkCheckEnabled(t)) return undefined;
	if (t.connectivityCheck?.method === 'handshake') return { label: '—', state: 'unknown', title: m.tunnel_ping_by_handshake() };
	return pingView(conn);
}
