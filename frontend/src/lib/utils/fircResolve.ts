// Группа FIRC «только DNS» — псевдо-интерфейс dns у fircd.
import type { FircGroup } from '$lib/types/firc';

export function isDnsOnlyGroup(group: Pick<FircGroup, 'interface'>): boolean {
	const iface = Array.isArray(group.interface) ? group.interface : [group.interface];
	return iface.length === 1 && iface[0] === 'dns';
}
