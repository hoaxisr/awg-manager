// Состояние туннеля ядра — единственное место, где оно превращается в текст и цвет.
// Берут «Обзор», список и карточка.
import type { Tunnel, TunnelState } from '$lib/api/tunnels';
import type { StatusDotVariant } from '$lib/components/ui';
import { m } from '$lib/i18n';

export interface TunnelStatus {
	text: () => string;
	tone: StatusDotVariant;
	/** Пометка рядом с состоянием. */
	note?: () => string;
}

const BADGE: Partial<Record<StatusDotVariant, 'ok' | 'warn' | 'err'>> = { success: 'ok', warning: 'warn', error: 'err' };

const BY_STATE: Record<TunnelState, TunnelStatus> = {
	running: { text: () => m.tunnel_state_up(), tone: 'success' },
	starting: { text: () => m.tunnel_state_connecting(), tone: 'warning' },
	stopped: { text: () => m.tunnel_state_off(), tone: 'muted' },
	error: { text: () => m.tunnel_state_error(), tone: 'error' },
	external: { text: () => m.tunnel_state_external(), tone: 'warning' },
};

const NO_LINK: TunnelStatus = { text: () => m.tunnel_state_no_link(), tone: 'error' };

/** Текст и цвет одного состояния — там, где проверки связи и пометок нет (туннели роутера). */
export const stateStatus = (state: TunnelState): TunnelStatus => BY_STATE[state];

/** Цвет плашки `Badge state` по тону состояния. */
export const badgeState = (tone: StatusDotVariant) => BADGE[tone] ?? 'off';

export function tunnelStatus(t: Tunnel): TunnelStatus {
	// Ядро не выводит провал проверки в `state`: у поднятого туннеля он виден только здесь.
	const up = t.state === 'running' || t.state === 'starting';
	const status = up && t.check.state === 'down' ? NO_LINK : BY_STATE[t.state];
	return t.stale ? { ...status, note: () => m.tunnel_state_not_applied() } : status;
}

/** Показан как «Работает» или «Нет связи». */
export const isLive = (t: Tunnel): boolean => t.state === 'running' || (t.state === 'starting' && t.check.state === 'down');
