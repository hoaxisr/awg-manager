// Включён ли туннель для переключателя. needs_start — «должен работать, но не
// запущен»: переключатель выключен, клик запускает.
export function isTunnelOn(status: string): boolean {
	return status === 'running' || status === 'starting' || status === 'broken';
}
