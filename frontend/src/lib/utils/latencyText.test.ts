import { expect, it } from 'vitest';
import { latencyText } from './latencyText';

// Мутации: показывать при `failing`; «нет ответа» при известной задержке → красный.
it('задержка — последней проверки, а не приостановленной', () => {
	const [answered, silent] = [{ ok: true, latencyMs: 41 }, { ok: false }];
	expect(latencyText({ state: 'ok', last: answered })).toBe('41 мс');
	expect(latencyText({ state: 'down', last: silent })).toBe('нет ответа');
	// Сервер ответил, но выход не тот.
	expect(latencyText({ state: 'down', last: { ok: false, latencyMs: 41 } })).toBe('41 мс');
	expect(latencyText({ state: 'paused', last: answered })).toBe('');
	// Одиночная неудача: рядом стоит «Работает».
	expect(latencyText({ state: 'failing', last: silent })).toBe('');
	expect(latencyText({ state: 'waiting' })).toBe('');
	expect(latencyText(null)).toBe('');
});
