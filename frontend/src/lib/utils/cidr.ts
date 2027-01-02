import { isIPv6Entry } from './ipFamily';

/**
 * Check if string is a valid IPv4 address.
 */
export function isIPv4(str: string): boolean {
    const parts = str.split('.');
    if (parts.length !== 4) return false;
    return parts.every(p => {
        const n = Number(p);
        return Number.isInteger(n) && n >= 0 && n <= 255 && p === String(n);
    });
}

/** Правило на один адрес. */
export const cidrOf = (address: string) => `${address}/${address.includes(':') ? 128 : 32}`;

/** Адрес или подсеть. */
export function isNet(token: string): boolean {
    if (token.includes(':')) return isIPv6Entry(token) && !isMapped(token.split('/')[0]);
    const [address, prefix, ...rest] = token.split('/');
    return rest.length === 0 && isIPv4(address) && (prefix === undefined || (/^\d{1,2}$/.test(prefix) && Number(prefix) <= 32));
}

/** Адрес IPv4 в записи IPv6 (`::ffff:1.2.3.4`): его принимает не всякий движок. */
function isMapped(address: string): boolean {
    return /^\[::ffff:[0-9a-f]+:[0-9a-f]+\]$/.test(new URL(`http://[${address}]/`).hostname);
}
