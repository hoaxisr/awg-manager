import { m } from '$lib/i18n';
import type { FircStatus, OpAction } from './api';

export interface BarView {
	on: boolean;
	locked: boolean;
	badge?: { state: 'ok' | 'off' | 'err'; text: string };
	/** Отдельная служба: всё видно, изменить нельзя. */
	readonly: boolean;
	/** Отдельная служба не отвечает: остановлена на роутере. */
	stopped?: boolean;
}

export const OP_TEXTS: Record<OpAction, () => string> = {
	install: m.m_firc_op_install,
	upgrade: m.m_firc_op_upgrade,
	uninstall: m.m_firc_op_uninstall,
	enable: m.m_firc_op_enable,
	disable: m.m_firc_op_disable,
	restart: m.m_firc_op_restart,
	adopt: m.m_firc_op_adopt,
	return: m.m_firc_op_return,
};

export const opText = (op: FircStatus['op']) => (op.action ? OP_TEXTS[op.action]() : m.m_firc_op_other());

/** `daemonAnswers` — только для отдельной службы: о ней `running` не говорит. */
export function barView(s: FircStatus, daemonAnswers: boolean | null): BarView {
	const readonly = s.owner === 'user';
	const on = readonly ? daemonAnswers === true : s.running;
	const view: BarView = { on, readonly, locked: readonly || s.op.busy };
	if (s.op.busy) view.badge = { state: 'off', text: opText(s.op) };
	else if (readonly) {
		// Остановленная отдельная служба — не отказ панели: без красной плашки.
		if (daemonAnswers === false) view.stopped = true;
		else if (daemonAnswers) view.badge = { state: 'ok', text: m.m_firc_state_working() };
	} else if (s.lastError) view.badge = { state: 'err', text: s.running ? m.m_firc_state_error() : m.m_firc_state_broken() };
	else if (s.running) view.badge = { state: 'ok', text: m.m_firc_state_working() };
	return view;
}
