import { z } from 'zod';
import { m } from '$lib/i18n';
import { MAX_SIGNATURE_CHARS } from '$lib/utils/protocols';
import { TUNNEL_NAME_MAX_BYTES, tunnelNameBytes } from '$lib/utils/tunnelName';

// Пределы — из проверок ядра: awgm-core/src/tunnel/{record,conf}.rs. Чего здесь нет
// (имя узла в endpoint и в адресе проверки), скажет отказ самого ядра.

// Header protection takes its 12-byte nonce from the front of the Sx junk
// padding (S1 initiation, S2 response, S3 cookie, S4 transport), so shorter
// padding leaves the two sides with different nonces and every packet drops.
export const HEADER_PROTECTION_MIN_PADDING = 12;

// Значение u16_range из AWG 3.0: число или диапазон "min-max", обе границы
// 0-65535, верхняя не меньше нижней. Пустая строка означает "не задано".
function isU16Range(v: string): boolean {
    if (v === '') return true;
    const parts = v.match(/^(\d{1,5})(?:-(\d{1,5}))?$/);
    if (!parts) return false;
    const lo = Number(parts[1]);
    if (lo > 65535) return false;
    if (parts[2] !== undefined) {
        const hi = Number(parts[2]);
        if (hi > 65535 || hi < lo) return false;
    }
    return true;
}

const u16RangeField = () =>
    z.string().default('').refine(isU16Range, { error: () => m.validation_u16_range() });

const intField = (min: number, max: number) => {
    const error = () => m.validation_int_range({ min, max });
    return z.coerce.number({ error }).int({ error }).min(min, { error }).max(max, { error });
};

export const mtuField = () => intField(576, 1500);

/** Канонический base64 от 32 байт — `is_key` ядра. */
const isKey = (v: string) => /^[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]=$/.test(v);
const keyField = () =>
    z.string().trim().default('').refine((v) => v === '' || isKey(v), { error: () => m.validation_key() });

/** Адрес проверки связи. Без `http://` ядро допишет его само; https не проверяется. */
export const checkTarget = () =>
    z.string().trim().default('').refine(
        (v) => v.length <= 2048 && (!v.includes('://') || v.startsWith('http://')),
        { error: () => m.validation_check_target() },
    );

