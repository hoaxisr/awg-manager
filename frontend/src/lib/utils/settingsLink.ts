export const UPDATES_HREF = '/updates';

/** Куда увести ссылку 2.x на `/settings`; null — ей место здесь. */
export function legacySettingsHref(url: URL): string | null {
	const tab = url.searchParams.get('tab');
	const moved =
		tab === 'updates' ||
		tab === 'components' ||
		url.searchParams.get('highlight') === 'downloads' ||
		url.hash === '#awgm-update' ||
		url.hash === '#downloads';
	return moved ? UPDATES_HREF : null;
}
