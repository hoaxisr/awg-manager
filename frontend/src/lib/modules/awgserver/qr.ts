// QR-код из текста `.conf` (B22). Библиотека грузится по первому рисованию и в общий кусок не входит.

/** `cells` — клеток по стороне вместе с полями: под них подгоняется размер картинки. */
export interface Qr {
	src: string;
	cells: number;
}

/**
 * Hex сигнатур `<b 0x…>` — в верхнем регистре: так код берёт его алфавитно-цифровым режимом (5,5 бита на
 * знак вместо 8). Значение то же: и `amneziawg-go`, и модуль ядра регистр не различают; `0x` — строчными.
 * Только для кода: «Копировать» и «Скачать» отдают исходный текст.
 */
const compact = (conf: string) => conf.replace(/(<b 0x)([0-9a-f]+)>/g, (_, head: string, hex: string) => `${head}${hex.toUpperCase()}>`);

/** `null` — текст в код не помещается; решает библиотека. Прочие её отказы — отказ. */
export async function drawQr(text: string): Promise<Qr | null> {
	const { default: QRCode } = await import('qrcode');
	let svg: string;
	try {
		svg = await QRCode.toString(compact(text), { type: 'svg', margin: 4, errorCorrectionLevel: 'L' });
	} catch (e) {
		if (e instanceof Error && e.message.includes('too big')) return null;
		throw e;
	}
	const cells = Number(/viewBox="0 0 (\d+)/.exec(svg)?.[1]);
	return { src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`, cells };
}
