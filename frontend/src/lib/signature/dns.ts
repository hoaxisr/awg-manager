// DNS-запрос: номер случаен в каждом рукопожатии (`<r 2>`), остальное постоянно.

import { cat, tokB, u16s, utf8 } from './wire';

export const DNS_QUERY_TYPES = [1, 28, 65]; // A, AAAA, HTTPS

export function dns(host: string, qtype: number): string {
	const name = host.split('.').map((label) => cat([label.length], utf8(label)));
	const body = cat(
		u16s([0x0100, 1, 0, 0, 1]), // запрос с RD, один вопрос, одна дополнительная запись
		...name,
		[0],
		u16s([qtype, 1]), // класс IN
		// OPT: корневое имя, тип 41, 1232 байта UDP, без флагов и данных.
		[0],
		u16s([41, 1232, 0, 0, 0]),
	);
	return `<r 2>${tokB(body)}`;
}