/** Цель ping — IPv4 или имя узла: без схемы, порта и пути. Остальное в имени проверит ядро. */
const isHost = (v: string) => !/[\s:/?#]/.test(v);

export const listOf = (v: string) => v.split(',').map((s) => s.trim()).filter(Boolean);

function isPrefix(v: string): boolean {
    const [addr, len, rest] = v.split('/');
    if (rest !== undefined || !/^(0|[1-9]\d{0,2})$/.test(len ?? '')) return false;
    if (addr.includes(':')) return /^[0-9a-fA-F:.]+$/.test(addr) && Number(len) <= 128;
    return /^(\d{1,3}\.){3}\d{1,3}$/.test(addr) && Number(len) <= 32;
}

const prefixList = () =>
    z.string().default('').refine((v) => listOf(v).every(isPrefix), { error: () => m.validation_prefix_list() });

/** Поля проверки связи — общие у карточки туннеля ядра и туннеля компонента. */
const checkShape = {
    // Правило адреса зависит от способа — проверки ниже.
    checkMethod: z.string().default('http'),
    checkTarget: z.string().trim().default(''),
    checkInterval: intField(10, 3600),
    checkThreshold: intField(1, 10),
    excludeColos: z.string().default('').refine(
        (v) => listOf(v).length <= 64 && listOf(v).every((c) => /^[A-Za-z0-9]{1,7}$/.test(c)),
        { error: () => m.validation_colos() },
    ),
};

/** Правило адреса зависит от способа. */
const targetRules = <T extends z.ZodType<{ checkMethod: string; checkTarget: string }>>(schema: T) =>
    schema
        .refine((data) => data.checkMethod === 'icmp' || checkTarget().safeParse(data.checkTarget).success, {
            error: () => m.validation_check_target(), path: ['checkTarget'],
        })
        .refine((data) => data.checkMethod !== 'icmp' || isHost(String(data.checkTarget ?? '').trim()), {
            error: () => m.validation_check_host(), path: ['checkTarget'],
        });

export const checkSchema = targetRules(z.object(checkShape));

/** Поля формы карточки туннеля. */
export const editTunnelSchema = targetRules(z.object({
    // Ядро отрезает пробелы по краям и хранит не длиннее 256 байт.
    name: z.string()
        .refine((v) => v.trim() !== '', { error: () => m.validation_name_required() })
        .refine((v) => tunnelNameBytes(v.trim()) <= TUNNEL_NAME_MAX_BYTES, {
            error: () => m.validation_tunnel_name_too_long({ max: TUNNEL_NAME_MAX_BYTES }),
        }),
    // Interface fields
    ipv4: prefixList(),
    ipv6: prefixList(),
    mtu: mtuField(),
    dns: z.string().default('').refine(val => {
        return listOf(val).every(s => /^(\d{1,3}\.){3}\d{1,3}$/.test(s) || /^[0-9a-fA-F:]+$/.test(s));
    }, { error: () => m.validation_dns_list() }),
    privateKey: keyField(),
    // Peer fields
    // Accepts host:port, IPv4:port, and [IPv6]:port. IPv6 literals MUST be
    // bracketed — a bare "2001:db8::1:51820" is ambiguous with the port
    // separator (and awg_proxy.ko rejects it). Bracketed form is checked
    // for shape: non-empty v6-ish content (hex digits/colons/dots, at
    // least one colon) plus a 1-65535 port.
    endpoint: z.string().trim().min(1, { error: () => m.validation_endpoint_required() }).refine(val => {
        if (val.startsWith('[')) {
            const bracketed = val.match(/^\[([0-9a-fA-F:.]+)\]:(\d{1,5})$/);
            if (!bracketed || !bracketed[1].includes(':')) return false; // empty/garbage brackets or no port
            const port = Number(bracketed[2]);
            return port >= 1 && port <= 65535;
        }
        const plain = val.match(/^[^\s:]+:(\d{1,5})$/);
        return plain !== null && Number(plain[1]) >= 1 && Number(plain[1]) <= 65535;
    }, {
        error: (issue) => (String(issue.input).match(/:/g) ?? []).length > 1
            ? m.validation_endpoint_ipv6_brackets()
            : m.validation_endpoint_host_port(),
    }),
    allowedIPs: prefixList(),
    // `N` или `A-B`, 1…65535; пусто — keepalive выключен. «0» ядро не принимает.
    persistentKeepalive: z.string().default('').refine(
        (v) => v === '' || (isU16Range(v) && !v.split('-').some((n) => !/^[1-9]/.test(n))),
        { error: () => m.validation_keepalive() },
    ),
    presharedKey: keyField(),
    // AWG params
    jc: intField(0, 65535),
    jmin: intField(0, 65535),
    jmax: intField(0, 65535),
    s1: intField(0, 65535),
    s2: intField(0, 65535),
    s3: intField(0, 65535),
    s4: intField(0, 65535),
    h1: z.string().default(''),
    h2: z.string().default(''),
    h3: z.string().default(''),
    h4: z.string().default(''),
    i1: z.string().default(''),
    i2: z.string().default(''),
    i3: z.string().default(''),
    i4: z.string().default(''),
    i5: z.string().default(''),
    // AWG 3.0 device params. headerProtectionKey is a base64 key; the rest are
    // u16 int-or-range values.
    headerProtectionKey: keyField(),
    contentPaddingAddition: u16RangeField(),
    rekeyAfterTime: u16RangeField(),
    rekeyTimeout: u16RangeField(),
    rejectAfterTime: u16RangeField(),
    keepaliveTimeout: u16RangeField(),
    maxHandshakeAttempts: u16RangeField(),
    ...checkShape,
}).refine(data => {
    return (data.i1 + data.i2 + data.i3 + data.i4 + data.i5).length <= MAX_SIGNATURE_CHARS;
}, { error: () => m.validation_signature_total_length({ max: MAX_SIGNATURE_CHARS }), path: ['i1'] })
    .refine(data => !data.headerProtectionKey ||
        [data.s1, data.s2, data.s3, data.s4].every(v => v >= HEADER_PROTECTION_MIN_PADDING), {
        error: () => m.validation_header_protection_padding({ min: HEADER_PROTECTION_MIN_PADDING }),
        path: ['headerProtectionKey'],
    }));
