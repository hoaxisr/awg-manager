// Одно действие над выбранными группами: по одной, отказ одной остальные не останавливает.
import { m } from '$lib/i18n';
import { wireOf, type Field } from './groupEdit';
import { deleteGroup, listGroups, patchOf, putGroup, saveConfig, type GroupEdit } from './groupsApi';
import type { Group } from './groupTypes';

/** `null` — у этой группы такого не настраивают. */
export type Change = (group: Group) => (GroupEdit & { enable?: boolean }) | 'delete' | null;

export interface BulkResult {
	failed: { name: string; error: unknown }[];
	/** Группы, которых действие не касается. */
	skipped: string[];
}

export async function applyBulk(ids: string[], change: Change): Promise<BulkResult> {
	// Свежие: `fircd` читает имя и цель без умолчаний, а прочитанные раньше затёрли бы чужую правку.
	const fresh = (await listGroups()).filter((g) => ids.includes(g.id));
	const named = (g: Group) => g.name || m.m_firc_group_unnamed();
	const result: BulkResult = { failed: [], skipped: [] };
	const jobs = fresh.flatMap((group) => {
		const edit = change(group);
		if (edit === null) result.skipped.push(named(group));
		return edit === null ? [] : [{ group, edit }];
	});
	let done = 0;
	let lastFailed = false;
	for (const [i, { group, edit }] of jobs.entries()) {
		// Файл пишет последняя: запись на флеш одна на всё действие.
		const save = i === jobs.length - 1;
		try {
			if (edit === 'delete') await deleteGroup(group.id, save);
			else {
				const fields = (Object.keys(edit) as (Field | 'enable')[]).filter((f): f is Field => f !== 'enable' && edit[f] !== undefined);
				await putGroup(group.id, { ...patchOf({ ...group, ...edit }), ...wireOf(edit, fields) }, save);
			}
			done++;
		} catch (error) {
			result.failed.push({ name: named(group), error });
			lastFailed = save;
		}
	}
	// Последняя не прошла — сделанное до неё ещё не в файле.
	if (lastFailed && done) await saveConfig();
	return result;
}
