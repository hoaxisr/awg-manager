/** Часть адреса после `base`, по границе сегмента; сам `base` — `/`, вне его — `undefined`. */
export function pathIn(base: string, pathname: string): string | undefined {
	if (pathname === base) return '/';
	return pathname.startsWith(`${base}/`) ? pathname.slice(base.length) : undefined;
}
