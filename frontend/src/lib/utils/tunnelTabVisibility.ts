/**
 * Работает только один из движков, и «Туннели» показывают только его разделы.
 * Пока не работает ни один — оба набора: из чего-то надо выбрать.
 */
export function tunnelEngineVisibility(input: { fircSelected: boolean; singboxRunning: boolean }): {
	singbox: boolean;
	firc: boolean;
} {
	if (input.fircSelected) return { singbox: false, firc: true };
	return { singbox: true, firc: !input.singboxRunning };
}

/**
 * Вкладки sing-box «Туннели» и «Подписки»: без установленного sing-box они
 * бесполезны, кроме случая, когда там уже лежат сохранённые записи. Пока
 * статус или список грузятся — показываем, чтобы вкладка не мигала.
 */
export function shouldShowSingboxListTab(input: {
	showSingboxTabs: boolean;
	singboxInstalledOrLoading: boolean;
	listLoading: boolean;
	savedCount: number;
}): boolean {
	return (
		input.showSingboxTabs &&
		(input.singboxInstalledOrLoading || input.listLoading || input.savedCount > 0)
	);
}

export type SubscriptionsAvailability = 'loading' | 'available' | 'firc' | 'not-installed';

/**
 * Доступность «Подписок»: 'loading' — движок, статус sing-box или нужный для
 * решения список ещё грузятся (меню пункт показывает, страница ждёт); 'firc' —
 * движок маршрутизации AWGM Route (sing-box не показываем); 'available' — по
 * правилам вкладки sing-box; иначе 'not-installed'.
 */
export function subscriptionsAvailability(input: {
	engineLoading: boolean;
	fircSelected: boolean;
	singboxRunning: boolean;
	singboxInstalled: boolean;
	singboxStatusLoading: boolean;
	listLoading: boolean;
	savedCount: number;
}): SubscriptionsAvailability {
	if (input.engineLoading) return 'loading';
	const engines = tunnelEngineVisibility(input);
	if (!engines.singbox) return 'firc';
	if (input.singboxStatusLoading || (!input.singboxInstalled && input.listLoading)) return 'loading';
	const visible = shouldShowSingboxListTab({
		showSingboxTabs: engines.singbox,
		singboxInstalledOrLoading: input.singboxStatusLoading || input.singboxInstalled,
		listLoading: input.listLoading,
		savedCount: input.savedCount,
	});
	return visible ? 'available' : 'not-installed';
}
