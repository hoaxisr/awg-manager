import { m } from '$lib/i18n';

export const SINGBOX_DELAY_OK_MS = 200;
export const SINGBOX_DELAY_SLOW_MS = 500;

export type SingboxDelayState = 'ok' | 'slow' | 'fail' | 'unknown' | 'stopped';

export interface SingboxDelayInput {
	latest: number | undefined;
	running?: boolean;
}

export function singboxDelayState(input: SingboxDelayInput): SingboxDelayState {
	const { latest, running } = input;
	if (running === false) return 'stopped';
	if (latest === undefined || latest < 0) return 'unknown';
	// Ноль — уже итог: бэкенд повторяет неудачную пробу сам (delaychecker Probe).
	if (latest === 0) return 'fail';
	if (latest < SINGBOX_DELAY_OK_MS) return 'ok';
	if (latest < SINGBOX_DELAY_SLOW_MS) return 'slow';
	return 'slow';
}

export function singboxDelayLabel(state: SingboxDelayState, latest?: number): string {
	if (state === 'stopped') return m.tunnels_state_stopped();
	if (state === 'fail') return m.tunnels_state_delay_timeout();
	if (state === 'unknown' || latest === undefined) return '—';
	return m.tunnels_state_delay_ms({ ms: latest });
}

export function singboxDelayFromHistory(
	history: number[],
	options?: { running?: boolean },
): { state: SingboxDelayState; label: string; latest: number | undefined } {
	const latest = history.length > 0 ? history[history.length - 1] : undefined;
	const state = singboxDelayState({ latest, ...options });
	const label = singboxDelayLabel(state, latest);
	return { state, label, latest };
}
