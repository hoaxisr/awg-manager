// QR из `.conf` (B22) настоящей библиотекой: что в код уходит и что в него помещается.
import QRCode from 'qrcode';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { drawQr } from './qr';

afterEach(() => void vi.restoreAllMocks());

/** Ключ base64 со строчными буквами и сигнатура на 1200 байт, как у `quic_initial`. */
const KEY = 'abcdefABCDEFabcdefABCDEFabcdefABCDEFabcdef0=';
const signature = (hex: string) => `<b 0x${hex}>`;
const conf = (tail = '') => `[Interface]\nPrivateKey = ${KEY}\nI1 = ${signature('c7ab'.repeat(600))}\n${tail}`;

describe('drawQr', () => {
	it('в коде hex сигнатуры прописными, ключи и `0x` — как были', async () => {
		const draw = vi.spyOn(QRCode, 'toString');
		await drawQr(conf('Address = fd00::a08:2/128\n'));
		expect(draw.mock.calls[0][0]).toBe(
			`[Interface]\nPrivateKey = ${KEY}\nI1 = ${signature('C7AB'.repeat(600))}\nAddress = fd00::a08:2/128\n`,
		);
	});

	it('длиннее 2953 байт помещается, когда лишнее — hex', async () => {
		const text = conf('#'.padEnd(900, 'x'));
		expect(text.length).toBeGreaterThan(3300);
		expect((await drawQr(text))?.cells).toBeGreaterThan(100);
	});

	it('не помещается — null', async () => {
		expect(await drawQr(conf('я'.repeat(1000)))).toBeNull();
	});

	it('прочий отказ библиотеки — отказ, а не «не помещается»', async () => {
		await expect(drawQr('')).rejects.toThrow('No input text');
	});
});
