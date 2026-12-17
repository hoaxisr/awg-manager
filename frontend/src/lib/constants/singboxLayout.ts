/** Sing-box surfaces: main tunnels tab, subscriptions tab, subscription detail members. */
export type SingboxLayoutMode = 'dense' | 'compact' | 'list';

/**
 * Same breakpoint as the AWG tunnels tab (`isAwgMobile` on the home page).
 * Below this width: list mode uses compact card rows (dense header + actions).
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
