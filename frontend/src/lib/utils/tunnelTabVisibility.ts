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
