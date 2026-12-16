import { describe, expect, it } from 'vitest';
import { resolveNdmsCardIconStyle, resolveNeutralServiceIconStyle } from './ndms-card-icon-style';
import { DEFAULT_ICON_TILE_BG } from '$lib/utils/icon-tile-background';

describe('resolveNdmsCardIconStyle', () => {
	it('стиль иконки равен прежнему harmonious', () => {
		expect(resolveNdmsCardIconStyle()).toEqual({
			background: DEFAULT_ICON_TILE_BG,
			foreground: 'var(--color-text-secondary, var(--text-muted))',
		});
		expect(resolveNeutralServiceIconStyle()).toEqual(resolveNdmsCardIconStyle());
	});
});
