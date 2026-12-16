import { DEFAULT_ICON_TILE_BG } from '$lib/utils/icon-tile-background';

export type NdmsCardIconStyle = {
	background: string;
	foreground: string;
};

/** Globe fallback in routing lists (letter icons off, no brand art). */
export function resolveNeutralServiceIconStyle(): NdmsCardIconStyle {
	return resolveNdmsCardIconStyle();
}

/** Плашка иконки карточки: один вид (прежний «гармоничный» режим иконок). */
export function resolveNdmsCardIconStyle(): NdmsCardIconStyle {
	return {
		background: DEFAULT_ICON_TILE_BG,
		foreground: 'var(--color-text-secondary, var(--text-muted))',
	};
}
