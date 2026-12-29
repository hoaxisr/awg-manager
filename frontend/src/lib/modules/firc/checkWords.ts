// Ход и итоги проверки и подбора словами.
import { m } from '$lib/i18n';
import type { Base, Cell, CheckRes } from './desyncTypes';

export type Tone = 'good' | 'bad' | 'plain';

export interface Verdict {
	text: string;
	tone: Tone;
}

const BASES: Record<Base['state'], () => string> = {
	wait: m.m_firc_base_wait,
	closed: m.m_firc_base_closed,
	open: m.m_firc_base_open,
	silent: m.m_firc_base_silent,
	unsent: m.m_firc_base_unsent,
	no_address: m.m_firc_base_no_address,
	no_dns: m.m_firc_base_no_dns,
};

export const baseOf = (b: Base | undefined): Verdict => ({
	text: b ? BASES[b.state]() : '—',
	tone: b?.state === 'open' ? 'good' : 'plain',
});

/** Способы играют только там, где без них не открывается. */
export function cellOf(cell: Cell | undefined, base: Base | undefined): Verdict {
	if (!cell || (base && base.state !== 'closed' && base.state !== 'wait')) return { text: '—', tone: 'plain' };
	if (cell.state === 'wait') return { text: m.m_firc_cell_wait(), tone: 'plain' };
	if (cell.state === 'run') return { text: m.m_firc_cell_run(), tone: 'plain' };
	if (cell.state === 'unsent') return { text: m.m_firc_base_unsent(), tone: 'bad' };
	if (cell.state === 'noconn') return { text: m.m_firc_base_silent(), tone: 'bad' };
	// Открывается — это две попытки из трёх.
	return { text: m.m_firc_cell_opened({ opened: cell.opened, tried: cell.tried }), tone: cell.opened >= 2 ? 'good' : 'bad' };
}

const ENDS: Record<NonNullable<CheckRes['end']>, () => string> = {
	none: m.m_firc_end_none,
	enough: m.m_firc_end_enough,
	turned: m.m_firc_end_turned,
	silent: m.m_firc_end_silent,
	unsent: m.m_firc_end_unsent,
};

/** `none` отвечает и тогда, когда перебирать было нечего. */
const UNTRIED: Partial<Record<Base['state'], () => string>> = {
	open: m.m_firc_end_open,
	no_address: m.m_firc_end_no_address,
	no_dns: m.m_firc_end_no_dns,
};

const STATES: Record<Exclude<CheckRes['state'], 'idle' | 'running' | 'done'>, () => string> = {
	stopped: m.m_firc_run_stopped,
	timeout: m.m_firc_run_timeout,
	failed: m.m_firc_run_failed,
	uplink_changed: m.m_firc_run_uplink,
};

export function runText(check: CheckRes): string {
	if (check.state === 'idle') return '';
	if (check.state === 'running') {
		const done = check.total ? m.m_firc_run_progress({ done: check.done, total: check.total }) : m.m_firc_run_counting();
		return check.leftS ? `${done}, ${m.m_firc_run_left({ count: Math.ceil(check.leftS / 60) })}` : done;
	}
	if (check.state !== 'done') return STATES[check.state]();
	const base = check.mode === 'find' && check.end === 'none' ? (check.sites[0]?.tcp ?? check.sites[0]?.quic) : undefined;
	const untried = base && UNTRIED[base.state];
	if (untried) return untried();
	return check.end ? ENDS[check.end]() : m.m_firc_run_done();
}
