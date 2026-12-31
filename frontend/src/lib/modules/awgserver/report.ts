// Итог «Применить заново» словами (B26). Незнакомый `what` новой сборки показывается текстом модуля.
import { m } from '$lib/i18n';
import type { ApplyNote } from './types';

const DROPPED: Record<string, (n: ApplyNote) => string> = {
	segment: (n) => m.m_awgserver_dropped_segment({ name: n.name }),
	subnet: (n) => m.m_awgserver_dropped_subnet({ peer: n.peer ?? '', reason: n.message ?? n.name }),
	'allow-ips': (n) => m.m_awgserver_dropped_allow_ips({ net: n.name, peer: n.peer ?? '' }),
	nat: (n) => m.m_awgserver_dropped_nat({ reason: n.message ?? n.name }),
	policy: (n) => m.m_awgserver_dropped_policy({ name: n.name }),
};

const LEFT: Record<string, (n: ApplyNote) => string> = {
	peer: (n) => m.m_awgserver_left_peer({ name: n.name }),
	nat: () => m.m_awgserver_left_nat(),
	static: (n) => m.m_awgserver_left_static({ name: n.name }),
	policy: (n) => m.m_awgserver_left_policy({ name: n.name }),
};

const line = (table: typeof DROPPED, n: ApplyNote) =>
	Object.hasOwn(table, n.what) ? table[n.what](n) : [n.name, n.message].filter(Boolean).join(': ');

export const droppedLine = (n: ApplyNote) => line(DROPPED, n);
export const leftLine = (n: ApplyNote) => line(LEFT, n);
