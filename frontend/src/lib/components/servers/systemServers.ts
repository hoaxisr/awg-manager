/**
 * Системный сервер — встроенный «Wireguard VPN Server» или помеченный
 * пользователем интерфейс. Помеченный можно вернуть в туннели («Снять пометку»).
 */
export function isMarkedSystemServer(server: { builtIn?: boolean; description: string }): boolean {
	return !(server.builtIn ?? server.description === 'Wireguard VPN Server');
}
