// Заголовки запроса подписки текстом, по строке «Имя: значение»; пустое значение убирает штатный.
/** Под что выдать себя панели. */
export const HEADER_PRESETS: { label: string; headers: (unix: number) => Record<string, string> }[] = [
	{
		label: 'Happ (iOS)',
		headers: (unix) => ({
			'User-Agent': `Happ/4.6.0/ios/${unix}`,
			'X-Device-OS': 'iOS',
			'X-Ver-OS': '18.1',
			'X-Device-Model': 'iPhone 15 Pro',
			'X-Device-Locale': 'ru',
			'X-App-Version': '4.6.0',
		}),
	},
	{ label: 'v2rayN', headers: () => ({ 'User-Agent': 'v2rayN/6.42 (Windows NT 10.0; Win64; x64)' }) },
	{ label: 'sing-box', headers: () => ({ 'User-Agent': 'SFA/1.12.0 (612; sing-box 1.12.0; language en_US)' }) },
	{ label: 'Clash / mihomo', headers: () => ({ 'User-Agent': 'Clash-Verge/1.7.0 (Clash.Meta)' }) },
];

export const headersText = (headers: Record<string, string> = {}) =>
	Object.entries(headers)
		.map(([name, value]) => `${name}: ${value}`)
		.join('\n');

const NAME = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]{1,64}$/;

/** `null` — есть строка не «Имя: значение». */
export function headersOf(text: string): Record<string, string> | null {
	const out: Record<string, string> = {};
	for (const line of text.split('\n')) {
		if (!line.trim()) continue;
		const at = line.indexOf(':');
		const name = line.slice(0, at).trim();
		if (at < 0 || !NAME.test(name)) return null;
		out[name] = line.slice(at + 1).trim();
	}
	return out;
}
