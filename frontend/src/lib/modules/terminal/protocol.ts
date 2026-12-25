// Протокол соединения с модулем: rust/crates/awgm-mod-terminal/BEHAVIOR.md, «API и события».

/** Закрытие сеанса: путь модуля и полный адрес — `sendBeacon` идёт мимо `apiFor`. */
export const CLOSE_PATH = '/close';
export const CLOSE_URL = `/api/m/terminal${CLOSE_PATH}`;

export type Phase = 'connecting' | 'connected' | 'lost' | 'elsewhere' | 'taken' | 'closed' | 'ended' | 'noLogin';

export type ServerMsg =
	| { t: 'hello'; sid: string; from: number; to: number; reset: boolean; pre?: string }
	| { t: 'exit'; code?: number; signal?: number };

/** Путь соединения внутри модуля; узел, схему и билет добавляет `apiFor`. */
export function wsPath(q: { client: string; sid?: string; have?: number; cols: number; rows: number; takeover: boolean }): string {
	const p = new URLSearchParams({ client: q.client });
	if (q.sid !== undefined) p.set('sid', q.sid);
	if (q.have !== undefined) p.set('have', String(q.have));
	p.set('cols', String(q.cols));
	p.set('rows', String(q.rows));
	p.set('takeover', q.takeover ? '1' : '0');
	return `/ws?${p}`;
}

/** Размер окна, который примет модуль: до 500×200 (B11). `null` — экран ещё не измерен. */
export function windowSize(d: { cols: number; rows: number } | undefined): { cols: number; rows: number } | null {
	return d?.cols && d.rows ? { cols: Math.min(d.cols, 500), rows: Math.min(d.rows, 200) } : null;
}

/** Экран по коду закрытия (B25). После `exit` сеанса нет, чем бы соединение ни закрылось (B13). */
export function phaseForClose(code: number, sawExit: boolean): Phase {
	if (sawExit) return 'ended';
	switch (code) {
		case 4001:
			return 'taken';
		case 4002:
			return 'closed';
		case 4003:
			return 'elsewhere';
		case 4004:
			return 'noLogin';
		default:
			return 'lost';
	}
}

/** Обрыв без кода; после кода модуля страница ждёт причины (B30). */
export function retriesAtOnce(code: number): boolean {
	return code === 1006;
}
