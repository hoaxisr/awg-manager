// Фрагмент ссылки подтверждения адреса: токен, срок (мс часов браузера) и прежний адрес.
// Фрагмент может написать кто угодно — читать его только отсюда.

export interface ConfirmLink {
	token: string;
	until: number;
	/** `IPv4:порт` из частной сети, иначе пусто: показывать и открывать чужое нельзя. */
	prev: string;
}

// Без ведущих нулей: `010.0.0.1` браузер читает восьмерично, это уже 8.0.0.1.
const PART = '(0|[1-9]\\d{0,2})';
const ADDRESS = new RegExp(`^${PART}\\.${PART}\\.${PART}\\.${PART}:([1-9]\\d{0,4})$`);

export function isPrivatePanelAddress(value: string): boolean {
	const found = ADDRESS.exec(value);
	if (!found) return false;
	const [a, b, c, d, port] = found.slice(1).map(Number);
	if ([a, b, c, d].some((n) => n > 255) || port > 65535) return false;
	return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 100 && b >= 64 && b <= 127);
}

export const confirmHref = (base: string, link: ConfirmLink) =>
	`${base}/listen/confirm#${new URLSearchParams({ token: link.token, until: String(link.until), prev: link.prev })}`;

export function readConfirmHash(hash: string): ConfirmLink {
	const q = new URLSearchParams(hash.slice(1));
	const prev = q.get('prev') ?? '';
	return { token: q.get('token') ?? '', until: Number(q.get('until')) || 0, prev: isPrivatePanelAddress(prev) ? prev : '' };
}
