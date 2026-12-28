// Последние проверки всех туннелей для «Обзора»: один запрос журнала, дальше поток `pingcheck`.
import { getCheckLog, type CheckEntry, type CheckEvent } from '$lib/api/tunnels';
import { Tailed } from '$lib/stores/tailed.svelte';
import { mergeChecks } from '$lib/utils/checks';

export type CheckLogs = Record<string, CheckEntry[]>;

function add(logs: CheckLogs, entry: CheckEntry): CheckLogs {
	return { ...logs, [entry.id]: mergeChecks(logs[entry.id] ?? [], [entry]) };
}

export const checkLogs = () =>
	new Tailed<CheckLogs, CheckEvent>(
		'pingcheck',
		async () => (await getCheckLog()).entries.reduce<CheckLogs>(add, {}),
		(logs, { entry }) => add(logs, entry),
	);
