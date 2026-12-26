/** Тело ответа не длиннее `max` байт; длиннее — `null`, остаток не читается. */
export async function readCapped(res: Response, max: number): Promise<string | null> {
	if (!res.body) return '';
	const reader = res.body.getReader();
	const decoder = new TextDecoder();
	let size = 0;
	let text = '';
	for (;;) {
		const { done, value } = await reader.read();
		if (done) return text + decoder.decode();
		size += value.byteLength;
		if (size > max) {
			void reader.cancel();
			return null;
		}
		text += decoder.decode(value, { stream: true });
	}
}
