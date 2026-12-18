/** Раскладка серверов подписки: страница подписки, окно «Все серверы», состав группы. */
export type SingboxLayoutMode = 'dense' | 'compact' | 'list';

/**
 * Порог телефона; тот же, что в медиа-запросах таблицы туннелей и списка серверов подписки (CSS константу не импортирует).
 * Ниже него режим list рисуется компактными карточками.
 */
export const TUNNEL_MOBILE_LAYOUT_MAX_WIDTH_PX = 760;

export function readTunnelMobileLayout(): boolean {
	if (typeof window === 'undefined') return false;
	return window.matchMedia(`(max-width: ${TUNNEL_MOBILE_LAYOUT_MAX_WIDTH_PX}px)`).matches;
}

export function subscribeTunnelMobileLayout(onChange: (mobile: boolean) => void): () => void {
	if (typeof window === 'undefined') return () => {};
	const media = window.matchMedia(`(max-width: ${TUNNEL_MOBILE_LAYOUT_MAX_WIDTH_PX}px)`);
	const sync = (event?: MediaQueryList | MediaQueryListEvent) => {
		onChange(event ? event.matches : media.matches);
	};
	sync(media);
	media.addEventListener('change', sync);
	return () => media.removeEventListener('change', sync);
}
