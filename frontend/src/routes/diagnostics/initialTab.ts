export type ActiveTab = 'logs' | 'monitoring' | 'connections' | 'checks' | 'warpscout' | 'dns' | 'system' | 'keendns';

const TABS: readonly ActiveTab[] = ['monitoring', 'connections', 'checks', 'warpscout', 'dns', 'system', 'keendns'];

/** Вкладка по `?tab=`. «Окружение» (`about`) влито в отчёт — старые ссылки ведут туда. */
export function initialDiagnosticsTab(tab: string | null): ActiveTab {
	if (tab === 'about') return 'checks';
	return TABS.find((t) => t === tab) ?? 'logs';
}
