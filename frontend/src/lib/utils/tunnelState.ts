// Состояние туннеля — единственное место, где оно превращается в текст и цвет.
// Берут «Обзор», список и карточка: один туннель не может быть там разным.
import { m } from '$lib/i18n';
import type { SystemTunnel, TunnelListItem } from '$lib/types';
import { singboxDelayState, type SingboxDelayState } from '$lib/utils/singboxDelay';

export type TunnelStateKind = 'up' | 'no_link' | 'connecting' | 'off' | 'error';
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
	'status' | 'enabled' | 'backend' | 'hasAddressConflict' | 'statusDetails' | 'lastHandshake' | 'connectivityCheck'
> & { pingCheck?: Pick<TunnelListItem['pingCheck'], 'status' | 'restartCount'> };

// Сервер считает рукопожатие свежим до 3 минут (checkHandshake); ещё 30 с —
// шаг, с которым штамп приходит в панель.
const HANDSHAKE_FRESH_MS = 210_000;

function make(kind: TunnelStateKind, reason?: string): TunnelState {
	switch (kind) {
		case 'up':
			return { kind, label: m.tunnel_state_up(), tone: 'success', reason };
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

export function linkCheckEnabled(t: Pick<TunnelListItem, 'connectivityCheck'>): boolean {
	return (t.connectivityCheck?.method ?? 'http') !== 'disabled';
}

function runningState(t: StateInput, conn: Connectivity | undefined, now: number): TunnelState {
	if (t.pingCheck?.status === 'recovering') {
		const count = t.pingCheck.restartCount;
		return make('connecting', count > 0 ? m.tunnel_state_reason_restart({ count }) : m.tunnel_state_reason_lost());
	}
	const checked = linkCheckEnabled(t);
	// Проверку по рукопожатию фоновый обход не повторяет — смотрим на живой штамп.
	if (t.connectivityCheck?.method === 'handshake') {
		const at = Date.parse(t.lastHandshake ?? '');
		return now - at < HANDSHAKE_FRESH_MS ? make('up') : make('no_link', m.tunnel_state_reason_no_reply());
	}
	if (checked && conn) return conn.connected ? make('up') : make('no_link', m.tunnel_state_reason_probe());
	if (t.lastHandshake) return make('up');
	return checked ? make('connecting', m.tunnel_state_reason_checking()) : make('no_link', m.tunnel_state_reason_no_reply());
}

export function tunnelState(t: StateInput, conn?: Connectivity, now: number = Date.now()): TunnelState {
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
				? make('no_link', m.tunnel_state_reason_no_reply())
				: make('error', m.tunnel_state_reason_partial());
		case 'needs_start':
			return make('off', m.tunnel_state_reason_waiting());
		case 'needs_stop':
		case 'stopping':
			return make('off', m.tunnel_state_reason_stopping());
		case 'disabled':
			// Включён, а запись роутера опущена — след неудавшегося старта.
			return t.enabled ? make('error', m.tunnel_state_reason_failed_start()) : make('off');
		default:
			return make('off');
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
