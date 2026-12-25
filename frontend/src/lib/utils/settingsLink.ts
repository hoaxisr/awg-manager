export const SETTINGS_TABS = ['general', 'access', 'logs', 'system'] as const;
export type SettingsTab = (typeof SETTINGS_TABS)[number];

export interface SettingsLink {
	tab: SettingsTab;
	/** id элемента, к которому прокрутить и который подсветить. */
	anchor?: string;
	/** Одноразовый токен подтверждения смены адреса панели. */
	listenConfirm?: string;
}

export const UPDATES_HREF = '/updates';
export const LOGGING_SETTINGS_HREF = '/settings#logging';

/**
 * Глубокая ссылка на настройки → вкладка и блок на ней. Ссылки старше вкладок
 * (закладки, тосты) вкладку не называют — её знает только эта
 * функция. null — обычный адрес (`/settings`, `?tab=…`): ведёт сам `Tabs`.
 */
export function resolveSettingsLink(url: URL): SettingsLink | null {
	const listenConfirm = url.hash.match(/listen-confirm=([0-9a-f]{16,})/)?.[1];
	if (listenConfirm) return { tab: 'access', listenConfirm };
	if (url.hash === '#logging') return { tab: 'logs', anchor: 'logging' };
	return null;
}

/** Ссылка на переехавшие вкладки «Обновления» и «Компоненты» → их страница; `null` — адрес нынешний. */
export function legacySettingsHref(url: URL): string | null {
	if (url.pathname !== '/settings') return null;
	const moved =
		['updates', 'components'].includes(url.searchParams.get('tab') ?? '') ||
		['#awgm-update', '#downloads'].includes(url.hash) ||
		url.searchParams.get('highlight') === 'downloads';
	return moved ? UPDATES_HREF : null;
}

/** Адрес вкладки — им заменяется разобранная ссылка, чтобы она не сработала повторно. */
export function settingsTabHref(tab: SettingsTab): string {
	return tab === SETTINGS_TABS[0] ? '/settings' : `/settings?tab=${tab}`;
}

/** Прокрутить к блоку настроек и подсветить его. Нет такого блока — ничего. */
export function revealSettingsTarget(id: string): void {
	const el = document.getElementById(id);
	if (!el) return;
	el.scrollIntoView({ behavior: 'smooth', block: 'center' });
	el.classList.remove('highlighted');
	void el.offsetWidth; // перезапуск анимации при повторной ссылке
	el.classList.add('settings-highlight-target', 'highlighted');
	// animationend всплывает: анимация потомка не должна гасить подсветку.
	const onEnd = (e: AnimationEvent) => {
		if (e.target !== el) return;
		el.classList.remove('highlighted');
		el.removeEventListener('animationend', onEnd);
	};
	el.addEventListener('animationend', onEnd);
}
