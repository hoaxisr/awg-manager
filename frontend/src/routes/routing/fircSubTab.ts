export type FircSubTab = 'groups' | 'tunnels' | 'logs' | 'settings';

const SUB_TABS: readonly FircSubTab[] = ['groups', 'tunnels', 'logs', 'settings'];

/** Подвкладка редактора firc из `?firc=`; неизвестное или пустое — «groups». */
export function fircSubTab(param: string | null): FircSubTab {
	return SUB_TABS.find((t) => t === param) ?? 'groups';
}
