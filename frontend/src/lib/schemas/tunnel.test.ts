import { describe, it, expect } from 'vitest';
import { editTunnelSchema } from './tunnel';
import { tunnelNameError } from '$lib/utils/tunnelName';

// Minimal valid payload; individual tests override fields.
function base(endpoint: string) {
    return {
        name: 'wg0',
        endpoint,
        mtu: 1280,
        jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0, s3: 0, s4: 0,
        checkInterval: 45, checkThreshold: 3,
    };
}

function endpointErr(endpoint: string): string | undefined {
    const res = editTunnelSchema.safeParse(base(endpoint));
    if (res.success) return undefined;
    return res.error.issues.find(i => i.path[0] === 'endpoint')?.message;
}

describe('editTunnelSchema endpoint', () => {
    it('accepts hostname:port', () => {
        expect(endpointErr('vpn.example.com:51820')).toBeUndefined();
    });

    it('accepts IPv4:port', () => {
        expect(endpointErr('1.2.3.4:51820')).toBeUndefined();
    });

    it('accepts bracketed IPv6:port', () => {
        expect(endpointErr('[2001:db8::1]:51820')).toBeUndefined();
    });

    it('rejects bare (unbracketed) IPv6', () => {
        expect(endpointErr('2001:db8::1:51820')).toBe(
            'Адрес IPv6 в Endpoint пишется в квадратных скобках: [2001:db8::1]:51820',
        );
    });

    it('rejects empty endpoint', () => {
        expect(endpointErr('')).toBe('Укажите адрес сервера (Endpoint)');
    });

    // Bracketed-form shape checks: content must be a plausible v6 literal
    // (hex digits/colons/dots, at least one colon) and the port 1-65535.
    it('accepts loopback and embedded-IPv4 v6 literals', () => {
        expect(endpointErr('[::1]:51820')).toBeUndefined();
        expect(endpointErr('[::ffff:192.0.2.1]:443')).toBeUndefined();
        expect(endpointErr('[2001:DB8::1]:65535')).toBeUndefined();
    });

    it('rejects empty brackets', () => {
        expect(endpointErr('[]:1')).toBeDefined();
    });

    it('rejects bracketed IPv6 without a port', () => {
        expect(endpointErr('[::1]')).toBeDefined();
        expect(endpointErr('[2001:db8::1]:')).toBeDefined();
    });

    it('rejects non-v6 garbage inside brackets', () => {
        expect(endpointErr('[junk]:51820')).toBeDefined();
        expect(endpointErr('[vpn.example.com]:51820')).toBeDefined();
        expect(endpointErr('[192.0.2.1]:51820')).toBeDefined(); // no colon → not v6
    });

    it('rejects out-of-range or non-numeric ports', () => {
        expect(endpointErr('[2001:db8::1]:0')).toBeDefined();
        expect(endpointErr('[2001:db8::1]:65536')).toBeDefined();
        expect(endpointErr('[2001:db8::1]:x')).toBeDefined();
        expect(endpointErr('[2001:db8::1]:51820x')).toBeDefined(); // trailing junk
        expect(endpointErr('vpn.example.com:0')).toBeDefined();
        expect(endpointErr('vpn.example.com:65536')).toBeDefined();
    });

    it('без порта — подсказка про порт, а не про скобки', () => {
        expect(endpointErr('vpn.example.com')).toBe('Нужен адрес сервера с портом: vpn.example.com:51820');
        expect(endpointErr('1.2.3.4:')).toBe('Нужен адрес сервера с портом: vpn.example.com:51820');
    });

    it('пробелы по краям вставленного адреса не мешают', () => {
        expect(endpointErr(' vpn.example.com:51820 ')).toBeUndefined();
    });
});

