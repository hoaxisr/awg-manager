import { m } from '$lib/i18n';
import { FIELDS, wireOf } from './groupEdit';
import type { NewGroup } from './groupsApi';
import type { Group } from './groupTypes';

const withoutId = <T extends { id: string }>({ id: _, ...rest }: T): Omit<T, 'id'> => rest;

/** Копия сохранённой группы. Выключена: включённая рядом с такой же ничего бы не делала. */
export function copyOf(group: Group): NewGroup {
	const { rules = [], lists = [], ...edit } = wireOf(group, FIELDS);
	return {
		...edit,
		name: m.m_firc_copy_name({ name: group.name || m.m_firc_group_unnamed() }),
		interface: group.interface,
		enable: false,
		rules: rules.map(withoutId),
		lists: lists.map(withoutId),
	};
}
