import { m } from '$lib/i18n';
import { formatMs } from './format';

/** Нужное из `TunnelCheck`: модули знают его по-своему. */
interface Check {
	state: string;
	last?: { ok: boolean; latencyMs?: number };
}

/** Задержка последней проверки; пусто — проверки сейчас нет или она разошлась с «Работает»: одиночная неудача — ещё не обрыв. */
export function latencyText(check: Check | null): string {
	if (!check?.last || !['ok', 'down'].includes(check.state)) return '';
	const { latencyMs, ok } = check.last;
	if (latencyMs !== undefined) return formatMs(latencyMs);
	return ok ? '' : m.tunnel_check_silent();
}
