// Таблица «префикс ui.routes → модуль» из манифестов, зашита при сборке (panel.md B14):
// по ней оболочка узнаёт адрес модуля, которого на роутере нет.
const manifests = import.meta.glob<{ name: string; ui: { routes: string[] } }>(
	'../../../../rust/crates/awgm-mod-*/manifest.json',
	{ eager: true, import: 'default' },
);

export const MODULE_ROUTES: { prefix: string; module: string }[] = Object.values(manifests).flatMap(
	({ name, ui }) => ui.routes.map((prefix) => ({ prefix, module: name })),
);

/** Модуль, которому принадлежит адрес; начало сверяется по границе сегмента, выигрывает длинное. */
export function moduleOf(pathname: string): string | null {
	// Сторонние страницы (B25): их адрес несёт имя модуля, в таблице их нет.
	const thirdParty = /^\/x\/([^/]+)/.exec(pathname)?.[1];
	if (thirdParty) return thirdParty;
	let best: { prefix: string; module: string } | undefined;
	for (const route of MODULE_ROUTES)
		if ((pathname === route.prefix || pathname.startsWith(`${route.prefix}/`)) && route.prefix.length > (best?.prefix.length ?? 0))
			best = route;
	return best?.module ?? null;
}
