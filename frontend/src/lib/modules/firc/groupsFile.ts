// Группы одним файлом: то, что отдал `fircd`, так и принимается обратно (неизвестные поля он не читает).
import { downloadText } from '$lib/utils/download';
import { v1 } from './api';

export interface GroupsFile {
	groups: unknown[];
}

export async function saveGroups(): Promise<void> {
	const groups = await v1.get<GroupsFile>('/groups?with_rules=true');
	// В файле — адреса списков, а в них бывают токены: об этом предупреждает подсказка пункта меню.
	downloadText('firc-groups.json', JSON.stringify(groups, null, 2));
}

/** `null` — это не файл групп. */
export function readGroups(text: string): GroupsFile | null {
	try {
		const data = JSON.parse(text) as GroupsFile | null;
		return data && Array.isArray(data.groups) ? data : null;
	} catch {
		return null;
	}
}

export const loadGroups = (file: GroupsFile) => v1.put<unknown>('/groups?save=true', file);
