// QR-код из текста `.conf` (B22). Библиотека грузится по первому рисованию и в общий кусок не входит.

/** Больше байт в QR-код не помещается (версия 40, уровень L). */
export const QR_MAX = 2953;

/** `cells` — клеток по стороне вместе с полями: под них подгоняется размер картинки. */
export interface Qr {
	src: string;
	cells: number;
}

/** `null` — текст в код не помещается. */
export async function drawQr(text: string): Promise<Qr | null> {
	if (new TextEncoder().encode(text).length > QR_MAX) return null;
	const { default: QRCode } = await import('qrcode');
	const svg = await QRCode.toString(text, { type: 'svg', margin: 4, errorCorrectionLevel: 'L' });
	const cells = Number(/viewBox="0 0 (\d+)/.exec(svg)?.[1]);
	return { src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`, cells };
}
