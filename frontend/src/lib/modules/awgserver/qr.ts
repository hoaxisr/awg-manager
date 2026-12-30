// QR-код из текста `.conf` (B22). Библиотека грузится по первому рисованию и в общий кусок не входит.

/** Больше байт в QR-код не помещается (версия 40, уровень L). */
export const QR_MAX = 2953;

/** Картинка `data:`; `null` — текст в код не помещается. */
export async function qrDataUrl(text: string): Promise<string | null> {
	if (new TextEncoder().encode(text).length > QR_MAX) return null;
	const { default: QRCode } = await import('qrcode');
	const svg = await QRCode.toString(text, { type: 'svg', margin: 4, errorCorrectionLevel: 'L' });
	return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}
