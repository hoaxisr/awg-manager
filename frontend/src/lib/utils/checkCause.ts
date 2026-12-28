import type { CheckCause } from '$lib/api/tunnels';
import { m } from '$lib/i18n';

/** Почему проба туннеля не прошла. */
export const CHECK_CAUSE: Record<CheckCause, () => string> = {
	no_link: m.tunnel_check_silent,
	skipped_place: m.tunnel_check_skipped_place,
	not_warp: m.tunnel_check_not_warp,
};
