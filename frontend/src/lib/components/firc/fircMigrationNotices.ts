// Тексты итогов окна движков и резервных копий. Итог хранится в $state,
// поэтому поля — UiText: сообщение i18n вычисляется при показе и следует за
// языком, а значения от бэкенда (id, ошибки, коды действий) подставляются как есть.
import { m, formatLocale, type UiText } from '$lib/i18n';
import type {
	FircEnginePurgeResult,
	FircSnapshotMeta,
} from '$lib/types/firc';

export type MigrationEngine = 'sing-box' | 'firc';

export interface ExecNotice {
	kind: 'success' | 'warning' | 'error';
	configStatus: UiText;
	snapshotStatus: UiText;
	fircStartStatus?: UiText;
	engineStatus: UiText;
	recoveryRequired?: boolean;
}

export const engineLabel = (engine: MigrationEngine): string => (engine === 'sing-box' ? 'Sing-box' : 'AWGM Route');

export function formatTs(unixSec?: number): string {
	if (!unixSec) return '—';
	try {
		return new Date(unixSec * 1000).toLocaleString(formatLocale(), {
			day: '2-digit',
			month: '2-digit',
			year: 'numeric',
			hour: '2-digit',
			minute: '2-digit',
			second: '2-digit',
		});
	} catch {
		return String(unixSec);
	}
}

export function snapTriggerLabel(trigger: string): string {
	switch (trigger) {
		case 'manual':
			return m.firc_migration_trigger_manual();
		case 'auto-pre-purge':
			return m.firc_migration_trigger_pre_purge();
		case 'auto-pre-reverse':
			return m.firc_migration_trigger_pre_reverse();
		case 'auto-pre-return-singbox':
			return m.firc_migration_trigger_pre_return();
		default:
			return m.firc_migration_trigger_pre_migrate();
	}
}

export function purgeItemsSummary(engine: MigrationEngine, res: FircEnginePurgeResult): string {
	return engine === 'sing-box'
		? m.firc_migration_purge_items_singbox({ tunnels: res.tunnelsRemoved, subs: res.subscriptionsRemoved ?? 0 })
		: m.firc_migration_purge_items_firc({ tunnels: res.tunnelsRemoved, groups: res.groupsRemoved });
}

export function purgeNotice(engine: MigrationEngine, res: FircEnginePurgeResult, activeEngine: string): ExecNotice {
	const label = engineLabel(engine);
	const items = () => purgeItemsSummary(engine, res);
	const snap = res.snapshotCreated;
	return {
		kind: 'success',
		configStatus: res.runtimeRemoved
			? () => m.firc_migration_purge_config_runtime({ engine: label, items: items() })
			: () => m.firc_migration_purge_config({ engine: label, items: items() }),
		snapshotStatus: snap
			? () => m.firc_migration_purge_snapshot_created({ id: snap.id, count: res.preservedSnapshots })
			: () => m.firc_migration_purge_snapshots_kept({ count: res.preservedSnapshots }),
		engineStatus: () =>
			m.firc_migration_purge_engine({
				engine: activeEngine,
				label,
			}),
	};
}

export function restoreNotice(restored: FircSnapshotMeta): ExecNotice {
	const err = restored.postActionError;
	const engine = restored.activeEngine;
	const applied = restored.postActionApplied;
	return {
		kind: err || restored.recoveryRequired ? 'error' : 'success',
		configStatus: () =>
			m.firc_migration_restore_config({ label: restored.label || restored.id, count: restored.filesCount }),
		snapshotStatus: () => m.firc_migration_restore_point({ time: formatTs(restored.createdAt) }),
		engineStatus: err
			? () => m.firc_migration_restore_switch_failed({ engine, error: err })
			: () => m.firc_migration_restore_engine({ engine, action: applied || m.firc_migration_confirmed() }),
		recoveryRequired: restored.recoveryRequired,
	};
}
