// Итог восстановления серверов словами — общий для плашки и окна импорта.
import { m } from '$lib/i18n';
import type { RestoreOutcome } from '$lib/types';

export function restoreOutcomeText(r: RestoreOutcome): string {
	switch (r.action) {
		case 'created':
			return m.servers_drift_created({ name: r.name });
		case 'merged':
			return r.addedPeers
				? m.servers_drift_merged({ name: r.name, count: r.addedPeers })
				: m.servers_drift_unchanged({ name: r.name });
		case 'renamed':
			return m.servers_drift_renamed({ name: r.name, newName: r.newName ?? r.name });
		case 'conflict':
		case 'failed':
			return m.servers_drift_failed({ name: r.name });
		default:
			return m.servers_drift_unknown({ name: (r as RestoreOutcome).name });
	}
}