// AWG 3.0 сделал keepalive диапазоном; форма должна принимать обе формы.
describe('editTunnelSchema persistentKeepalive', () => {
    function kaErr(value: string): string | undefined {
        const res = editTunnelSchema.safeParse({ ...base('1.2.3.4:51820'), persistentKeepalive: value });
        if (res.success) return undefined;
        return res.error.issues.find(i => i.path[0] === 'persistentKeepalive')?.message;
    }

    it('принимает число и диапазон', () => {
        expect(kaErr('25')).toBeUndefined();
        expect(kaErr('22-30')).toBeUndefined();
        expect(kaErr('')).toBeUndefined();
    });

    it('отклоняет мусор и перевёрнутый диапазон', () => {
        expect(kaErr('abc')).toBeDefined();
        expect(kaErr('30-22')).toBeDefined();
        expect(kaErr('70000')).toBeDefined();
        expect(kaErr('22-')).toBeDefined();
        // «Выключен» — пустое поле: ноль ядро не принимает.
        expect(kaErr('0')).toBeDefined();
    });

    // Ноль означает «keepalive выключен», диапазон — «случайное значение из
    // отрезка»: вместе они противоречат друг другу. Бэкенд такое отвергает
    // (config.ValidateKeepaliveSubmitted), и форма обязана сказать это в поле, а не
    // после отправки.
    it('отклоняет диапазон с нулевой нижней границей', () => {
        expect(kaErr('0-80')).toBeDefined();
        expect(kaErr('0-0')).toBeDefined();
    });

    // Отказ адресный: у AWG 3.0 device-параметров нулевая нижняя граница
    // законна (ContentPaddingAddition = 0-64), и общий предикат u16-диапазона
    // трогать нельзя.
    it('не задевает device-параметры AWG 3.0', () => {
        const res = editTunnelSchema.safeParse({
            ...base('1.2.3.4:51820'),
            contentPaddingAddition: '0-64',
        });
        expect(res.success).toBe(true);
    });
});

// AWG 3.0 timing/padding params are u16_range_t: an int or "min-max" range,
// each value 0-65535 and hi >= lo. Empty means "unset".
describe('editTunnelSchema awg3 range params', () => {
    function fieldErr(field: string, value: string): string | undefined {
        const res = editTunnelSchema.safeParse({ ...base('vpn.example.com:51820'), [field]: value });
        if (res.success) return undefined;
        return res.error.issues.find(i => i.path[0] === field)?.message;
    }

    const rangeFields = [
        'contentPaddingAddition', 'rekeyAfterTime', 'rekeyTimeout',
        'rejectAfterTime', 'keepaliveTimeout', 'maxHandshakeAttempts',
    ];

    for (const field of rangeFields) {
        it(`${field}: accepts empty, single int, and min-max range`, () => {
            expect(fieldErr(field, '')).toBeUndefined();
            expect(fieldErr(field, '120')).toBeUndefined();
            expect(fieldErr(field, '120-150')).toBeUndefined();
            expect(fieldErr(field, '0')).toBeUndefined();
        });

        it(`${field}: rejects garbage, reversed and out-of-range values`, () => {
            expect(fieldErr(field, 'abc')).toBeDefined();
            expect(fieldErr(field, '150-120')).toBeDefined(); // hi < lo
            expect(fieldErr(field, '70000')).toBeDefined();   // > 65535
            expect(fieldErr(field, '120-')).toBeDefined();
            expect(fieldErr(field, '-120')).toBeDefined();
        });
    }

    it('headerProtectionKey accepts empty; a key needs S1-S4 (see padding suite)', () => {
        expect(fieldErr('headerProtectionKey', '')).toBeUndefined();
        const withPadding = editTunnelSchema.safeParse({
            ...base('vpn.example.com:51820'),
            headerProtectionKey: 'cGxhY2Vob2xkZXJrZXlwbGFjZWhvbGRlcmtleTEyMzQ=',
            s1: 16, s2: 16, s3: 16, s4: 16,
        });
        expect(withPadding.success).toBe(true);
    });
});

describe('editTunnelSchema header protection padding', () => {
    const key = 'cGxhY2Vob2xkZXJrZXlwbGFjZWhvbGRlcmtleTEyMzQ=';

    function hpErr(fields: Record<string, unknown>): string | undefined {
        const res = editTunnelSchema.safeParse({
            ...base('1.2.3.4:51820'),
            headerProtectionKey: key,
            ...fields,
        });
        if (res.success) return undefined;
        return res.error.issues.find(i => i.path[0] === 'headerProtectionKey')?.message;
    }

    it('accepts S1-S4 at or above the 12-byte nonce', () => {
        expect(hpErr({ s1: 12, s2: 12, s3: 12, s4: 12 })).toBeUndefined();
        expect(hpErr({ s1: 87, s2: 118, s3: 36, s4: 23 })).toBeUndefined();
    });

    it('rejects a key with no S values — the silently dead tunnel', () => {
        expect(hpErr({})).toBeDefined();
    });

    it('rejects a single S value below the nonce size', () => {
        expect(hpErr({ s1: 87, s2: 118, s3: 36, s4: 11 })).toBeDefined();
    });

    it('leaves S values alone when no key is set', () => {
        const res = editTunnelSchema.safeParse({ ...base('1.2.3.4:51820'), s1: 0, s2: 0, s3: 0, s4: 0 });
        expect(res.success).toBe(true);
    });
});

describe('editTunnelSchema name', () => {
    function nameErr(name: string): string | undefined {
        const res = editTunnelSchema.safeParse({ ...base('1.2.3.4:51820'), name });
        if (res.success) return undefined;
        return res.error.issues.find(i => i.path[0] === 'name')?.message;
    }

    it('принимает кириллицу, пробелы и имя длиннее 15 символов', () => {
        expect(nameErr('Мой туннель — Нидерланды')).toBeUndefined();
        expect(nameErr('1-tunnel name')).toBeUndefined();
    });

    it('предел — 256 байт UTF-8, а не символов', () => {
        expect(nameErr('я'.repeat(128))).toBeUndefined();
        expect(nameErr('я'.repeat(129))).toBe(tunnelNameError('я'.repeat(129)));
        expect(nameErr('a'.repeat(256))).toBeUndefined();
        expect(nameErr('a'.repeat(257))).toBeDefined();
    });

    it('пустое имя и имя из пробелов отвергаются (F531)', () => {
        expect(nameErr('')).toBeDefined();
        expect(nameErr('   ')).toBeDefined();
    });
});

describe('пределы ядра', () => {
    function err(field: string, value: unknown): boolean {
        const res = editTunnelSchema.safeParse({ ...base('1.2.3.4:51820'), [field]: value });
        return !res.success && res.error.issues.some(i => i.path[0] === field);
    }

    it.each([
        ['mtu', [576, 1500], [575, 1501]],
        ['checkInterval', [10, 3600], [9, 3601]],
        ['checkThreshold', [1, 10], [0, 11]],
        ['jc', [0, 65535], [-1, 65536]],
        ['ipv4', ['', '10.0.0.2/32, 10.0.0.3/24'], ['10.0.0.2', '10.0.0.2/33']],
        ['ipv6', ['fd00::2/128'], ['fd00::2/129']],
        ['privateKey', ['', 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA='], ['abc', 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB=']],
        ['checkTarget', ['', 'example.com/x', 'http://a/b'], ['https://a']],
        ['excludeColos', ['', 'ams, FRA'], ['ab cd', 'ABCDEFGH']],
    ] as const)('%s', (field, good, bad) => {
        for (const v of good) expect(err(field, v), String(v)).toBe(false);
        for (const v of bad) expect(err(field, v), String(v)).toBe(true);
    });
});

describe('адрес проверки ping', () => {
    const err = (checkTarget: string) => {
        // Негодное соседнее поле проверку адреса не выключает.
        const res = editTunnelSchema.safeParse({ ...base('1.2.3.4:51820'), mtu: 1, checkMethod: 'icmp', checkTarget });
        return res.error!.issues.filter((i) => i.path[0] === 'checkTarget').map((i) => i.message);
    };

    it.each(['', '1.1.1.1', ' example.com '])('берёт «%s»', (v) => expect(err(v)).toEqual([]));

    it.each(['http://a', 'https://a', 'host:80', 'a/b', '::1', 'a b', 'a?b'])('не берёт «%s»', (v) =>
        expect(err(v)).toEqual(['IP-адрес или имя узла — без http://, порта и пути']),
    );
});
